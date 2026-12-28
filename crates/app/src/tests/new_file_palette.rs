// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! GPUI tests for the New File / Item Picker modal (`Ctrl+Shift+Alt+N`, #367):
//! reuses `LocationPalette` with direct filename creation, validation, collision safety,
//! folder-writability guards, ordered built-in + async OS `ShellNew` templates, and clean
//! coexistence with `Ctrl+T`, `Ctrl+Shift+P`, `Ctrl+Shift+N`, and the right-click `New >` menu.

use std::sync::atomic::Ordering;

use super::*;
use crate::palette::LocationPalette;
use crate::shell::{NewFill, NewType, NewTypes};

const DIR: &str = r"C:\work";

fn start_with(
    cx: &mut TestAppContext,
    entries: Vec<Entry>,
    shell: Arc<FakeShell>,
) -> (
    Entity<Workspace>,
    Entity<Explorer>,
    Arc<FakeFs>,
    Arc<FakeShell>,
    &mut VisualTestContext,
) {
    let fs = FakeFs::new();
    fs.insert_dir(DIR, entries);
    apply_to_fake_fs(&fs, &shell);
    let (ws, cx) = setup_workspace_with(cx, Arc::clone(&fs), Arc::clone(&shell), DIR);
    let view = ws.update(cx, |ws, _| ws.active_view().clone());
    wait_until(cx, &view, "load", loaded(DIR));
    wait_watcher(&fs, Path::new(DIR));
    (ws, view, fs, shell, cx)
}

fn palette(ws: &Entity<Workspace>, cx: &mut VisualTestContext) -> Entity<LocationPalette> {
    ws.update(cx, |ws, _| ws.palette.open.as_ref().map(|(p, _)| p.clone()))
        .expect("the palette should be open")
}

fn os_templates() -> NewTypes {
    let kind = |ext: &str, label: &str, fill: NewFill| NewType {
        ext: ext.into(),
        label: label.into(),
        item_name: None,
        fill,
        rename: true,
        icon: None,
    };
    NewTypes {
        types: vec![
            // Duplicate of built-in .txt in uppercase: must merge fill/icon and not duplicate.
            kind(".TXT", "Text Document", NewFill::Data(b"txt-tpl".to_vec())),
            // Duplicate of built-in .md in mixed case: must not duplicate.
            kind(".Md", "Markdown", NewFill::Empty),
            kind(
                ".zip",
                "Compressed (zipped) Folder",
                NewFill::Data(vec![0x50, 0x4b, 5, 6]),
            ),
            kind(
                ".docx",
                "Microsoft Word Document",
                NewFill::Template(PathBuf::from(r"C:\Windows\ShellNew\w.docx")),
            ),
        ],
        shortcut: Some(NewType {
            ext: ".lnk".into(),
            label: "Shortcut".into(),
            item_name: Some("New Shortcut".into()),
            fill: NewFill::Command("rundll32.exe appwiz.cpl,NewLinkHere %1".into()),
            rename: false,
            icon: None,
        }),
    }
}

#[gpui::test]
fn ctrl_shift_alt_n_opens_location_palette_and_esc_returns_focus(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    let (ws, view, _fs, _shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();

    let pal = palette(&ws, cx);
    assert!(pal.read_with(cx, |p, _| p.is_new_item()));
    assert!(!pal.read_with(cx, |p, _| p.is_commands()));
    assert!(
        cx.debug_bounds("location-palette").is_some(),
        "reuses the LocationPalette modal"
    );

    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    assert!(ws.read_with(cx, |ws, _| ws.palette.open.is_none()));
    assert!(
        cx.update(|window, cx| gpui::Focusable::focus_handle(view.read(cx), cx).is_focused(window)),
        "Esc returns focus to the active file list"
    );
}

#[gpui::test]
fn direct_filename_creates_file_selects_it_and_prevents_overwrite(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    let (ws, view, _fs, shell, cx) = start_with(
        cx,
        vec![file("alpha.txt", 10), file("existing.txt", 42)],
        shell,
    );

    // Direct filename creation: creates exact file, no inline rename, selects it.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_input("test.txt");
    cx.run_until_parked();
    assert_eq!(
        palette(&ws, cx).read_with(cx, |p, _| p.validation_error().map(str::to_owned)),
        None
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();

    assert!(ws.read_with(cx, |ws, _| ws.palette.open.is_none()));
    wait_until(cx, &view, "test.txt appears and is selected", |v| {
        selected_names(v) == ["test.txt"]
    });
    assert!(
        view.read_with(cx, |v, _| v.renaming.is_none()),
        "direct filename entry skips inline rename"
    );
    assert_eq!(
        shell.ops(),
        [FileOp::NewFile {
            parent: PathBuf::from(DIR),
            name: "test.txt".to_owned(),
        }]
    );

    // Collision safety (exact case and different case): blocked with feedback, never overwrites.
    for colliding in ["existing.txt", "EXISTING.TXT"] {
        cx.simulate_keystrokes("ctrl-shift-alt-n");
        cx.run_until_parked();
        cx.simulate_input(colliding);
        cx.run_until_parked();

        let err = palette(&ws, cx).read_with(cx, |p, _| p.validation_error().map(str::to_owned));
        assert!(
            err.is_some(),
            "{colliding:?} should report a collision error"
        );

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| ws.palette.open.is_some()),
            "Enter on colliding {colliding:?} keeps palette open"
        );
        assert_eq!(
            shell.ops().len(),
            1,
            "must not emit FileOp::NewFile for existing {colliding:?}"
        );
        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
    // Original file size stays intact.
    let size = view.read_with(cx, |v, _| {
        v.model
            .as_ref()
            .and_then(|m| m.entries.iter().find(|e| e.name.as_ref() == "existing.txt"))
            .map(|e| e.size)
    });
    assert_eq!(size, Some(42));
}

#[gpui::test]
fn invalid_filenames_are_rejected_with_validation_feedback(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    let (ws, _view, _fs, shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    for bad in ["bad:name.txt", "CON", "a/b.txt", "trailing."] {
        cx.simulate_keystrokes("ctrl-shift-alt-n");
        cx.run_until_parked();
        cx.simulate_input(bad);
        cx.run_until_parked();

        let err = palette(&ws, cx).read_with(cx, |p, _| p.validation_error().map(str::to_owned));
        assert!(err.is_some(), "{bad:?} should show validation feedback");

        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert!(
            ws.read_with(cx, |ws, _| ws.palette.open.is_some()),
            "invalid {bad:?} must not confirm"
        );
        assert!(
            shell.ops().is_empty(),
            "invalid {bad:?} must not invoke FileOp::NewFile"
        );

        cx.simulate_keystrokes("escape");
        cx.run_until_parked();
    }
}

#[gpui::test]
fn guards_refuse_pages_search_bare_server_and_read_only_archive(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    let (ws, view, fs, shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    // 1. Home page
    open_home(cx, false);
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.palette.open.is_none()),
        "must not open on Home"
    );

    // 2. Settings page
    cx.dispatch_action(crate::workspace::OpenSettings);
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.palette.open.is_none()),
        "must not open on Settings"
    );
    // Close Settings tab and navigate back to DIR (dismissing Home).
    cx.dispatch_action(CloseTab);
    cx.run_until_parked();
    view.update(cx, |e, cx| e.navigate(PathBuf::from(DIR), NavKind::New, cx));
    wait_until(cx, &view, "back in DIR", loaded(DIR));

    // 3. Search mode (search without a single writable folder)
    view.update(cx, |v, cx| {
        v.search.mode = true;
        cx.notify();
    });
    cx.run_until_parked();
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.palette.open.is_none()),
        "must not open in search mode"
    );
    view.update(cx, |v, cx| {
        v.search.mode = false;
        cx.notify();
    });

    // 4. Bare server share list (\\nas)
    fs.insert_dir(r"\\nas", vec![dir("share")]);
    view.update(cx, |v, cx| {
        v.navigate(PathBuf::from(r"\\nas"), NavKind::New, cx);
    });
    wait_until(cx, &view, "load bare server", loaded(r"\\nas"));
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.palette.open.is_none()),
        "must not open on bare server share list"
    );

    // 5. Read-only archive (.7z)
    let archive_dir = PathBuf::from("archive://C:/work/pack.7z!");
    fs.insert_dir(&archive_dir, vec![file("a.txt", 1)]);
    view.update(cx, |v, cx| {
        v.navigate(archive_dir.clone(), NavKind::New, cx);
    });
    wait_until(
        cx,
        &view,
        "load archive",
        loaded("archive://C:/work/pack.7z!"),
    );
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(
        ws.read_with(cx, |ws, _| ws.palette.open.is_none()),
        "must not open inside a read-only archive"
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.error.clone()),
        Some(arke_core::archive::Unchangeable::Format.to_string())
    );
    assert!(shell.ops().is_empty());
}

#[gpui::test]
fn arrow_down_ordering_and_async_os_templates_deduped_live(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    *shell.new_types.lock() = os_templates();
    let (ws, _view, _fs, shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();

    let pal = palette(&ws, cx);
    let expected_labels = vec![
        t!("menu.new_sub_folder").into_owned(),
        t!("palette.new_type_txt").into_owned(),
        t!("palette.new_type_md").into_owned(),
        t!("palette.new_type_json").into_owned(),
        t!("palette.new_type_csv").into_owned(),
        "Compressed (zipped) Folder".to_owned(),
        "Microsoft Word Document".to_owned(),
        t!("menu.new_shortcut").into_owned(),
    ];
    let expected_tags = vec![
        None,
        Some(".txt".to_owned()),
        Some(".md".to_owned()),
        Some(".json".to_owned()),
        Some(".csv".to_owned()),
        Some(".zip".to_owned()),
        Some(".docx".to_owned()),
        Some(".lnk".to_owned()),
    ];

    // Wait for background OS ShellNew thread to finish and live-update the open palette.
    let deadline = Instant::now() + Duration::from_secs(10);
    while pal.read_with(cx, |p, _| p.row_labels()) != expected_labels && Instant::now() < deadline {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }

    assert_eq!(pal.read_with(cx, |p, _| p.row_labels()), expected_labels);
    assert_eq!(pal.read_with(cx, |p, _| p.row_shortcuts()), expected_tags);
    assert_eq!(shell.new_types_read.load(Ordering::Relaxed), 1);

    // Arrow down through rows and verify highlight advances cleanly.
    assert_eq!(pal.read_with(cx, |p, _| p.highlighted), 0);
    cx.simulate_keystrokes("down down");
    cx.run_until_parked();
    assert_eq!(pal.read_with(cx, |p, _| p.highlighted), 2);
}

#[gpui::test]
fn empty_folder_and_template_workflows_start_inline_rename(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    *shell.new_types.lock() = os_templates();
    let (_ws, view, _fs, _shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    // 1. Empty input + Enter on Row 0 (Folder) -> auto-named folder + inline rename.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_keystrokes("enter");
    let expected_folder = t!("ops.new_folder_name").into_owned();
    wait_until(cx, &view, "new folder inline rename", |v| {
        v.renaming
            .as_ref()
            .is_some_and(|r| r.name.as_ref() == expected_folder.as_str())
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // 2. Empty input + Down + Enter on Row 1 (.txt) -> create_new_of_type + inline rename.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    let expected_txt = format!("{}.txt", t!("ops.new_text_file_name"));
    wait_until(cx, &view, "new text file inline rename", |v| {
        v.renaming
            .as_ref()
            .is_some_and(|r| r.name.as_ref() == expected_txt.as_str())
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
}

#[gpui::test]
fn typed_stem_folder_and_template_workflows(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    *shell.new_types.lock() = os_templates();
    let (ws, view, _fs, shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    // 1. Typed stem "notes" + Down to "Create folder notes" + Enter -> direct folder, no rename.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_input("notes");
    cx.run_until_parked();
    cx.simulate_keystrokes("down enter");
    wait_until(cx, &view, "notes folder created and selected", |v| {
        selected_names(v) == ["notes"]
    });
    assert!(view.read_with(cx, |v, _| v.renaming.is_none()));
    assert!(shell.ops().contains(&FileOp::NewFolder {
        parent: PathBuf::from(DIR),
        name: "notes".to_owned(),
    }));

    // 2. Typed stem "readme" + Down to Markdown (.md) + Enter -> creates "readme.md" directly.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_input("readme");
    cx.run_until_parked();
    let pal = palette(&ws, cx);
    let labels = pal.read_with(cx, |p, _| p.row_labels());
    let md_ix = labels
        .iter()
        .position(|l| l == "readme.md")
        .expect("readme.md row should be listed");
    for _ in 0..md_ix {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "readme.md created and selected", |v| {
        selected_names(v) == ["readme.md"]
    });
    assert!(view.read_with(cx, |v, _| v.renaming.is_none()));

    // 3. Typed "guide.md" does not double the extension on Markdown row ("guide.md", not "guide.md.md").
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_input("guide.md");
    cx.run_until_parked();
    let pal = palette(&ws, cx);
    let labels = pal.read_with(cx, |p, _| p.row_labels());
    assert!(labels.iter().any(|l| l == "guide.md"), "{labels:?}");
    assert!(!labels.iter().any(|l| l == "guide.md.md"), "{labels:?}");
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // 4. Typed stem "report" + OS .docx template -> creates "report.docx" and applies ShellNew fill.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    cx.simulate_input("report");
    cx.run_until_parked();
    let pal = palette(&ws, cx);
    // Ensure OS templates have arrived.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !pal
        .read_with(cx, |p, _| p.row_labels())
        .iter()
        .any(|l| l == "report.docx")
        && Instant::now() < deadline
    {
        cx.run_until_parked();
        std::thread::sleep(Duration::from_millis(5));
    }
    let labels = pal.read_with(cx, |p, _| p.row_labels());
    let docx_ix = labels
        .iter()
        .position(|l| l == "report.docx")
        .expect("report.docx row should be listed");
    for _ in 0..docx_ix {
        cx.simulate_keystrokes("down");
    }
    cx.simulate_keystrokes("enter");
    wait_until(cx, &view, "report.docx created and selected", |v| {
        selected_names(v) == ["report.docx"]
    });
    assert!(
        shell
            .filled
            .lock()
            .iter()
            .any(|(p, f)| p == &PathBuf::from(r"C:\work\report.docx")
                && matches!(f, NewFill::Template(_))),
        "OS ShellNew fill should be applied to report.docx"
    );
}

#[gpui::test]
fn existing_palettes_and_shortcuts_remain_unaffected(cx: &mut TestAppContext) {
    let shell = Arc::new(FakeShell::default());
    let (ws, view, _fs, _shell, cx) = start_with(cx, vec![file("alpha.txt", 10)], shell);

    // Ctrl+T opens Go to folder mode.
    cx.simulate_keystrokes("ctrl-t");
    cx.run_until_parked();
    let pal = palette(&ws, cx);
    assert!(!pal.read_with(cx, |p, _| p.is_commands()));
    assert!(!pal.read_with(cx, |p, _| p.is_new_item()));

    // Ctrl+Shift+Alt+N switches cleanly from Go to folder into New Item mode.
    cx.simulate_keystrokes("ctrl-shift-alt-n");
    cx.run_until_parked();
    assert!(palette(&ws, cx).read_with(cx, |p, _| p.is_new_item()));

    // Ctrl+Shift+P switches cleanly from New Item mode into Command Palette mode.
    cx.simulate_keystrokes("ctrl-shift-p");
    cx.run_until_parked();
    assert!(palette(&ws, cx).read_with(cx, |p, _| p.is_commands()));

    // Command Palette lists `new_file` and running it opens New Item mode.
    cx.simulate_input(&t!("cmd.new_file"));
    cx.run_until_parked();
    assert_eq!(
        palette(&ws, cx).read_with(cx, |p, _| p.row_labels().first().cloned()),
        Some(t!("cmd.new_file").into_owned())
    );
    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    assert!(palette(&ws, cx).read_with(cx, |p, _| p.is_new_item()));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();

    // Ctrl+Shift+N still creates a new folder directly in inline rename.
    cx.simulate_keystrokes("ctrl-shift-n");
    let expected_folder = t!("ops.new_folder_name").into_owned();
    wait_until(cx, &view, "ctrl-shift-n inline rename", |v| {
        v.renaming
            .as_ref()
            .is_some_and(|r| r.name.as_ref() == expected_folder.as_str())
    });
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
}

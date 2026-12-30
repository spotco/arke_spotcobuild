// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Ctrl+T: "go to" (like Arc's new tab bar).
//!
//! Candidates are recent folders, known locations and open tabs, fuzzy-matched as paths
//! (`arke_core::filter::rank_paths`, pure computation). When the query looks like a path (`:`, `\`,
//! `%`, `~`, ...), the first row is "go to this path". The filesystem is never touched; navigation
//! handles missing paths.
//!
//! Enter opens a new tab (or switches to an already open one); Shift+Enter opens in a split beside
//! the current tab; Esc closes.
//!
//! Finding files (including this PC) is the search box's job (`explorer/scope.rs`); this is
//! locations only.
//!
//! Ctrl+Shift+P opens the same box with ">" typed, which makes it search commands (`commands.rs`)
//! instead; Enter runs the highlighted one. Deleting the ">" goes back to folders.
//!
//! New-item mode reuses the same modal to create a file or folder directly by typing a filename
//! or choosing Folder, a built-in template (`.txt`, `.md`, `.json`, `.csv`), or an OS `New`
//! (`ShellNew`) template loaded asynchronously.

use rust_i18n::t;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use arke_core::filter::rank_paths;
use gpui::{
    App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, HighlightStyle,
    KeyBinding, ScrollHandle, SharedString, StyledText, Subscription, Window, actions, div, img,
    prelude::*, svg,
};

use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::explorer::NewList;
use crate::media::MenuIcon;
use crate::shell::{NewFill, Shell};
use crate::text_input::{InputEvent, TextInput};
use crate::theme::{self, UiFont as _};

actions!(palette, [PaletteUp, PaletteDown, PaletteSplit]);

const CONTEXT: &str = "LocationPalette";
/// Max rows
const MAX_ROWS: usize = 8;
/// Max rows when searching commands
const COMMAND_ROWS: usize = 10;
/// Max visible rows before the new-item list scrolls
const NEW_ITEM_VISIBLE_ROWS: f32 = 8.;

pub(crate) fn bind_keys(cx: &mut App) {
    let ctx = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, ctx),
        KeyBinding::new("down", PaletteDown, ctx),
        KeyBinding::new("shift-enter", PaletteSplit, ctx),
    ]);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Path(PathBuf),
    /// Open a web page in the browser
    WebPage(String),
    /// Switch to an open tab
    Tab(usize),
    /// Open a saved workspace by name
    Workspace(String),
    /// Run a command (`commands.rs` id)
    Command(&'static str),
    /// Create a new folder: `None` auto-names and renames in place, `Some(name)` creates directly.
    NewFolder(Option<String>),
    /// Create a new file directly with an exact name (no inline rename).
    NewDirectFile {
        name: String,
        fill: NewFill,
    },
    /// Create a new file from a template with empty input (auto-named, optionally renamed).
    NewTemplateFile {
        stem: String,
        ext: String,
        fill: NewFill,
        rename: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Current,
    Typed,
    Tab,
    Recent,
    Place,
    Workspace,
    Command,
    NewDirect,
    NewFolder,
    NewTemplate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Locations,
    Commands,
    NewItem,
}

/// One creatable file template in New Item mode (built-in default or OS `ShellNew`).
#[derive(Clone)]
struct NewTemplate {
    label: String,
    /// Normalized extension with leading dot (e.g. `.txt`, `.md`, `.docx`).
    ext: String,
    /// Default stem used when confirmed with empty input.
    stem: String,
    fill: NewFill,
    rename: bool,
    icon: Option<MenuIcon>,
}

/// Built-in common file templates listed right after `Folder`, in fixed order.
fn builtin_templates() -> [(&'static str, String, String); 4] {
    let txt_label = t!("palette.new_type_txt").into_owned();
    let md_label = t!("palette.new_type_md").into_owned();
    let json_label = t!("palette.new_type_json").into_owned();
    let csv_label = t!("palette.new_type_csv").into_owned();
    [
        (".txt", txt_label, t!("ops.new_text_file_name").into_owned()),
        (
            ".md",
            md_label.clone(),
            t!("ops.new_file_of_type", kind = md_label.as_str()).into_owned(),
        ),
        (
            ".json",
            json_label.clone(),
            t!("ops.new_file_of_type", kind = json_label.as_str()).into_owned(),
        ),
        (
            ".csv",
            csv_label.clone(),
            t!("ops.new_file_of_type", kind = csv_label.as_str()).into_owned(),
        ),
    ]
}

fn normalize_ext(ext: &str) -> String {
    let trimmed = ext.trim();
    if trimmed.starts_with('.') {
        trimmed.to_ascii_lowercase()
    } else {
        format!(".{}", trimmed.to_ascii_lowercase())
    }
}

/// Joins a user-typed stem/name with a template extension, avoiding double extensions like
/// `notes.md.md` (case-insensitive).
fn with_extension(typed: &str, ext: &str) -> String {
    let ext_lower = ext.to_ascii_lowercase();
    if typed.to_ascii_lowercase().ends_with(&ext_lower) {
        typed.to_owned()
    } else {
        format!("{typed}{ext}")
    }
}

/// Builds the ordered template list (after `Folder`): built-in common defaults first, then OS
/// `New` (`ShellNew`) entries deduplicated case-insensitively by extension (inheriting an OS
/// entry's fill/icon when it matches a built-in default), then OS shortcut if present.
fn build_new_templates(new_list: Option<&NewList>) -> Vec<NewTemplate> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for (ext, label, default_stem) in builtin_templates() {
        seen.insert(ext.to_owned());
        let os_match = new_list.and_then(|list| {
            list.types
                .iter()
                .find(|row| normalize_ext(&row.kind.ext) == ext)
        });
        let (fill, icon) = match os_match {
            Some(row) => (row.kind.fill.clone(), row.icon.clone()),
            None => (NewFill::Empty, None),
        };
        out.push(NewTemplate {
            label,
            ext: ext.to_owned(),
            stem: default_stem,
            fill,
            rename: true,
            icon,
        });
    }
    if let Some(list) = new_list {
        for row in list.types.iter() {
            let ext = normalize_ext(&row.kind.ext);
            if ext.len() <= 1 || !seen.insert(ext.clone()) {
                continue;
            }
            let default_stem =
                t!("ops.new_file_of_type", kind = row.kind.label.as_str()).into_owned();
            let stem = crate::platform::shell_new::file_stem(&row.kind, &default_stem);
            out.push(NewTemplate {
                label: row.kind.label.clone(),
                ext,
                stem,
                fill: row.kind.fill.clone(),
                rename: row.kind.rename,
                icon: row.icon.clone(),
            });
        }
        if let Some(shortcut) = list.shortcut.as_deref()
            && seen.insert(".lnk".to_owned())
        {
            let stem =
                crate::platform::shell_new::file_stem(shortcut, &t!("ops.new_shortcut_name"));
            out.push(NewTemplate {
                label: t!("menu.new_shortcut").into_owned(),
                ext: ".lnk".to_owned(),
                stem,
                fill: shortcut.fill.clone(),
                rename: false,
                icon: None,
            });
        }
    }
    out
}

/// A command the palette can run, in the order to list them (recent first).
#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub(crate) id: &'static str,
    pub(crate) label: String,
    /// Its key, as shown
    pub(crate) shortcut: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Candidate {
    pub(crate) label: String,
    /// The location's own icon (Desktop, Downloads, ...); falls back to the source's icon
    pub(crate) icon: Option<Icon>,
    pub(crate) target: Target,
    pub(crate) source: Source,
}

#[derive(Clone, Debug)]
pub(crate) enum PaletteEvent {
    /// `source` is the kind of row: only the "new tab on this folder" row (empty box) asks for a
    /// second tab on a folder that is open; a typed or listed path goes where "One tab per
    /// folder" says.
    Chosen {
        target: Target,
        split: bool,
        source: Source,
    },
    Dismissed,
}

impl EventEmitter<PaletteEvent> for LocationPalette {}

#[derive(Clone)]
struct Row {
    candidate: Candidate,
    highlights: Vec<std::ops::Range<usize>>,
    /// Commands: the key that runs it; New Item: extension or template label.
    shortcut: Option<String>,
    /// Optional OS template icon (New Item mode).
    menu_icon: Option<MenuIcon>,
    /// Why this row cannot be confirmed right now (invalid filename or collision).
    blocked: Option<String>,
}

/// Whether two New Item targets represent the same creatable item (ignoring `fill` changes
/// when OS `ShellNew` metadata merges into a built-in default template).
fn same_new_item_target(a: &Target, b: &Target) -> bool {
    match (a, b) {
        (Target::NewFolder(x), Target::NewFolder(y)) => x == y,
        (Target::NewDirectFile { name: x, .. }, Target::NewDirectFile { name: y, .. })
        | (Target::NewTemplateFile { ext: x, .. }, Target::NewTemplateFile { ext: y, .. }) => {
            x == y
        }
        _ => a == b,
    }
}

pub(crate) struct LocationPalette {
    input: Entity<TextInput>,
    current: PathBuf,
    candidates: Vec<Candidate>,
    commands: Vec<Command>,
    mode: Mode,
    /// Lowercase existing entry names in `current` (for collision safety in New Item mode).
    existing_names: HashSet<String>,
    /// Ordered templates for New Item mode (built-in defaults + deduplicated OS `New` types).
    templates: Vec<NewTemplate>,
    shell: Arc<dyn Shell>,
    rows: Vec<Row>,
    pub(crate) highlighted: usize,
    scroll: ScrollHandle,
    /// Bumped only when the displayed validation error text changes, so screen readers do not
    /// re-announce the same error on every keystroke.
    validation_turn: usize,
    last_validation: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl LocationPalette {
    pub(crate) fn new(
        current: PathBuf,
        candidates: Vec<Candidate>,
        commands: Vec<Command>,
        shell: Arc<dyn Shell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(t!("palette.placeholder").to_string(), cx));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.refresh(cx),
                InputEvent::Confirm => this.choose(false, window, cx),
                InputEvent::Cancel => cx.emit(PaletteEvent::Dismissed),
            });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let mut this = Self {
            input,
            current,
            candidates,
            commands,
            mode: Mode::Locations,
            existing_names: HashSet::new(),
            templates: Vec::new(),
            shell,
            rows: Vec::new(),
            highlighted: 0,
            scroll: ScrollHandle::new(),
            validation_turn: 0,
            last_validation: None,
            _subscriptions: vec![subscription],
        };
        this.refresh(cx);
        this
    }

    /// Opens the palette in New Item mode (direct filename entry + Folder / templates).
    pub(crate) fn new_item(
        current: PathBuf,
        existing_names: HashSet<String>,
        new_list: Option<NewList>,
        shell: Arc<dyn Shell>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| TextInput::new(t!("palette.new_placeholder").to_string(), cx));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.refresh(cx),
                InputEvent::Confirm => this.choose(false, window, cx),
                InputEvent::Cancel => cx.emit(PaletteEvent::Dismissed),
            });
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        let mut this = Self {
            input,
            current,
            candidates: Vec::new(),
            commands: Vec::new(),
            mode: Mode::NewItem,
            existing_names,
            templates: build_new_templates(new_list.as_ref()),
            shell,
            rows: Vec::new(),
            highlighted: 0,
            scroll: ScrollHandle::new(),
            validation_turn: 0,
            last_validation: None,
            _subscriptions: vec![subscription],
        };
        this.refresh(cx);
        this
    }

    /// The folder captured when this palette opened.
    pub(crate) fn current_dir(&self) -> &Path {
        &self.current
    }

    /// Live-updates OS `New` templates when background loading completes while open, preserving
    /// the highlighted target even if newly matched rows shift its index.
    pub(crate) fn set_new_list(&mut self, list: NewList, cx: &mut Context<Self>) {
        if self.mode != Mode::NewItem {
            return;
        }
        let prev_target = self
            .rows
            .get(self.highlighted)
            .map(|r| r.candidate.target.clone());
        let prev_ix = self.highlighted;
        self.templates = build_new_templates(Some(&list));
        self.refresh_new_item(prev_target.as_ref(), prev_ix, cx);
        self.scroll.scroll_to_item(self.highlighted);
    }

    pub(crate) const fn is_new_item(&self) -> bool {
        matches!(self.mode, Mode::NewItem)
    }

    /// The validation/collision reason blocking the currently highlighted row, if any.
    pub(crate) fn validation_error(&self) -> Option<&str> {
        self.rows
            .get(self.highlighted)
            .and_then(|row| row.blocked.as_deref())
    }

    #[cfg(test)]
    pub(crate) fn row_labels(&self) -> Vec<String> {
        self.rows
            .iter()
            .map(|r| r.candidate.label.clone())
            .collect()
    }

    /// Switches to commands: ">" in the box, as if it were typed.
    pub(crate) fn enter_commands(&mut self, cx: &mut Context<Self>) {
        self.mode = Mode::Commands;
        self.input.update(cx, |input, cx| {
            input.set_placeholder(t!("palette.placeholder").to_string(), cx);
            input.set_text(">", cx);
        });
        self.refresh(cx);
    }

    /// Tests: the key or detail tag shown on each row.
    #[cfg(test)]
    pub(crate) fn row_shortcuts(&self) -> Vec<Option<String>> {
        self.rows.iter().map(|r| r.shortcut.clone()).collect()
    }

    #[cfg(test)]
    pub(crate) const fn is_commands(&self) -> bool {
        matches!(self.mode, Mode::Commands)
    }

    /// Rows for the text after ">": commands matching it, the ones run lately first.
    fn refresh_commands(&mut self, query: &str, cx: &mut Context<Self>) {
        let labels: Vec<String> = self.commands.iter().map(|c| c.label.clone()).collect();
        self.rows = rank_paths(&labels, query)
            .into_iter()
            .take(COMMAND_ROWS)
            .map(|m| {
                let command = &self.commands[m.index];
                Row {
                    candidate: Candidate {
                        label: command.label.clone(),
                        icon: None,
                        target: Target::Command(command.id),
                        source: Source::Command,
                    },
                    highlights: m.highlights,
                    shortcut: command.shortcut.clone(),
                    menu_icon: None,
                    blocked: None,
                }
            })
            .collect();
        self.highlighted = 0;
        cx.notify();
    }

    /// Checks whether `candidate` can be created in `current` (valid Windows filename and does
    /// not collide case-insensitively with an existing listed item).
    fn check_new_name(&self, candidate: &str, base_err: Option<&str>) -> Option<String> {
        if let Some(err) = base_err {
            return Some(err.to_owned());
        }
        if let Err(err) = arke_core::path::validate_file_name(candidate) {
            return Some(err.to_string());
        }
        if self.existing_names.contains(&candidate.to_lowercase()) {
            return Some(t!("palette.new_item_exists", name = candidate).into_owned());
        }
        None
    }

    fn new_item_empty_rows(&self) -> Vec<Row> {
        let mut rows = vec![Row {
            candidate: Candidate {
                label: t!("menu.new_sub_folder").into_owned(),
                icon: Some(Icon::FolderPlus),
                target: Target::NewFolder(None),
                source: Source::NewFolder,
            },
            highlights: Vec::new(),
            shortcut: None,
            menu_icon: None,
            blocked: None,
        }];
        for tmpl in &self.templates {
            rows.push(Row {
                candidate: Candidate {
                    label: tmpl.label.clone(),
                    icon: Some(Icon::FileOutline),
                    target: Target::NewTemplateFile {
                        stem: tmpl.stem.clone(),
                        ext: tmpl.ext.clone(),
                        fill: tmpl.fill.clone(),
                        rename: tmpl.rename,
                    },
                    source: Source::NewTemplate,
                },
                highlights: Vec::new(),
                shortcut: Some(tmpl.ext.clone()),
                menu_icon: tmpl.icon.clone(),
                blocked: None,
            });
        }
        rows
    }

    fn new_item_typed_rows(&self, trimmed: &str) -> Vec<Row> {
        let base_err = arke_core::path::validate_file_name(trimmed)
            .err()
            .map(|e| e.to_string());
        let direct_blocked = self.check_new_name(trimmed, base_err.as_deref());
        let mut rows = vec![
            Row {
                candidate: Candidate {
                    label: t!("palette.new_create_file", name = trimmed).into_owned(),
                    icon: Some(Icon::FileOutline),
                    target: Target::NewDirectFile {
                        name: trimmed.to_owned(),
                        fill: NewFill::Empty,
                    },
                    source: Source::NewDirect,
                },
                highlights: Vec::new(),
                shortcut: None,
                menu_icon: None,
                blocked: direct_blocked.clone(),
            },
            Row {
                candidate: Candidate {
                    label: t!("palette.new_create_folder", name = trimmed).into_owned(),
                    icon: Some(Icon::FolderPlus),
                    target: Target::NewFolder(Some(trimmed.to_owned())),
                    source: Source::NewFolder,
                },
                highlights: Vec::new(),
                shortcut: Some(t!("menu.new_sub_folder").into_owned()),
                menu_icon: None,
                blocked: direct_blocked,
            },
        ];
        // Matching templates float to the top of the template section, followed by the rest
        // in canonical order so typing a stem like "notes" can still arrow down to any type.
        let keys: Vec<String> = self
            .templates
            .iter()
            .map(|t| format!("{} {}", t.label, t.ext))
            .collect();
        let mut order: Vec<usize> = rank_paths(&keys, trimmed)
            .into_iter()
            .map(|m| m.index)
            .collect();
        let matched: HashSet<usize> = order.iter().copied().collect();
        for ix in 0..self.templates.len() {
            if !matched.contains(&ix) {
                order.push(ix);
            }
        }
        for ix in order {
            let tmpl = &self.templates[ix];
            let candidate_name = with_extension(trimmed, &tmpl.ext);
            let blocked = self.check_new_name(&candidate_name, base_err.as_deref());
            rows.push(Row {
                candidate: Candidate {
                    label: candidate_name.clone(),
                    icon: Some(Icon::FileOutline),
                    target: Target::NewDirectFile {
                        name: candidate_name,
                        fill: tmpl.fill.clone(),
                    },
                    source: Source::NewTemplate,
                },
                highlights: Vec::new(),
                shortcut: Some(tmpl.label.clone()),
                menu_icon: tmpl.icon.clone(),
                blocked,
            });
        }
        rows
    }

    fn sync_validation(&mut self) {
        let current = self.validation_error().map(str::to_owned);
        if current != self.last_validation {
            if current.is_some() {
                self.validation_turn += 1;
            }
            self.last_validation = current;
        }
    }

    fn refresh_new_item(
        &mut self,
        preserve_target: Option<&Target>,
        prev_ix: usize,
        cx: &mut Context<Self>,
    ) {
        let query = self.input.read(cx).query_text();
        let trimmed = query.trim();
        self.rows = if trimmed.is_empty() {
            self.new_item_empty_rows()
        } else {
            self.new_item_typed_rows(trimmed)
        };
        self.highlighted = match preserve_target {
            Some(target) => self
                .rows
                .iter()
                .position(|r| same_new_item_target(&r.candidate.target, target))
                .unwrap_or_else(|| prev_ix.min(self.rows.len().saturating_sub(1))),
            None => 0,
        };
        self.sync_validation();
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.mode == Mode::NewItem {
            self.refresh_new_item(None, 0, cx);
            return;
        }
        let query = self.input.read(cx).query_text();
        let query = query.trim();
        if let Some(rest) = query.strip_prefix('>') {
            self.mode = Mode::Commands;
            self.refresh_commands(rest.trim(), cx);
            return;
        }
        self.mode = Mode::Locations;
        let mut rows = Vec::new();
        if query.is_empty() {
            rows.push(Row {
                candidate: Candidate {
                    label: arke_core::path::shown_text(&self.current),
                    icon: None,
                    target: Target::Path(self.current.clone()),
                    source: Source::Current,
                },
                highlights: Vec::new(),
                shortcut: None,
                menu_icon: None,
                blocked: None,
            });
        } else if let Some(page) = crate::settings::SettingsStore::global(cx)
            .read(cx)
            .settings
            .web_page(query, Some(&self.current))
        {
            rows.push(Row {
                candidate: Candidate {
                    label: page.clone(),
                    icon: None,
                    target: Target::WebPage(page),
                    source: Source::Typed,
                },
                highlights: Vec::new(),
                shortcut: None,
                menu_icon: None,
                blocked: None,
            });
        } else if looks_like_path(query) {
            let expanded = self.shell.expand_env(query);
            if let Some(path) = arke_core::path::resolve_input(&self.current, &expanded) {
                rows.push(Row {
                    candidate: Candidate {
                        label: arke_core::path::shown_text(&path),
                        icon: None,
                        target: Target::Path(path),
                        source: Source::Typed,
                    },
                    highlights: Vec::new(),
                    shortcut: None,
                    menu_icon: None,
                    blocked: None,
                });
            }
        }
        let labels: Vec<String> = self.candidates.iter().map(|c| c.label.clone()).collect();
        rows.extend(
            rank_paths(&labels, query)
                .into_iter()
                .map(|m| Row {
                    candidate: self.candidates[m.index].clone(),
                    highlights: m.highlights,
                    shortcut: None,
                    menu_icon: None,
                    blocked: None,
                })
                .take(MAX_ROWS.saturating_sub(rows.len())),
        );
        self.rows = rows;
        self.highlighted = 0;
        cx.notify();
    }

    fn choose(&mut self, split: bool, _: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.rows.get(self.highlighted) else {
            return;
        };
        if row.blocked.is_some() {
            return;
        }
        // In a split, "switch to open tab" makes no sense; open the same folder beside it instead.
        let target = row.candidate.target.clone();
        let source = row.candidate.source;
        cx.emit(PaletteEvent::Chosen {
            target,
            split: split && self.mode == Mode::Locations,
            source,
        });
    }

    fn up(&mut self, _: &PaletteUp, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = self.highlighted.saturating_sub(1);
        if self.mode == Mode::NewItem {
            self.scroll.scroll_to_item(self.highlighted);
            self.sync_validation();
        }
        cx.notify();
    }

    fn down(&mut self, _: &PaletteDown, _: &mut Window, cx: &mut Context<Self>) {
        self.highlighted = (self.highlighted + 1).min(self.rows.len().saturating_sub(1));
        if self.mode == Mode::NewItem {
            self.scroll.scroll_to_item(self.highlighted);
            self.sync_validation();
        }
        cx.notify();
    }

    fn split(&mut self, _: &PaletteSplit, window: &mut Window, cx: &mut Context<Self>) {
        self.choose(true, window, cx);
    }

    fn render_row(&self, ix: usize, row: &Row, cx: &mut Context<Self>) -> impl IntoElement {
        let on = ix == self.highlighted;
        let blocked = row.blocked.is_some();
        let (icon, tag) = match row.candidate.source {
            Source::Current => (Icon::Plus, t!("palette.current")),
            Source::Typed => (Icon::ArrowRight, t!("palette.typed")),
            Source::Tab => (Icon::ViewList, t!("palette.tab")),
            Source::Recent => (Icon::Refresh, t!("palette.recent")),
            Source::Place => (Icon::Drive, t!("palette.place")),
            Source::Workspace => (Icon::Workspaces, t!("palette.workspace")),
            Source::Command => (Icon::Menu, std::borrow::Cow::Borrowed("")),
            Source::NewDirect | Source::NewTemplate => {
                (Icon::FileOutline, std::borrow::Cow::Borrowed(""))
            }
            Source::NewFolder => (Icon::FolderPlus, std::borrow::Cow::Borrowed("")),
        };
        // Commands show their key; New Item rows show their extension or template name.
        let tag = match &row.shortcut {
            Some(key) => std::borrow::Cow::Owned(key.clone()),
            None => tag,
        };
        let icon = if let Some(menu_icon) = &row.menu_icon {
            img(menu_icon.shown())
                .size(theme::icon())
                .flex_none()
                .into_any_element()
        } else {
            match (&row.candidate.target, row.candidate.icon) {
                (Target::Path(path), Some(icon)) => {
                    crate::assets::place_visual(path, icon, theme::icon(), theme::text_muted())
                }
                (_, own) => {
                    crate::assets::tinted(own.unwrap_or(icon), theme::icon(), theme::text_muted())
                }
            }
        };
        let mark = HighlightStyle {
            color: Some(theme::signal().into()),
            font_weight: Some(theme::FW_STRONG),
            ..HighlightStyle::default()
        };
        let (name, parent) = row_text(row, mark);
        let height = theme::s_32() + theme::s_4();
        div()
            .id(("palette-row", ix))
            .a11y_lazy(gpui::Role::ListBoxOption, || {
                crate::a11y::item_label(&row.candidate.label, &[tag.as_ref()])
            })
            .aria_selected(on)
            .a11y_disabled(blocked)
            .aria_position_in_set(ix)
            .relative()
            .h(height)
            .mx(theme::s_4())
            .px(theme::s_12())
            .flex()
            .items_center()
            .gap(theme::s_12())
            .rounded(theme::r_8())
            .cursor_pointer()
            .when(blocked, |d| d.text_color(theme::text_subtle()))
            // The panel owns the keyboard, so the highlighted row looks like a focused list's
            // selection: the accent wash.
            .when(on, |d| d.bg(theme::list_selection(true)))
            .when(!on, |d| d.hover(|s| s.bg(theme::wash())))
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .font_weight(theme::FW_STRONG)
                            .child(name),
                    )
                    .children(parent.map(|parent| {
                        // Parent folder: dimmer than the name and truncated first when space is
                        // short (keeping the end).
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis_start()
                            .text_size(theme::fs_12())
                            .text_color(theme::text_subtle())
                            .child(parent)
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(theme::fs_12())
                    .text_color(theme::text_subtle())
                    .child(tag.to_string()),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                this.highlighted = ix;
                this.choose(false, window, cx);
            }))
    }
}

impl LocationPalette {
    /// Footer: key hints, plus a pointer to where file search lives.
    fn render_footer(mode: Mode, cx: &App) -> impl IntoElement {
        let hint = |key: &'static str, text: String| {
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(theme::s_6())
                .child(crate::components::Keycap::new(key))
                .child(text)
        };
        let enter_label = match mode {
            Mode::Locations => t!("palette.hint_open"),
            Mode::Commands => t!("palette.hint_run"),
            Mode::NewItem => t!("palette.hint_create"),
        };
        div()
            .h(theme::s_32() + theme::s_4())
            .px(theme::s_16())
            .flex()
            .items_center()
            .gap(theme::s_16())
            .border_t_1()
            .border_color(theme::line())
            .text_size(theme::fs_12())
            .text_color(theme::text_subtle())
            .child(hint("Enter", enter_label.to_string()))
            .when(mode == Mode::Locations, |d| {
                d.child(hint("Shift+Enter", t!("palette.hint_split").to_string()))
            })
            .when(mode == Mode::NewItem, |d| {
                d.child(hint("↑↓", t!("palette.hint_templates").to_string()))
            })
            .child(hint("Esc", t!("palette.hint_close").to_string()))
            // File search is in the floating search popup (Alt+F).
            .when(mode == Mode::Locations, |d| {
                d.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_right()
                        .child(crate::commands::with_key(
                            t!("palette.find_files_hint"),
                            "focus_filter",
                            cx,
                        )),
                )
            })
    }
    /// Inline validation / collision banner shown under the input in New Item mode; announced
    /// once per distinct message (`turn` only advances when the message text changes).
    fn render_validation_banner(turn: usize, msg: String) -> impl IntoElement {
        let announced = msg.clone();
        div()
            .id("palette-validation")
            // For the synthetic live status line to be in the accessibility tree.
            .role(gpui::Role::Group)
            .a11y_announce_each(turn, move || Some(announced))
            .px(theme::s_16())
            .py(theme::s_8())
            .flex()
            .items_center()
            .gap(theme::s_8())
            .border_b_1()
            .border_color(theme::line())
            .bg(theme::danger_wash(false))
            .text_size(theme::fs_12())
            .text_color(theme::danger())
            .child(
                svg()
                    .path(Icon::Warning.path())
                    .size(theme::icon_sm())
                    .flex_none()
                    .text_color(theme::danger()),
            )
            .child(div().flex_1().min_w_0().child(msg))
    }
}

/// Row text: path split into bold name plus dim parent folder, so the folder is recognizable
/// without scanning a long path.
fn row_text(row: &Row, mark: HighlightStyle) -> (StyledText, Option<StyledText>) {
    let label = &row.candidate.label;
    if matches!(
        row.candidate.source,
        Source::Command | Source::NewDirect | Source::NewFolder | Source::NewTemplate
    ) {
        return (styled(label, 0..label.len(), &row.highlights, mark), None);
    }
    let (name_at, parent_end) = split_label(label);
    let parent = (parent_end > 0).then(|| {
        let mut text = label[..parent_end].to_owned();
        // "C:" back to "C:\"
        if text.ends_with(':') {
            text.push(std::path::MAIN_SEPARATOR);
        }
        let marks = clip(&row.highlights, 0..parent_end);
        StyledText::new(SharedString::from(text))
            .with_highlights(marks.into_iter().map(|r| (r, mark)))
    });
    (
        styled(label, name_at..label.len(), &row.highlights, mark),
        parent,
    )
}

/// Byte offset where the name starts and where the parent ends (separator excluded). Drive roots
/// (`C:\`) and single-segment text are all name.
fn split_label(label: &str) -> (usize, usize) {
    let trimmed = label.trim_end_matches(['\\', '/']);
    match trimmed.rfind(['\\', '/']) {
        Some(i) if i + 1 < trimmed.len() => (i + 1, i),
        _ => (0, 0),
    }
}

/// Keep only highlights inside `range`, rebased to `range.start`.
fn clip(
    highlights: &[std::ops::Range<usize>],
    range: std::ops::Range<usize>,
) -> Vec<std::ops::Range<usize>> {
    highlights
        .iter()
        .filter_map(|r| {
            let start = r.start.max(range.start);
            let end = r.end.min(range.end);
            (start < end).then(|| start - range.start..end - range.start)
        })
        .collect()
}

/// `text[range]` with match highlights.
fn styled(
    text: &str,
    range: std::ops::Range<usize>,
    highlights: &[std::ops::Range<usize>],
    mark: HighlightStyle,
) -> StyledText {
    let marks = clip(highlights, range.clone());
    StyledText::new(SharedString::from(text[range].to_owned()))
        .with_highlights(marks.into_iter().map(move |r| (r, mark)))
}

/// Query looks like a path: absolute, env var, home, relative, or containing separators.
fn looks_like_path(query: &str) -> bool {
    if arke_core::index_query::has_filter_syntax(query) {
        return false;
    }
    query.contains(':')
        || query.contains('\\')
        || query.contains('/')
        || query.starts_with(['%', '~', '.'])
}

impl Focusable for LocationPalette {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.read(cx).focus_handle(cx)
    }
}

impl Render for LocationPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .map(|(ix, row)| self.render_row(ix, row, cx).into_any_element())
            .collect();
        let count = self.rows.len();
        let new_item = self.mode == Mode::NewItem;
        let header_icon = if new_item { Icon::Plus } else { Icon::Search };
        let dialog_label = if new_item {
            t!("cmd.new_file")
        } else {
            t!("palette.placeholder")
        };
        let validation = self.validation_error().map(str::to_owned);
        let validation_turn = self.validation_turn;
        let max_list_h = (theme::s_32() + theme::s_4()) * NEW_ITEM_VISIBLE_ROWS + theme::s_8();
        div()
            .id("location-palette")
            .debug_selector(|| "location-palette".to_owned())
            .a11y(gpui::Role::Dialog, dialog_label)
            .a11y_announce(|| {
                let row = self.rows.get(self.highlighted)?;
                Some(row.candidate.label.clone())
            })
            .key_context(CONTEXT)
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::split))
            .w(crate::theme::width_for_text(640.))
            .max_w(window.viewport_size().width - theme::s_16() * 2.)
            .flex()
            .flex_col()
            .rounded(theme::r_12())
            .bg(theme::overlay())
            .shadow(theme::elev_3())
            .overflow_hidden()
            .ui_font()
            .text_size(theme::fs_14())
            .text_color(theme::text())
            // Clicks on the panel don't close it (only the backdrop does).
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .h(crate::theme::height_for_text(52., 1., 15.))
                    .px(theme::s_16())
                    .flex()
                    .items_center()
                    .gap(theme::s_12())
                    .text_size(theme::fs_15())
                    .border_b_1()
                    .border_color(theme::line())
                    .child(
                        svg()
                            .path(header_icon.path())
                            .size(theme::icon())
                            .flex_none()
                            .text_color(theme::text_subtle()),
                    )
                    .child(div().flex_1().min_w_0().child(self.input.clone())),
            )
            .children(validation.map(|msg| Self::render_validation_banner(validation_turn, msg)))
            .child(
                div()
                    .id("palette-results")
                    .role(gpui::Role::ListBox)
                    .aria_label(t!("a11y.results"))
                    .aria_size_of_set(count)
                    .py(theme::s_4())
                    .flex()
                    .flex_col()
                    .when(new_item, |d| {
                        d.max_h(max_list_h)
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                    })
                    .when(rows.is_empty(), |d| {
                        d.child(
                            div()
                                .h(theme::s_32() + theme::s_4())
                                .px(theme::s_16())
                                .flex()
                                .items_center()
                                .text_color(theme::text_subtle())
                                .child(t!("palette.no_match").to_string()),
                        )
                    })
                    .children(rows),
            )
            .child(Self::render_footer(self.mode, cx))
    }
}

#[cfg(test)]
mod label_tests {
    use super::{clip, split_label, with_extension};

    #[test]
    fn splits_paths_into_name_and_parent() {
        let label = r"C:\Users\alex\Downloads";
        let (name, parent) = split_label(label);
        assert_eq!(&label[name..], "Downloads");
        assert_eq!(&label[..parent], r"C:\Users\alex");
        // Drive root and trailing separator
        assert_eq!(split_label(r"C:\"), (0, 0));
        let label = r"C:\Users\";
        let (name, parent) = split_label(label);
        assert_eq!((&label[name..], &label[..parent]), (r"Users\", "C:"));
    }

    #[test]
    fn clips_highlights_to_a_part() {
        let clipped = clip(&[0..2, 5..9, 12..13], 4..10);
        assert_eq!(clipped.len(), 1);
        assert_eq!(clipped.first(), Some(&(1..5)));
        assert_eq!(clip(&[3..6, 20..21], 4..10).first(), Some(&(0..2)));
    }

    #[test]
    fn avoids_double_extension_case_insensitively() {
        assert_eq!(with_extension("notes", ".md"), "notes.md");
        assert_eq!(with_extension("notes.md", ".md"), "notes.md");
        assert_eq!(with_extension("notes.MD", ".md"), "notes.MD");
        assert_eq!(with_extension("archive.tar", ".json"), "archive.tar.json");
    }
}

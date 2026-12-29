// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Operation center in the top bar: a progress ring button that shows while file operations run or
//! just finished, opening a list. State lives in `op_center.rs` (global, shared by all tabs); this
//! only draws.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use arke_core::path::shown_text;
use gpui::{
    AnyElement, ClickEvent, Context, MouseButton, MouseDownEvent, Pixels, Point, SharedString,
    Transformation, Window, anchored, deferred, div, point, prelude::*, px, radians, svg,
};
use rust_i18n::t;

use super::Explorer;
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::components::MenuRow;
use crate::op_center::{JobState, OpCenter, TitleParts};
use crate::shell::OpProgress;
use crate::theme::{self, UiFont as _};
use crate::workspace::TooltipBelowExt as _;

/// Wide enough for source/destination paths and compact actions, clamped to the viewport width.
fn panel_w(viewport_w: Pixels) -> Pixels {
    crate::theme::width_for_text(392.).min((viewport_w - theme::s_16()).max(theme::scaled_px(260.)))
}
fn panel_max_h() -> Pixels {
    crate::theme::scaled_px(440.)
}
/// How much more readily a job title's name shrinks than the words after it (flex shrink
/// factors): so much that they don't give up even a fraction of a pixel (which would cut their
/// last letter) while the name can still shrink.
const NAME_GIVES_WAY: f32 = 1_000_000.;
/// A job title's name longer than this many characters can shrink to a few letters and "…";
/// a shorter one is about that wide already and keeps its width.
const NAME_KEEPS_CHARS: usize = 6;
/// Length of the spinning arc while the total is unknown (in turns)
const SPINNER_SWEEP: f32 = 0.25;
/// Time for one full turn (ms)
const SPINNER_PERIOD_MS: u128 = 1200;
/// Time between ring frames while it moves: about 30 fps. Each frame redraws the whole window, so
/// the ring doesn't follow the display's refresh rate.
const RING_FRAME: Duration = Duration::from_millis(33);
/// Share of the gap to the real progress the ring covers each frame
const RING_EASE: f32 = 0.35;

/// Progress ring state of one Explorer: where the ring is drawn now, and whether its next frame is
/// already scheduled.
#[derive(Default)]
pub(crate) struct RingState {
    shown: Cell<f32>,
    frame_pending: Cell<bool>,
}

impl RingState {
    /// Where to draw the ring for `fraction` (`None`: total unknown, spinning): start and length
    /// in turns, and whether it is still moving (so it needs another frame).
    fn step(&self, fraction: Option<f32>, motion: bool, now_ms: u128) -> (f32, f32, bool) {
        if let Some(fraction) = fraction {
            // Draw a small arc even at the start so it visibly moves.
            let target = fraction.clamp(0.04, 1.);
            let current = self.shown.get();
            // A new job (progress dropped) jumps straight there; otherwise ease toward it.
            let next = if current <= 0. || target < current || !motion {
                target
            } else {
                current + (target - current) * RING_EASE
            };
            let moving = (target - next).abs() > 0.002;
            self.shown.set(if moving { next } else { target });
            (0., self.shown.get(), moving)
        } else {
            self.shown.set(0.);
            let turn = (now_ms % SPINNER_PERIOD_MS) as f32 / SPINNER_PERIOD_MS as f32;
            (turn, SPINNER_SWEEP, motion)
        }
    }

    /// Redraws the Explorer after [`RING_FRAME`], once however often it is asked.
    fn schedule_frame(self: &Rc<Self>, cx: &mut Context<Explorer>) {
        if self.frame_pending.replace(true) {
            return;
        }
        let ring = Rc::clone(self);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(RING_FRAME).await;
            ring.frame_pending.set(false);
            // The view may be closed by now; then there is nothing to draw.
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }
}

/// One list row, copied out of the global state so events can be attached while drawing.
struct Row {
    id: u64,
    icon: Icon,
    title: TitleParts,
    detail: String,
    source_path: Option<PathBuf>,
    dest_path: Option<PathBuf>,
    state: JobState,
    fraction: Option<f32>,
    stopping: bool,
    progress: Arc<OpProgress>,
    /// Undo history id, while the operation can still be undone.
    undo: Option<u64>,
    /// Redo stack id, for a finished undo that can still be redone.
    redo: Option<u64>,
    /// A failed job that can be tried again on the failed items.
    retry: bool,
    /// Its card asks to run items as administrator, or waits on the system's prompt (#586).
    admin: Option<crate::op_center::AdminAsk>,
    /// A job that failed on several items: the list of every one, and whether it is open.
    failures: Option<crate::shell::FailureList>,
    /// Waiting in the queue, or for the user's answer: nothing is done yet.
    waits: bool,
    /// Its card offers Pause, or Resume while `true` ([`crate::op_center::Job::can_pause`]).
    pause: Option<bool>,
}

/// Right-click context menu opened on an operation row, keyed by live `job_id` so paths never
/// go stale and evicted/cleared jobs automatically close the menu.
#[derive(Clone, Debug)]
pub(crate) struct OpsContextMenu {
    pub(crate) job_id: u64,
    pub(crate) position: Point<Pixels>,
}

/// The progress center's dropdown: whether it is open and its fade out once dismissed. Only
/// this module changes it; tests ask whether it is open and see it fading.
#[derive(Default)]
pub(crate) struct OpsList {
    open: bool,
    /// Just dismissed and fading out (see `motion::Leaving`).
    pub(crate) closing: Option<crate::motion::Leaving<()>>,
    /// Open right-click menu for copying a row's source/destination path.
    pub(crate) context_menu: Option<OpsContextMenu>,
}

impl OpsList {
    /// The list is open.
    pub(crate) const fn is_open(&self) -> bool {
        self.open
    }
}

/// Where the operation center button is drawn, which determines its shape and flyout anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpButtonStyle {
    /// Compact icon button in the title bar / window lead (fallback when sidebar is hidden, and
    /// standalone `PaneHost` tests).
    TitleBar,
    /// Full-width row immediately below the Arke top row in the expanded sidebar (`peek`: drawn
    /// inside the collapsed-sidebar hover peek overlay, using a distinct element ID).
    SidebarRow { peek: bool },
    /// Square icon button immediately below the Arke icon in the collapsed sidebar rail.
    Rail,
}

impl Explorer {
    /// The top bar's ring for the jobs `running`: its start and length, and whether all of them
    /// are paused. Then it stands still, grey, where they got to, as their bars do.
    fn header_ring(
        &self,
        running: &[&Row],
        overall: Option<f32>,
        cx: &mut Context<Self>,
    ) -> (f32, f32, bool) {
        let paused = running.iter().all(|row| row.pause == Some(true));
        let overall = overall.or_else(|| paused.then_some(0.));
        let (start, sweep) = self.ring_frame(overall, cx);
        (start, sweep, paused)
    }

    /// The ring's start and length for this frame (`overall`: progress, `None` while unknown),
    /// scheduling the next frame while it moves.
    fn ring_frame(&self, overall: Option<f32>, cx: &mut Context<Self>) -> (f32, f32) {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let (start, sweep, moving) = self.ring.step(overall, crate::motion::enabled(), now_ms);
        if moving {
            self.ring.schedule_frame(cx);
        }
        (start, sweep)
    }

    /// Opens or closes the list from its button; closing it there fades it out.
    fn toggle_ops(&mut self, cx: &mut Context<Self>) {
        if !self.close_ops(cx) {
            self.open_ops(cx);
        }
    }

    /// Opens the list (its button, or a click on the progress toast).
    pub(super) fn open_ops(&mut self, cx: &mut Context<Self>) {
        self.ops_list.open = true;
        self.ops_list.closing = None;
        self.ops_list.context_menu = None;
        OpCenter::mark_seen(cx);
        cx.notify();
    }

    /// Dismisses the operation row right-click context menu if open. Returns `true` only when a
    /// live (rendered) menu was dismissed; a stale menu whose job disappeared or lost its paths is
    /// cleared silently so callers such as Escape can proceed to closing the flyout.
    pub(crate) fn close_ops_context_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(menu) = self.ops_list.context_menu.take() else {
            return false;
        };
        let live = self.ops_list.is_open()
            && OpCenter::jobs(cx)
                .iter()
                .find(|job| job.id == menu.job_id)
                .is_some_and(|job| job.source_path.is_some() || job.dest_path.is_some());
        if live {
            cx.notify();
        }
        live
    }

    /// Dismisses the list (its button or a click outside): it fades out. Returns whether it was
    /// open.
    pub(crate) fn close_ops(&mut self, cx: &mut Context<Self>) -> bool {
        self.ops_list.context_menu = None;
        if !std::mem::take(&mut self.ops_list.open) {
            return false;
        }
        crate::motion::Leaving::start(self, (), |this| &mut this.ops_list.closing, cx);
        cx.notify();
        true
    }

    /// Top bar button plus its open list, with the line a screen reader is told of the jobs
    /// ([`crate::op_news`]).
    pub(super) fn render_op_center(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        self.render_sidebar_op_center(OpButtonStyle::TitleBar, true, window, cx)
    }

    /// Operation history trigger button and its flyout list, rendered in the sidebar (expanded row
    /// or collapsed rail icon) or title-bar fallback, always visible even with zero jobs.
    /// When `draw_flyout` is `false` (the hidden collapsed rail underneath an open `peek`
    /// overlay), only the button itself is rendered so flyout/scrim/row IDs never duplicate.
    pub(crate) fn render_sidebar_op_center(
        &self,
        style: OpButtonStyle,
        draw_flyout: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let button = self.op_center_and_list(style, draw_flyout, window, cx);
        if !draw_flyout {
            return button;
        }
        let (turn, line) = OpCenter::news(cx).unzip();
        let news_id = match style {
            OpButtonStyle::SidebarRow { peek: true } => "peek-op-news",
            _ => "op-news",
        };
        div()
            .id(news_id)
            // For the line to be in: the button and the list have names of their own.
            .role(gpui::Role::Group)
            .flex_none()
            .when(matches!(style, OpButtonStyle::SidebarRow { .. }), gpui::Styled::w_full)
            .a11y_announce_each(turn.unwrap_or(0), || line)
            .child(button)
            .into_any_element()
    }

    fn op_center_and_list(
        &self,
        style: OpButtonStyle,
        draw_flyout: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let jobs = OpCenter::jobs(cx);
        let rows = collect_rows(jobs, cx);
        let running: Vec<&Row> = rows
            .iter()
            .filter(|row| row.state == JobState::Running)
            .collect();
        // Several running: ring shows the average; any unknown total makes it spin.
        let overall = running
            .iter()
            .map(|row| row.fraction)
            .sum::<Option<f32>>()
            .map(|sum| sum / running.len().max(1) as f32);
        // Only show an indicator for unseen failures or cards waiting on administrator approval;
        // routine completions never show an unseen amber/yellow dot.
        let indicator = OpCenter::unseen(cx)
            .filter(|failed| *failed)
            .or_else(|| OpCenter::asking_admin(cx).then_some(false));
        let open = self.ops_list.is_open();
        let tip = if running.is_empty() {
            t!("ops.center_title").into_owned()
        } else {
            t!("ops.center_running", count = running.len()).into_owned()
        };
        let busy = !running.is_empty();
        // Speed next to the ring (first running job with a known speed)
        let speed = jobs
            .iter()
            .rev()
            .filter(|job| job.running())
            .find_map(crate::op_center::Job::speed_text);
        let ring = busy.then(|| self.header_ring(&running, overall, cx));
        let button = button(style, ring, indicator, open, tip, speed, cx);
        if !draw_flyout {
            return button.into_any_element();
        }
        let viewport = window.viewport_size();
        // A short window: the list ends above the window's edge (and scrolls) rather than being
        // pushed up over its own button.
        let top = match style {
            OpButtonStyle::TitleBar => (theme::h_bar() + theme::h_ctl()) / 2. + theme::s_4(),
            OpButtonStyle::SidebarRow { .. } => theme::h_bar() + theme::h_row_side() + theme::s_8(),
            OpButtonStyle::Rail => px(crate::workspace::RAIL_BUTTON) + theme::s_12(),
        };
        let width = panel_w(viewport.width);
        let max_h = panel_max_h()
            .min(viewport.height - top - theme::s_8())
            .max(theme::h_ctl() * 2.);
        if !open {
            let Some(ghost) = &self.ops_list.closing else {
                return button.into_any_element();
            };
            let panel = crate::motion::leave(
                panel(rows, width, max_h, cx),
                ghost.id("op-center-leave"),
                0.,
                -crate::motion::NUDGE,
            );
            return Self::op_center_with(style, button, None, panel, Vec::new());
        }
        let context_overlays = match self.ops_list.context_menu.as_ref() {
            Some(menu) => {
                let live_paths = rows
                    .iter()
                    .find(|row| row.id == menu.job_id)
                    .and_then(|row| {
                        (row.source_path.is_some() || row.dest_path.is_some())
                            .then(|| (row.source_path.clone(), row.dest_path.clone()))
                    });
                if let Some((source_path, dest_path)) = live_paths {
                    render_context_menu_overlays(
                        menu.position,
                        source_path,
                        dest_path,
                        viewport,
                        cx,
                    )
                } else {
                    let stale_id = menu.job_id;
                    let weak = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = weak.update(cx, |this, _| {
                            if this
                                .ops_list
                                .context_menu
                                .as_ref()
                                .is_some_and(|m| m.job_id == stale_id)
                            {
                                this.ops_list.context_menu = None;
                            }
                        });
                    });
                    Vec::new()
                }
            }
            None => Vec::new(),
        };
        let scrim = panel_scrim(viewport, cx);
        let panel = crate::motion::appear(
            panel(rows, width, max_h, cx),
            "op-center-appear",
            0.,
            -crate::motion::NUDGE,
        );
        Self::op_center_with(style, button, Some(scrim), panel, context_overlays)
    }

    /// The button with its list (open, or fading out), anchored cleanly inside the window without
    /// clipping off the left or right edge; `scrim` closes it on a click elsewhere.
    fn op_center_with(
        style: OpButtonStyle,
        button: gpui::Stateful<gpui::Div>,
        scrim: Option<gpui::Deferred>,
        panel: AnyElement,
        context_overlays: Vec<gpui::Deferred>,
    ) -> AnyElement {
        let (anchor, offset) = match style {
            OpButtonStyle::TitleBar => (
                gpui::Anchor::TopRight,
                div()
                    .absolute()
                    .top(theme::h_ctl() + theme::s_4())
                    .right_0(),
            ),
            OpButtonStyle::SidebarRow { .. } => (
                gpui::Anchor::TopLeft,
                div()
                    .absolute()
                    .top(theme::h_row_side() + theme::s_4())
                    .left(theme::s_12()),
            ),
            OpButtonStyle::Rail => (
                gpui::Anchor::TopLeft,
                div()
                    .absolute()
                    .top_0()
                    .left(px(crate::workspace::RAIL_BUTTON) + theme::s_8()),
            ),
        };
        let flyout = deferred(
            anchored()
                .anchor(anchor)
                .snap_to_window_with_margin(theme::s_8())
                .child(panel),
        )
        .with_priority(2);
        div()
            .relative()
            .flex_none()
            .when(
                matches!(style, OpButtonStyle::SidebarRow { .. }),
                gpui::Styled::w_full,
            )
            .child(button)
            .children(scrim)
            .child(offset.child(flyout))
            .children(context_overlays)
            .into_any_element()
    }
}

/// Copies the global operation list into newest-first display rows.
fn collect_rows(jobs: &[crate::op_center::Job], cx: &gpui::App) -> Vec<Row> {
    jobs.iter()
        .rev()
        .map(|job| Row {
            id: job.id,
            icon: crate::op_center::op_icon(job.verb),
            title: job.title_parts(),
            detail: job.detail(),
            source_path: job.source_path.clone(),
            dest_path: job.dest_path.clone(),
            state: job.state.clone(),
            fraction: job.fraction(),
            stopping: job.progress.cancel.load(Ordering::Relaxed),
            progress: Arc::clone(&job.progress),
            undo: job
                .undo
                .filter(|id| crate::explorer::UndoHistory::has(cx, *id)),
            redo: job
                .redo
                .filter(|id| crate::explorer::RedoStack::has(cx, *id)),
            retry: job.retry.is_some(),
            // Approved, it runs like any job.
            admin: job.admin_shown().cloned(),
            failures: job.failures.clone(),
            waits: job.queued() || job.asks(),
            pause: job.can_pause().then(|| job.paused()),
        })
        .collect()
}

/// Full-viewport scrim behind the open operation center flyout.
fn panel_scrim(viewport: gpui::Size<Pixels>, cx: &mut Context<Explorer>) -> gpui::Deferred {
    deferred(
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id("op-center-scrim")
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.close_ops(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.close_ops(cx);
                    }),
                ),
        ),
    )
    .with_priority(1)
}

/// Indicator dot on the operation center button (only for unseen failures or pending admin
/// prompts; never drawn for routine completed operations).
fn unseen_dot(failed: bool, peek: bool) -> gpui::Div {
    let selector = if peek {
        "peek-op-center-unseen-dot"
    } else {
        "op-center-unseen-dot"
    };
    div()
        .debug_selector(move || selector.to_owned())
        .size(theme::s_6())
        .flex_none()
        .rounded(theme::R_FULL)
        .bg(if failed {
            theme::danger()
        } else {
            theme::signal()
        })
}

/// Live progress ring while running, or history icon at rest.
fn trigger_glyph(ring: Option<(f32, f32, bool)>, open: bool) -> AnyElement {
    if let Some((start, sweep, paused)) = ring {
        self::ring(start, sweep, paused).into_any_element()
    } else {
        svg()
            .path(Icon::History.path())
            .size(theme::icon())
            .flex_none()
            .text_color(if open {
                theme::text()
            } else {
                theme::text_muted()
            })
            .into_any_element()
    }
}

/// Operation center trigger button: a ring while running (`ring`: its start and length in turns,
/// and whether every job running is paused, which greys it as their bars are), `Icon::History` at
/// rest, and a dot only if an operation failed or awaits administrator approval.
fn button(
    style: OpButtonStyle,
    ring: Option<(f32, f32, bool)>,
    unseen: Option<bool>,
    open: bool,
    tip: String,
    speed: Option<String>,
    cx: &mut Context<Explorer>,
) -> gpui::Stateful<gpui::Div> {
    let busy = ring.is_some();
    let glyph = trigger_glyph(ring, open);
    let (id, selector): (&'static str, &'static str) = match style {
        OpButtonStyle::SidebarRow { peek: true } => ("peek-op-center", "peek-op-center"),
        _ => ("op-center", "op-center"),
    };
    let base = div()
        .id(id)
        .debug_selector(move || selector.to_owned())
        .a11y_button(tip.clone())
        .a11y_open_close(open, cx.entity().downgrade(), |this, _, cx| {
            this.toggle_ops(cx);
        })
        .relative()
        .flex()
        .flex_none()
        .items_center()
        .rounded(theme::r_8())
        .cursor_pointer()
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.toggle_ops(cx);
        }));
    let speed_el = speed.filter(|_| busy).map(|speed| {
        div()
            .flex_none()
            .text_size(theme::fs_12())
            .text_color(theme::text_muted())
            .child(speed)
    });
    let peek = matches!(style, OpButtonStyle::SidebarRow { peek: true });
    let corner_dot = move |failed: bool| {
        unseen_dot(failed, peek)
            .absolute()
            .top(theme::s_4())
            .right(theme::s_4())
    };
    match style {
        OpButtonStyle::SidebarRow { .. } => base
            .mx(theme::s_8())
            .ml(theme::s_12())
            .h(theme::h_row_side())
            .px(theme::s_8())
            .gap(theme::s_8())
            .when(open, |d| d.bg(theme::wash_strong()))
            .when(!open, |d| d.hover(|s| s.bg(theme::wash())))
            .child(glyph)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::fs_13())
                    .text_color(if open || busy {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .child(tip),
            )
            .children(speed_el)
            .children(
                unseen
                    .filter(|_| !open)
                    .map(|failed| unseen_dot(failed, peek)),
            ),
        OpButtonStyle::Rail => base
            .size(px(crate::workspace::RAIL_BUTTON))
            .justify_center()
            .when(open, |d| d.bg(theme::wash_strong()))
            .when(!open, |d| d.hover(|s| s.bg(theme::wash())))
            .child(glyph)
            .children(unseen.filter(|_| !open).map(corner_dot))
            .when(!open, |d| d.tooltip(crate::workspace::tooltip(tip))),
        OpButtonStyle::TitleBar => base
            .h(theme::h_ctl())
            .min_w(theme::h_ctl())
            .px(if speed_el.is_some() {
                theme::s_8()
            } else {
                px(0.)
            })
            .gap(theme::s_6())
            .justify_center()
            .when(open, |d| d.bg(theme::wash_strong()))
            .hover(|s| s.bg(theme::wash_strong()))
            .children(speed_el)
            .child(glyph)
            // Finished while the list was closed: dot in the top-right (red if anything failed)
            .children(unseen.filter(|_| !open).map(corner_dot))
            // No tooltip while its list is open: it would sit on top of it.
            .when(!open, |d| d.tooltip_below(tip)),
    }
}

/// The open list: the header (title, "Pause queue", "Clear finished"), a hairline, then one row
/// per job (newest first) with a hairline between rows. The header and the rows share one inset,
/// so their left and right edges line up.
fn panel(
    rows: Vec<Row>,
    width: Pixels,
    max_h: Pixels,
    cx: &mut Context<Explorer>,
) -> gpui::Stateful<gpui::Div> {
    let any_finished = rows.iter().any(|row| row.state != JobState::Running);
    let any_running = rows.iter().any(|row| row.state == JobState::Running);
    let paused = crate::op_queue::paused();
    let mut list: Vec<AnyElement> = Vec::with_capacity(rows.len().max(1) * 2);
    if rows.is_empty() {
        list.push(
            div()
                .id("op-center-empty")
                .debug_selector(|| "op-center-empty".to_owned())
                .px(theme::s_8())
                .py(theme::s_12())
                .text_size(theme::fs_13())
                .text_color(theme::text_muted())
                .child(t!("ops.center_empty").into_owned())
                .into_any_element(),
        );
    } else {
        for (ix, row) in rows.into_iter().enumerate() {
            if ix > 0 {
                list.push(rule(format!("op-center-rule-{ix}")).into_any_element());
            }
            list.push(job_row(ix, row, cx));
        }
    }
    div()
        .id("op-center-panel")
        .debug_selector(|| "op-center-panel".to_owned())
        .a11y(gpui::Role::List, t!("ops.center_title"))
        .occlude()
        .w(width)
        .max_h(max_h)
        .overflow_y_scroll()
        .p(theme::s_8())
        .flex()
        .flex_col()
        .rounded(theme::r_12())
        .bg(theme::overlay())
        .shadow(theme::elev_3())
        .text_size(theme::fs_14())
        .text_color(theme::text())
        .child(header(any_running || paused, paused, any_finished, cx))
        .child(rule("op-center-header-rule".to_owned()).my(theme::s_2()))
        .children(list)
}

/// The title with the queue's buttons. They are always both there, greyed out while they have
/// nothing to act on, so the header reads the same whatever the list holds. When a language's
/// labels don't fit beside the title, the buttons move to a line of their own below it, kept at
/// the right edge.
fn header(
    can_pause: bool,
    paused: bool,
    any_finished: bool,
    cx: &mut Context<Explorer>,
) -> impl IntoElement {
    div()
        .debug_selector(|| "op-center-header".to_owned())
        .flex_none()
        .min_h(theme::h_ctl_sm())
        .px(theme::s_8())
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(theme::s_8())
        .gap_y(theme::s_2())
        .child(
            div()
                .flex_auto()
                .min_w_0()
                .truncate()
                .text_size(theme::fs_13())
                .font_weight(theme::FW_STRONG)
                .child(t!("ops.center_title").into_owned()),
        )
        .child(
            div()
                .debug_selector(|| "op-center-header-actions".to_owned())
                .ml_auto()
                .flex()
                .flex_wrap()
                .justify_end()
                .items_center()
                .gap(theme::s_4())
                .child(pause_button(can_pause, paused, cx))
                .child(clear_button(any_finished, cx)),
        )
}

/// The hairline under the header and between two jobs, inset like the rows' content.
fn rule(selector: String) -> gpui::Div {
    div()
        .debug_selector(move || selector)
        .flex_none()
        .mx(theme::s_8())
        .h(px(1.))
        .bg(theme::line())
}

/// One job (`ix`: its place in the list): the icon, then the title, status line and progress
/// bar, then its button (Cancel, with Pause before it while it runs; Retry, Undo or Redo) or a
/// check. The icon and the buttons are centered on the text between them, so they sit with the
/// job rather than on its first line.
#[expect(
    clippy::too_many_lines,
    reason = "one job row: icon, text, bar and each button, read top to bottom"
)]
fn job_row(ix: usize, mut row: Row, cx: &mut Context<Explorer>) -> AnyElement {
    if let Some(ask) = row.admin.take() {
        return admin_row(ix, row, &ask, cx);
    }
    let running = row.state == JobState::Running;
    let failed = matches!(row.state, JobState::Failed(_));
    let trailing = match &row.state {
        JobState::Running if !row.stopping => Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(theme::s_4())
                .children(
                    row.pause
                        .map(|paused| pause_job_button(ix, &row, paused, cx)),
                )
                .child(cancel_button(ix, &row, cx))
                .into_any_element(),
        ),
        // Failed on some items: Retry those (what was done, if anything, stays undoable via
        // Ctrl+Z).
        JobState::Failed(_) if row.retry => Some(retry_button(ix, row.id, cx)),
        // Finished and still undoable: Undo, the same as Ctrl+Z but for this operation.
        _ if row.undo.is_some() => row.undo.map(|undo| undo_button(ix, row.id, undo, cx)),
        // A finished undo that can still be redone: Redo, the same as Ctrl+Y.
        _ if row.redo.is_some() => row.redo.map(|redo| redo_button(ix, row.id, redo, cx)),
        JobState::Done { .. } => Some(
            svg()
                .path(Icon::Check.path())
                .size(theme::icon())
                .flex_none()
                .text_color(theme::text_subtle())
                .into_any_element(),
        ),
        _ => None,
    };
    let tint = if failed {
        theme::danger()
    } else {
        theme::text_muted()
    };
    let failures = row.failures.take().filter(|_| failed);
    let source_path = row.source_path.take();
    let dest_path = row.dest_path.take();
    let job_id = row.id;
    let job = usize::try_from(row.id).unwrap_or(0);
    div()
        .id(("op-center-job", job))
        .debug_selector(move || format!("op-center-row-{ix}"))
        .a11y_lazy(gpui::Role::ListItem, || {
            crate::a11y::item_label(&row.title.text(), &[&row.detail])
        })
        .flex_none()
        .px(theme::s_8())
        .py(theme::s_6())
        .flex()
        .items_center()
        .gap(theme::s_8())
        .rounded(theme::r_8())
        .hover(|s| s.bg(theme::wash()))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_ops_context_menu(job_id, event.position, cx);
            }),
        )
        .child(
            svg()
                .debug_selector(move || format!("op-center-row-{ix}-icon"))
                .path(row.icon.path())
                .size(theme::icon())
                .flex_none()
                .text_color(tint),
        )
        .child(
            div()
                .debug_selector(move || format!("op-center-row-{ix}-text"))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(theme::s_2())
                .child(title_line(ix, row.title))
                .child(
                    div()
                        .text_size(theme::fs_12())
                        .line_clamp(3)
                        .text_color(tint)
                        .child(row.detail),
                )
                .when_some(source_path, |d, path| {
                    d.child(path_line(
                        ("op-center-src", job),
                        format!("op-center-row-{ix}-source"),
                        t!("ops.source_label").into_owned(),
                        &path,
                    ))
                })
                .when_some(dest_path, |d, path| {
                    d.child(path_line(
                        ("op-center-dst", job),
                        format!("op-center-row-{ix}-dest"),
                        t!("ops.dest_label").into_owned(),
                        &path,
                    ))
                })
                .when_some(failures, |d, list| {
                    d.child(failures_toggle(ix, job, &list, cx))
                        .when(list.open, |d| d.child(failures_list(job, &list)))
                })
                .when(running, |d| {
                    d.child(
                        div()
                            .id("op-center-progress")
                            .a11y_progress(row.fraction)
                            .mt(theme::s_2())
                            .h(theme::s_4())
                            .w_full()
                            .rounded(theme::R_FULL)
                            .bg(theme::line())
                            .overflow_hidden()
                            // Queued or asking: an empty track, nothing is happening yet.
                            .when(!row.waits, |d| {
                                d.child(
                                    div()
                                        .debug_selector(move || format!("op-{job}-bar"))
                                        .h_full()
                                        .rounded(theme::R_FULL)
                                        // Paused: grey, standing still where it got to.
                                        .bg(if row.pause == Some(true) {
                                            theme::text_subtle()
                                        } else {
                                            theme::signal()
                                        })
                                        .w(gpui::relative(row.fraction.unwrap_or(0.3))),
                                )
                            }),
                    )
                }),
        )
        .children(trailing)
        .into_any_element()
}

/// Compact source/destination metadata line under a job row, truncated with a full-path hover
/// tooltip.
fn path_line(
    id: impl Into<gpui::ElementId>,
    selector: String,
    label: String,
    path: &Path,
) -> gpui::Stateful<gpui::Div> {
    let full = shown_text(path);
    div()
        .id(id)
        .debug_selector(move || selector)
        .min_w_0()
        .flex()
        .items_center()
        .gap(theme::s_4())
        .tooltip(crate::workspace::tooltip(full.clone()))
        .child(
            div()
                .flex_none()
                .text_size(theme::fs_11())
                .text_color(theme::text_subtle())
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(theme::fs_11())
                .text_color(theme::text_muted())
                .child(full),
        )
}

/// Opens the right-click context menu for an operation row, or dismisses any open one when the
/// row has neither a source nor a destination path.
impl Explorer {
    fn open_ops_context_menu(
        &mut self,
        job_id: u64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let has_paths = OpCenter::jobs(cx)
            .iter()
            .find(|job| job.id == job_id)
            .is_some_and(|job| job.source_path.is_some() || job.dest_path.is_some());
        self.ops_list.context_menu = has_paths.then_some(OpsContextMenu { job_id, position });
        cx.notify();
    }
}

/// Deferred scrim + floating menu for copying a job's live source and/or destination path.
fn render_context_menu_overlays(
    position: Point<Pixels>,
    source_path: Option<PathBuf>,
    dest_path: Option<PathBuf>,
    viewport: gpui::Size<Pixels>,
    cx: &mut Context<Explorer>,
) -> Vec<gpui::Deferred> {
    let scrim = deferred(
        anchored().position(point(px(0.), px(0.))).child(
            div()
                .id("op-center-menu-scrim")
                .w(viewport.width)
                .h(viewport.height)
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.close_ops_context_menu(cx);
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.close_ops_context_menu(cx);
                    }),
                ),
        ),
    )
    .with_priority(3);
    let mut rows: Vec<AnyElement> = Vec::with_capacity(2);
    if let Some(source) = source_path {
        rows.push(
            MenuRow::new(
                "op-center-copy-source",
                t!("ops.copy_source_path").into_owned(),
            )
            .selector("op-center-copy-source")
            .icon(Icon::CopyPath)
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                this.copy_paths(&[(source.clone(), false)], cx);
                this.close_ops_context_menu(cx);
            }))
            .into_any_element(),
        );
    }
    if let Some(dest) = dest_path {
        rows.push(
            MenuRow::new("op-center-copy-dest", t!("ops.copy_dest_path").into_owned())
                .selector("op-center-copy-dest")
                .icon(Icon::CopyPath)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.copy_paths(&[(dest.clone(), false)], cx);
                    this.close_ops_context_menu(cx);
                }))
                .into_any_element(),
        );
    }
    let panel = div()
        .id("op-center-context-menu")
        .debug_selector(|| "op-center-context-menu".to_owned())
        .role(gpui::Role::Menu)
        .aria_label(t!("ops.center_title"))
        .occlude()
        .min_w(theme::menu_min_w())
        .py(theme::menu_inset())
        .flex()
        .flex_col()
        .rounded(theme::r_12())
        .bg(theme::overlay())
        .shadow(theme::elev_menu())
        .ui_font()
        .text_size(theme::fs_14())
        .text_color(theme::text())
        .children(rows);
    let popup = deferred(
        anchored()
            .position(position)
            .anchor(gpui::Anchor::TopLeft)
            .snap_to_window_with_margin(theme::s_8())
            .child(panel),
    )
    .with_priority(4);
    vec![scrim, popup]
}

/// "Show all 12" under a failed row's summary, which opens the list of every failed item.
fn failures_toggle(
    ix: usize,
    job: usize,
    list: &crate::shell::FailureList,
    cx: &mut Context<Explorer>,
) -> AnyElement {
    let label = if list.open {
        t!("toast.failures_hide")
    } else {
        t!("toast.failures_show", count = list.lines.len())
    }
    .into_owned();
    text_button(
        ("op-center-failures", job),
        label.clone(),
        true,
        cx.listener(move |_, _: &ClickEvent, _, cx| {
            OpCenter::toggle_failures(cx, job as u64);
            cx.notify();
        }),
    )
    .debug_selector(move || format!("op-center-failures-{ix}"))
    .a11y_button(label)
    .self_start()
    .into_any_element()
}

/// Every failed item of a row, name and reason each; it scrolls when the list is long.
fn failures_list(job: usize, list: &crate::shell::FailureList) -> AnyElement {
    div()
        .id(("op-center-failure-list", job))
        .max_h(crate::theme::scaled_px(160.))
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(theme::s_2())
        .text_size(theme::fs_12())
        .text_color(theme::text_muted())
        .children(list.lines.iter().map(|line| div().child(line.clone())))
        .into_any_element()
}

/// A job's title on one line. When it doesn't fit, a long name gives way to "…" first, down to
/// `theme::s_32()` (a few letters); then the words between the name and the count do (a long
/// "and others to Recycle Bin"). The operation before the name, and the count with what follows
/// it, never shrink, so "(4 items)" always shows.
fn title_line(ix: usize, title: TitleParts) -> impl IntoElement {
    let TitleParts {
        before,
        name,
        between,
        tail,
    } = title;
    // A short name keeps its width: a minimum wider than the name would leave a gap after it.
    let long_name = name.chars().count() > NAME_KEEPS_CHARS;
    // No subject yet: the operation is the whole title and is cut short like one.
    let only_op = name.is_empty() && between.is_empty() && tail.is_empty();
    let piece = |text: String| (!text.is_empty()).then(|| div().child(text));
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_size(theme::fs_13())
        .flex()
        .children(piece(before).map(|d| {
            if only_op {
                d.min_w_0().truncate()
            } else {
                d.flex_none()
            }
        }))
        .children(piece(name).map(|d| {
            let d = d.debug_selector(move || format!("op-center-row-{ix}-name"));
            if long_name {
                d.flex_shrink(NAME_GIVES_WAY)
                    .min_w(theme::s_32())
                    .truncate()
            } else {
                d.flex_none()
            }
        }))
        .children(piece(between).map(|d| d.min_w_0().truncate()))
        .children(piece(tail).map(|d| {
            d.debug_selector(move || format!("op-center-row-{ix}-count"))
                .flex_none()
        }))
}

/// A quiet text button (Cancel, Undo, Pause queue): a subtle button, the same in the header and
/// the rows. Greyed out and inert unless `enabled`.
fn text_button(
    id: impl Into<gpui::ElementId>,
    label: String,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    crate::components::Button::new(id, label)
        .variant(crate::components::ButtonVariant::Subtle)
        .disabled(!enabled)
        .into_div()
        .when(enabled, |d| d.on_click(on_click))
}

/// "Clear finished": removes the finished jobs from the list.
fn clear_button(enabled: bool, cx: &mut Context<Explorer>) -> AnyElement {
    text_button(
        "op-center-clear",
        t!("ops.center_clear").into_owned(),
        enabled,
        cx.listener(|this, _: &ClickEvent, _, cx| {
            this.ops_list.context_menu = None;
            OpCenter::clear_finished(cx);
            // Nothing left in the list once everything is cleared, so close it.
            if OpCenter::jobs(cx).is_empty() {
                this.ops_list.open = false;
            }
            cx.notify();
        }),
    )
    .debug_selector(|| "op-center-clear".to_owned())
    .a11y_button(t!("ops.center_clear"))
    .a11y_disabled(!enabled)
    .into_any_element()
}

/// "Cancel" on a running (or queued) row.
fn cancel_button(ix: usize, row: &Row, cx: &mut Context<Explorer>) -> AnyElement {
    let progress = Arc::clone(&row.progress);
    text_button(
        ("op-center-cancel", usize::try_from(row.id).unwrap_or(0)),
        t!("toast.cancel").into_owned(),
        true,
        cx.listener(move |_, _: &ClickEvent, _, cx| {
            // A paused job wakes up to stop.
            progress.request_cancel();
            // A queued job leaves the line right away.
            crate::op_queue::wake();
            cx.notify();
        }),
    )
    .debug_selector(move || format!("op-center-action-{ix}"))
    .a11y_button(t!("toast.cancel"))
    .into_any_element()
}

/// Pause on a running row, before its Cancel, or Resume while it is `paused`: a word, as Cancel
/// and Retry are, and as on the job's toast.
fn pause_job_button(ix: usize, row: &Row, paused: bool, cx: &mut Context<Explorer>) -> AnyElement {
    let progress = Arc::clone(&row.progress);
    let label = if paused {
        t!("ops.resume")
    } else {
        t!("ops.pause")
    };
    let id = usize::try_from(row.id).unwrap_or(0) * 2 + usize::from(paused);
    text_button(
        ("op-center-hold", id),
        label.into_owned(),
        true,
        cx.listener(move |_, _: &ClickEvent, _, cx| {
            OpCenter::set_paused(cx, &progress, !paused);
            cx.notify();
        }),
    )
    .debug_selector(move || format!("op-center-row-{ix}-pause"))
    .into_any_element()
}

/// "Retry" on a failed row: runs the operation again on the items that failed.
fn retry_button(ix: usize, row: u64, cx: &mut Context<Explorer>) -> AnyElement {
    text_button(
        ("op-center-retry", usize::try_from(row).unwrap_or(0)),
        t!("toast.retry").into_owned(),
        true,
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(op) = OpCenter::take_retry(cx, row) {
                this.retry_op(op, cx);
            }
        }),
    )
    .debug_selector(move || format!("op-center-action-{ix}"))
    .a11y_button(t!("toast.retry"))
    .into_any_element()
}

/// Continue (and Skip, for several items) on an operation row waiting for administrator approval.
fn admin_answers(
    ix: usize,
    id: u64,
    ask: &crate::op_center::AdminAsk,
    cx: &mut Context<Explorer>,
) -> Option<gpui::Div> {
    let job = usize::try_from(id).unwrap_or(0);
    ask.asks().then(|| {
        div()
            .ml_auto()
            .flex()
            .flex_none()
            .items_center()
            .gap(theme::s_4())
            .child(
                crate::components::Button::new(
                    ("op-center-continue", job),
                    t!("elevate.continue").into_owned(),
                )
                .variant(crate::components::ButtonVariant::Primary)
                .uac_shield()
                .selector(format!("op-center-action-{ix}"))
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.continue_admin(id, cx);
                })),
            )
            .when(ask.of > 1, |d| {
                d.child(
                    crate::components::Button::new(
                        ("op-center-skip", job),
                        t!("elevate.skip").into_owned(),
                    )
                    .selector(format!("op-center-skip-{ix}"))
                    // Skip: the items stay as they are, and the job is the failure it was.
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        OpCenter::decline_admin(cx, id);
                        cx.notify();
                    })),
                )
            })
    })
}

/// A job whose card asks to run items as administrator (#586), the same as its toast: the UAC
/// shield, the sentence naming what and where, and under it how many items wait (or the item's
/// name) or that the system's prompt waits; Continue (and Skip, for several items) while it asks.
/// Neutral, not red: it asks, it isn't a failure yet.
fn admin_row(
    ix: usize,
    row: Row,
    ask: &crate::op_center::AdminAsk,
    cx: &mut Context<Explorer>,
) -> AnyElement {
    let sentence = super::elevate::card_sentence(ask);
    let status = super::elevate::status(ask);
    let label = crate::a11y::item_label(&sentence, &[&status]);
    let names_item = ask.phase == crate::op_center::AdminPhase::Asking && ask.of <= 1;
    let id = row.id;
    let job = usize::try_from(id).unwrap_or(0);
    let source_path = row.source_path;
    let dest_path = row.dest_path;
    let answers = admin_answers(ix, id, ask, cx);
    div()
        .id(("op-center-job", job))
        .debug_selector(move || format!("op-center-row-{ix}"))
        .a11y_lazy(gpui::Role::ListItem, move || label)
        .flex_none()
        .px(theme::s_8())
        .py(theme::s_6())
        .flex()
        .items_start()
        .gap(theme::s_8())
        .rounded(theme::r_8())
        .hover(|s| s.bg(theme::wash()))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_ops_context_menu(id, event.position, cx);
            }),
        )
        .child(
            div()
                .debug_selector(move || format!("op-center-row-{ix}-icon"))
                .pt(theme::s_2())
                .child(crate::components::uac_shield(theme::icon())),
        )
        .child(
            // Like the toast's card: the whole sentence, then its line with the answers beside it
            // (under it, at the right, when the two don't fit).
            div()
                .debug_selector(move || format!("op-center-row-{ix}-text"))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(theme::s_2())
                .child(div().text_size(theme::fs_13()).child(sentence))
                .when_some(source_path, |d, path| {
                    d.child(path_line(
                        ("op-center-src", job),
                        format!("op-center-row-{ix}-source"),
                        t!("ops.source_label").into_owned(),
                        &path,
                    ))
                })
                .when_some(dest_path, |d, path| {
                    d.child(path_line(
                        ("op-center-dst", job),
                        format!("op-center-row-{ix}-dest"),
                        t!("ops.dest_label").into_owned(),
                        &path,
                    ))
                })
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_x(theme::s_8())
                        .gap_y(theme::s_4())
                        .child(
                            div()
                                .when(names_item, gpui::Styled::flex_1)
                                .when(!names_item, gpui::Styled::flex_auto)
                                .min_w_0()
                                .text_size(theme::fs_12())
                                .text_color(theme::text_muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_middle()
                                .child(status),
                        )
                        .children(answers),
                ),
        )
        .into_any_element()
}

/// "Undo" on a finished row: undoes that operation like Ctrl+Z would, even if newer ones exist.
fn undo_button(ix: usize, row: u64, undo: u64, cx: &mut Context<Explorer>) -> AnyElement {
    text_button(
        ("op-center-undo", usize::try_from(row).unwrap_or(0)),
        t!("toast.undo").into_owned(),
        true,
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.undo_op(undo, cx);
        }),
    )
    .debug_selector(move || format!("op-center-action-{ix}"))
    .a11y_button(t!("toast.undo"))
    .into_any_element()
}

/// "Redo" on a finished undo: redoes that operation like Ctrl+Y would.
fn redo_button(ix: usize, row: u64, redo: u64, cx: &mut Context<Explorer>) -> AnyElement {
    text_button(
        ("op-center-redo", usize::try_from(row).unwrap_or(0)),
        t!("toast.redo").into_owned(),
        true,
        cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.redo_op(redo, cx);
        }),
    )
    .debug_selector(move || format!("op-center-action-{ix}"))
    .a11y_button(t!("toast.redo"))
    .into_any_element()
}

/// "Pause queue" / "Resume": holds jobs that haven't started. Pause only matters while something
/// is running or waiting (`enabled`), or to resume. A running job can't be paused halfway
/// (Windows' copy engine), so the tooltip says that it finishes first.
fn pause_button(enabled: bool, paused: bool, cx: &mut Context<Explorer>) -> AnyElement {
    let label = if paused {
        t!("ops.queue_resume")
    } else {
        t!("ops.queue_pause")
    };
    text_button(
        "op-center-pause",
        label.into_owned(),
        enabled,
        cx.listener(move |_, _: &ClickEvent, _, cx| {
            crate::op_queue::set_paused(!paused);
            cx.notify();
        }),
    )
    .debug_selector(|| "op-center-pause".to_owned())
    .a11y_toggle(t!("ops.queue_pause"), paused)
    .aria_description(t!("ops.queue_pause_tip").into_owned())
    .a11y_disabled(!enabled)
    .when(paused, |d| d.text_color(theme::text()))
    .tooltip_below(t!("ops.queue_pause_tip").into_owned())
    .into_any_element()
}

/// Ring: a thin track with the done portion on top, or a short spinning arc while the total is
/// unknown. Both are SVG layers (see `assets::ring_arc`), drawn as sprites: vector paths would
/// need a window-sized multisampled texture each frame.
fn ring(start: f32, sweep: f32, paused: bool) -> impl IntoElement {
    let layer = |path: SharedString| {
        svg()
            .absolute()
            .top_0()
            .left_0()
            .size(theme::icon())
            .path(path)
    };
    div()
        .relative()
        .flex_none()
        .size(theme::icon())
        .child(layer(crate::assets::RING_TRACK.into()).text_color(theme::line_strong()))
        .child(
            layer(crate::assets::ring_arc(sweep).into())
                .text_color(if paused {
                    theme::text_subtle()
                } else {
                    theme::signal()
                })
                .with_transformation(Transformation::rotate(radians(
                    start * std::f32::consts::TAU,
                ))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_eases_toward_progress_and_then_rests() {
        let ring = RingState::default();
        // A new job starts where its progress is.
        assert_eq!(ring.step(Some(0.5), true, 0), (0., 0.5, false));
        // Progress moves on: the ring follows over a few frames, then stops asking for them.
        let (_, first, moving) = ring.step(Some(0.9), true, 0);
        assert!(moving && first > 0.5 && first < 0.9, "{first}");
        let mut frames = 1;
        while ring.step(Some(0.9), true, 0).2 {
            frames += 1;
            assert!(frames < 30, "the ring never settles");
        }
        assert_eq!(ring.step(Some(0.9), true, 0), (0., 0.9, false));
    }

    #[test]
    fn without_motion_the_ring_jumps_and_never_animates() {
        let ring = RingState::default();
        ring.step(Some(0.2), false, 0);
        assert_eq!(ring.step(Some(0.7), false, 0), (0., 0.7, false));
        assert!(!ring.step(None, false, 300).2, "the spinner stands still");
    }

    #[test]
    fn the_spinner_turns_with_time() {
        let ring = RingState::default();
        let (at_0, sweep, moving) = ring.step(None, true, 0);
        assert!(moving);
        assert_eq!(sweep, SPINNER_SWEEP);
        let (quarter, ..) = ring.step(None, true, SPINNER_PERIOD_MS / 4);
        assert!((quarter - at_0 - 0.25).abs() < 1e-6, "{quarter}");
    }
}

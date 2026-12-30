// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! The sidebar's dividers: its right edge, dragged smoothly to any width (including down to
//! `0 px` with no minimum clamp or snap-to-rail) or double-clicked back to the default width,
//! and the places' height the line above the tabs was dragged to.

use gpui::{Context, MouseDownEvent, MouseMoveEvent, Pixels, Window, div, prelude::*, px};

use super::Workspace;
use crate::settings::SettingsStore;
use crate::splitter::{DragEnd, Splitter};
use crate::theme;

impl Workspace {
    /// Saves the sidebar width the drag ended on (if one was under way). If dragged down to
    /// `0 px` while the sidebar holds keyboard focus, returns focus to the active pane.
    pub(crate) fn finish_sidebar_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !std::mem::take(&mut self.dividers.sidebar) {
            log::debug!(target: "arke::splitter", "sidebar-edge: no drag under way");
            return;
        }
        let width = theme::sidebar_base();
        log::debug!(target: "arke::splitter", "sidebar-edge: drag ended, width {width} saved");
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_width = width, cx));
        if theme::sidebar_full_width() <= px(0.)
            && self.sidebar.read(cx).focus.contains_focused(window, cx)
        {
            self.focus_active(window, cx);
        }
        cx.notify();
    }

    /// Saves the places' height the drag of the line above the tabs ended on (at 100% scale), as
    /// tall as they were drawn: a drag past what the tabs leave stops where they stopped. A press
    /// that didn't move saves nothing.
    pub(crate) fn finish_split_drag(&mut self, cx: &mut Context<Self>) {
        let Some((_, from, to)) = self.sidebar.update(cx, |s, _| s.places_divider.take()) else {
            return;
        };
        if from == to {
            cx.notify();
            return;
        }
        let drawn = f32::from(self.sidebar.read(cx).split_area_height(cx));
        let base = drawn * 100. / theme::scale_pct() as f32;
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_split = base, cx));
        cx.notify();
    }

    /// Double-click on the sidebar edge: back to the default width (`248 px`).
    pub(crate) fn reset_sidebar_width(cx: &mut Context<Self>) {
        theme::set_sidebar_base(-1.);
        SettingsStore::global(cx).update(cx, |s, cx| s.update(|st| st.sidebar_width = -1., cx));
        cx.notify();
    }

    /// Drag handle on the sidebar's right edge. Stays reachable on the window's left edge even
    /// when the sidebar is dragged all the way down to `0 px`.
    pub(super) fn render_sidebar_edge(&self, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
        let at = theme::sidebar_full_width();
        let max_left = if self.last_viewport_width > px(0.) {
            (self.last_viewport_width - px(8.)).max(px(0.))
        } else {
            at
        };
        let hit = div()
            .absolute()
            .top_0()
            .bottom_0()
            .left((at - px(4.)).clamp(px(0.), max_left))
            .w(px(8.));
        let line = div().h_full().w(px(2.)).mx_auto();
        Some(
            Splitter::new("sidebar-edge", gpui::CursorStyle::ResizeColumn)
                .dragging(self.dividers.sidebar)
                .on_start(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.dividers.sidebar = true;
                    let base = theme::sidebar_base();
                    if base > 0. {
                        this.dividers.sidebar_from = base;
                    }
                    log::debug!(target: "arke::splitter", "sidebar-edge: dragging");
                    cx.notify();
                }))
                .on_double_click(cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    Self::reset_sidebar_width(cx);
                }))
                .on_drag(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                    this.drag_sidebar_edge(e.position.x, window, cx);
                }))
                .on_end(cx.listener(|this, _: &DragEnd, window, cx| {
                    this.finish_sidebar_drag(window, cx);
                }))
                .render(hit, line)
                .into_any_element(),
        )
    }

    /// The sidebar's edge dragged to `x`: smoothly tracks the pointer to any width down to `0 px`
    /// without clamping to a minimum width or snapping to a collapsed rail.
    fn drag_sidebar_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let scale = theme::scale_pct() as f32 / 100.;
        let max_base = (f32::from(window.viewport_size().width) - 8.).max(0.) / scale;
        let base = (f32::from(x) / scale).clamp(0., max_base);
        if theme::set_sidebar_base(base) {
            cx.notify();
        }
    }
}

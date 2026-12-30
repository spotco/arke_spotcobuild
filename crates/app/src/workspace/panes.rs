// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Dual pane: splitting a tab and merging two, the panes' layout, and drawing the area under the
//! title row with the divider between the panes and their shared preview.

use std::path::{Path, PathBuf};
use std::time::Instant;

use gpui::{AnyElement, Context, Entity, Window, div, prelude::*, px};

use super::sides::Spot;
use super::{Tab, Workspace};
use crate::explorer::{Explorer, PaneInfo};
use crate::theme;

/// A split tab put together by dragging a tab onto another (`merge_tabs`): what the dragged tab
/// had of its own, so closing the split gives both tabs back (#1300).
pub(super) struct Merged {
    /// The dragged tab's id and its side.
    id: u64,
    side: gpui::EntityId,
    pinned: bool,
    name: Option<String>,
    /// The split tab took its pin from the dragged tab.
    carried: bool,
}

impl Merged {
    /// The side (its view) that was a tab of its own.
    pub(super) const fn side(&self) -> gpui::EntityId {
        self.side
    }

    /// Makes `tab`, that side alone, the tab it was. Returns whether the other side had its pin
    /// from it, and loses it now.
    pub(super) fn give_back(self, tab: &mut Tab) -> bool {
        tab.id = self.id;
        tab.pinned = self.pinned;
        tab.name = self.name;
        self.carried
    }

    /// The split tab was pinned or unpinned since: that is the choice for the tab left after
    /// closing the split, and the dragged tab comes back without a pin.
    pub(super) fn repinned(&mut self) {
        self.pinned = false;
        self.name = None;
        self.carried = false;
    }
}

impl Workspace {
    /// Opens `path` beside tab `tab_ix`, on the right, as a docked split pane.
    pub(crate) fn split(
        &mut self,
        tab_ix: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_folder = self
            .tabs
            .get(tab_ix)
            .and_then(|t| t.view().read(cx).display_path())
            .is_some_and(|here| crate::explorer::same_folder(here, &path));
        if let Some(tab) = self.tabs.get(tab_ix)
            && let Some(leaf) = self.dock.leaf_of_tab(tab.id)
        {
            self.dock.activate_tab(tab.id);
            self.dock.set_active_leaf(leaf);
            self.sync_active_from_dock();
        }
        let was_single = self.dock.is_single_leaf();
        self.split_pane_in_direction(super::DockAxis::Horizontal, Some(path), window, cx);
        self.fresh_split_tab = (was_single && same_folder)
            .then(|| self.tabs.get(self.active).map(|t| t.id))
            .flatten();
    }

    /// Splits a tab into two panes, opening `path` on the right as the active side. In a pinned
    /// tab that side isn't pinned: it opens on the tab's own folder, so kept there it could never
    /// show another one (#1366).
    pub(crate) fn split_tab(
        &mut self,
        tab_ix: usize,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.tabs.get(tab_ix).is_none_or(Tab::is_split) {
            return;
        }
        let mut pane = self.make_pane(path, None, Instant::now(), window, cx);
        self.slide_in(pane.view.entity_id());
        let tab = &mut self.tabs[tab_ix];
        tab.hold_all();
        pane.free = tab.pinned;
        tab.panes.push(pane);
        tab.active_pane = 1;
        tab.pair = super::sides::Pair::default();
        self.active = tab_ix;
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Unsplits, keeping `keep` and collapsing a 2-pane dock layout back to 1 pane.
    pub(super) fn unsplit(
        &mut self,
        tab_ix: usize,
        keep: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.tabs.get(tab_ix) else {
            return;
        };
        if !tab.is_split() {
            let keep_leaf = self
                .dock
                .leaf_of_tab(tab.id)
                .unwrap_or(self.dock.active_leaf);
            self.unsplit_dock(keep_leaf, window, cx);
            return;
        }
        if tab.merged.is_some() {
            self.take_apart(tab_ix, keep, window, cx);
            return;
        }
        self.close_pane(tab_ix, 1 - keep.min(1), window, cx);
    }

    /// The split button and its command, at the pane `spot`: splits a single pane horizontally
    /// into two, collapses a 2-pane layout back to one keeping `spot`'s pane, or splits the active
    /// pane horizontally when 3+ panes are open.
    pub(super) fn toggle_split(&mut self, spot: Spot, window: &mut Window, cx: &mut Context<Self>) {
        if self.dock.leaf_count() == 2 {
            let keep_leaf = self
                .tabs
                .get(spot.tab)
                .and_then(|t| self.dock.leaf_of_tab(t.id))
                .unwrap_or(self.dock.active_leaf);
            self.unsplit_dock(keep_leaf, window, cx);
            return;
        }
        let path = self
            .view_at(spot)
            .read(cx)
            .display_path()
            .map_or_else(super::home, Path::to_path_buf);
        self.split(spot.tab, path, window, cx);
    }

    /// The split button's command, for the pane in use (works on folders and pages alike).
    pub(super) fn toggle_split_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_split(self.spot_in_use(), window, cx);
    }

    /// The other pane goes to the folder of the one in use, which stays in use; with one pane,
    /// it opens beside it.
    pub(super) fn same_folder_beside(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.page_shown() {
            return;
        }
        let here = self.active_view().clone();
        let folder = here.read(cx).display_path().map(Path::to_path_buf);
        let Some(folder) = folder else {
            return;
        };
        let spot = self.spot_in_use();
        self.open_in_split(spot.tab, spot.pane, folder, window, cx);
        if let Some((tab, pane)) = self.locate(&here) {
            self.activate_pane(tab, pane, window, cx);
        }
    }

    /// Splits tab `tab_ix`, put together from two tabs (`merge_tabs`), into them again: the side
    /// that came from the dragged tab is that tab once more, right after this one, with its id,
    /// pin and name. Side `keep` is the one shown after.
    fn take_apart(
        &mut self,
        tab_ix: usize,
        keep: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = self.tabs.remove(tab_ix);
        let shown = tab.panes[keep.min(1)].view.entity_id();
        let (left, right, pair) = tab.part();
        if let Some(compare) = pair.compare {
            compare.end(cx);
        }
        // A new tab takes its share again.
        self.release_tab_widths();
        self.tabs.splice(tab_ix..tab_ix, [left, right]);
        self.sort_tabs();
        self.active = self
            .tabs
            .iter()
            .position(|t| t.panes.iter().any(|p| p.view.entity_id() == shown))
            .unwrap_or(0);
        self.sync_locks(cx);
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Before paint, gives each pane its layout info (split, active, the other side's folder).
    #[expect(
        clippy::too_many_lines,
        reason = "syncs per-pane dock info, shared preview, and ops flyout dismissal"
    )]
    pub(super) fn sync_panes(&mut self, cx: &mut Context<Self>) {
        let shown = self.shown();
        let beside = shown.is_two();
        let split = self.drawn().is_two();
        let in_use = shown.active();
        let views: Vec<Entity<Explorer>> = shown
            .spots()
            .map(|spot| self.view_at(spot).clone())
            .collect();
        // A side showing Home (#1031), or another page, has no folder in sight to preview or to
        // send items to.
        let covered = |i: usize| {
            views
                .get(i)
                .is_some_and(|view| self.page_icon(view.entity_id()).is_some())
        };
        let layout_rects = self.dock.layout_rects(super::dock::FocusRect {
            left: 0.,
            top: 0.,
            right: 1.,
            bottom: 1.,
        });
        let shares: Vec<f32> = views
            .iter()
            .enumerate()
            .map(|(i, _)| {
                if split {
                    layout_rects.get(i).map_or_else(
                        || 1. / views.len().max(1) as f32,
                        |(_, r)| (r.right - r.left).clamp(0.05, 1.0),
                    )
                } else {
                    1.0
                }
            })
            .collect();
        let syncable = self.pair_syncable();
        let pair = self.pair();
        let (synced, comparing) = (
            syncable && pair.is_some_and(|p| p.synced),
            pair.is_some_and(|p| p.compare.is_some()),
        );
        // Multi-pane layouts (2..N docked panes) share one unified preview pane at the right edge
        // of the dock area, following the active pane. A pane in column view previews in its own
        // last column instead (#806).
        let active = self.active_view().read(cx);
        let shared_preview = if split
            && views.len() >= 2
            && !covered(in_use)
            && active.display.preview_pane
            && !active.columns_active()
        {
            let wants: Vec<gpui::Pixels> = views
                .iter()
                .map(|v| v.read(cx).comfy_list_width())
                .collect();
            crate::explorer::dock_shared_preview(
                self.last_viewport_width,
                self.panes_width_hint(),
                &shares,
                &wants,
                super::dock::min_leaf_width(),
                crate::prefs::preview_width(),
                crate::prefs::preview_room(),
            )
        } else {
            None
        };
        let reserve = shared_preview.map_or(px(0.), crate::explorer::SharedPreview::reserve);
        let paths: Vec<Option<PathBuf>> = views
            .iter()
            .map(|view| view.read(cx).current_path().map(Path::to_path_buf))
            .collect();
        let last = views.len().saturating_sub(1);
        for (i, view) in views.iter().enumerate() {
            let peer_ix = if views.len() > 1 {
                (i + 1) % views.len()
            } else {
                0
            };
            let info = PaneInfo {
                split,
                beside,
                active: i == in_use,
                peer: if beside && views.len() > 1 && !covered(peer_ix) {
                    paths[peer_ix].clone()
                } else {
                    None
                },
                synced,
                syncable,
                comparing,
                pair_toggles: views.len() == 2 && beside && i == if split { last } else { in_use },
                share: shares[i],
                reserve,
                trailing: false,
                preview_host: shared_preview.filter(|_| i == in_use),
            };
            view.update(cx, |e, cx| e.set_pane_info(info, cx));
        }
        // Operations history is window-wide; dismiss any open flyout on inactive panes/tabs so
        // switching away and back never resurrects a stale flyout.
        let active_id = self.active_view().entity_id();
        for tab in &self.tabs {
            for pane in &tab.panes {
                if pane.view.entity_id() != active_id && pane.view.read(cx).ops_is_open() {
                    pane.view.update(cx, |e, _| e.dismiss_ops_immediately());
                }
            }
        }
        self.shared_preview = shared_preview;
        self.note_panes_drawn(cx);
    }

    /// The left pane's share of the width in a 2-pane horizontal dock split.
    pub(super) fn drawn_ratio(&self) -> f32 {
        let width = self.panes_width_hint();
        if width <= px(0.) {
            return 0.5;
        }
        let ratio = self.dock.root_horizontal_ratio().unwrap_or(0.5);
        let least = (super::sides::side_min() / width).clamp(0., 0.5);
        ratio.clamp(least, 1. - least)
    }

    /// How far from the content's left edge two horizontal panes meet.
    pub(super) fn divider_at(&self) -> gpui::Pixels {
        let reserve = self
            .shared_preview
            .map_or(px(0.), crate::explorer::SharedPreview::reserve);
        (self.panes_width_hint() - reserve).max(px(0.)) * self.drawn_ratio()
    }

    /// Tells the panes that came to the front since the last frame, and the ones now behind
    /// another tab, so what those keep up to date waits until they are back. One that went to
    /// another window hears from that one.
    fn note_panes_drawn(&mut self, cx: &mut Context<Self>) {
        let drawn = self.drawn();
        let same = drawn.spots().count() == self.panes_drawn.len()
            && drawn
                .spots()
                .zip(&self.panes_drawn)
                .all(|(spot, drawn)| self.view_at(spot).entity_id() == drawn.entity_id());
        if same {
            return;
        }
        let now: Vec<Entity<Explorer>> = drawn
            .spots()
            .map(|spot| self.view_at(spot).clone())
            .collect();
        let before = std::mem::replace(
            &mut self.panes_drawn,
            now.iter().map(Entity::downgrade).collect(),
        );
        for view in before.iter().filter_map(gpui::WeakEntity::upgrade) {
            if !now.contains(&view) && self.locate(&view).is_some() {
                view.update(cx, |e, cx| e.set_tab_behind(true, cx));
            }
        }
        for view in now {
            view.update(cx, |e, cx| e.set_tab_behind(false, cx));
        }
    }

    /// The title row over the tab's panes when conventional chrome is active (`!compact_chrome`),
    /// or omitted in default compact chrome (#380) so single and docked panes reclaim the full
    /// title-bar height. With tabs in the title bar the window draws the tab row itself
    /// (`title_bar.rs`). A side showing Home keeps Home's header while it is the active one
    /// (#1031).
    pub(super) fn render_panes(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let compact = Self::compact_chrome(cx);
        let title_row = if Self::tabs_in_title(cx) && self.dock.is_single_leaf() {
            None
        } else if compact {
            // When the sidebar is completely hidden in compact chrome, keep a slim lead bar
            // with the Arke icon, settings, workspaces, operation history, and drag handle.
            if theme::sidebar_gone() {
                let ops = self
                    .active_view()
                    .clone()
                    .update(cx, |e, cx| e.render_title_ops(true, true, window, cx));
                Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(theme::h_bar())
                        .pr(theme::s_8())
                        .child(self.window_lead(cx))
                        .child(super::drag_area("dock-lead-drag", cx).flex_1().h_full())
                        .children(ops)
                        .into_any_element(),
                )
            } else {
                None
            }
        } else {
            let view = self.active_view().clone();
            let title = self.title_layout.clone();
            let include_ops = theme::sidebar_gone();
            let row = view.update(cx, |e, cx| {
                e.render_title_row_for(&title, include_ops, window, cx)
            });
            // Without the sidebar's column (`theme::sidebar_gone`), the row starts with what its
            // top row had: the mark and Settings.
            if theme::sidebar_gone() {
                Some(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .child(self.window_lead(cx))
                        .child(div().flex_1().min_w_0().child(row))
                        .into_any_element(),
                )
            } else {
                Some(row)
            }
        };
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .children(title_row)
            .child(self.render_pane_area(window, cx))
            .into_any_element()
    }

    fn render_pane_area(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        self.render_dock_area(window, cx)
    }

    /// Content area width (right of the sidebar), from the last painted viewport width.
    pub(super) fn panes_width_hint(&self) -> gpui::Pixels {
        (self.last_viewport_width - theme::sidebar_width()).max(px(0.))
    }
}

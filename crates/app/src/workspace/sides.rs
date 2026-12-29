// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Pane visibility and multi-pane helpers built on the always-on recursive [`DockTree`](super::DockTree).
//!
//! Every window always owns a [`DockTree`](super::DockTree) (1 leaf = single pane, N leaves =
//! multi-pane). [`Workspace::shown`] reports the active tab of every visible leaf in reading order
//! so shared features (synchronized browsing, folder comparison, copy to other pane, keyboard
//! switching) work uniformly across all pane counts.

use std::ops::Range;
use std::path::PathBuf;

use gpui::{Context, Entity, EntityId, Pixels, Window};

use super::saved::CompareState;
use super::{Tab, Workspace};
use crate::explorer::Explorer;
use crate::settings::SessionSplit;
use crate::theme;

/// Legacy minimum side width used for ratio clamping helpers.
pub(super) fn side_min() -> Pixels {
    theme::scaled_px(280.)
}

/// What two folders beside each other share.
pub(super) struct Pair {
    /// Width fraction of the left one (used for legacy session deserialization).
    pub(super) ratio: f32,
    /// Synchronized browsing.
    pub(super) synced: bool,
    /// Folder comparison is on (the marks live on each pane).
    pub(super) compare: Option<CompareState>,
}

impl Default for Pair {
    fn default() -> Self {
        Self {
            ratio: 0.5,
            synced: false,
            compare: None,
        }
    }
}

/// A pane of the window: its tab, and which of the tab's panes it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Spot {
    pub(super) tab: usize,
    pub(super) pane: usize,
}

/// The panes the window shows, in reading order (left-to-right, top-to-bottom).
#[derive(Clone, Debug)]
pub(super) struct Shown {
    spots: Vec<Spot>,
    /// Which of them is in use.
    active: usize,
}

impl Shown {
    fn one(spot: Spot) -> Self {
        Self {
            spots: vec![spot],
            active: 0,
        }
    }

    pub(super) fn many(spots: Vec<Spot>, active: usize) -> Self {
        let active = if spots.is_empty() {
            0
        } else {
            active.min(spots.len() - 1)
        };
        Self { spots, active }
    }

    /// Two or more panes shown side by side or in a docked grid.
    pub(super) const fn is_two(&self) -> bool {
        self.spots.len() > 1
    }

    pub(super) const fn len(&self) -> usize {
        self.spots.len()
    }

    pub(super) fn spots(&self) -> impl Iterator<Item = Spot> + use<> {
        self.spots.clone().into_iter()
    }

    /// The pane at reading-order position `side`.
    pub(super) fn get(&self, side: usize) -> Option<Spot> {
        self.spots.get(side).copied()
    }

    pub(super) fn position(&self, spot: Spot) -> Option<usize> {
        self.spots.iter().position(|&s| s == spot)
    }

    /// Which of them is in use.
    pub(super) const fn active(&self) -> usize {
        self.active
    }

    /// The one in use alone.
    fn alone(&self) -> Self {
        self.spots
            .get(self.active)
            .or_else(|| self.spots.first())
            .copied()
            .map_or_else(
                || Self {
                    spots: Vec::new(),
                    active: 0,
                },
                Self::one,
            )
    }
}

/// Where a new tab goes: before `at` of all the tabs.
#[derive(Clone, Copy, Debug)]
pub(super) struct Slot {
    pub(super) at: usize,
    pub(super) right: bool,
}

/// What is shown.
impl Workspace {
    /// The panes shown: the active tab of every leaf in the always-on dock tree in reading order.
    pub(super) fn shown(&self) -> Shown {
        let mut spots = Vec::new();
        let mut active = 0;
        for (leaf_id, tab_id) in self.dock.active_tabs() {
            if let Some(tab_ix) = self.tabs.iter().position(|t| t.id == tab_id) {
                if leaf_id == self.dock.active_leaf {
                    active = spots.len();
                }
                spots.push(Spot {
                    tab: tab_ix,
                    pane: 0,
                });
            }
        }
        if !spots.is_empty() {
            return Shown::many(spots, active);
        }
        let tab_ix = self.active.min(self.tabs.len().saturating_sub(1));
        Shown::one(Spot {
            tab: tab_ix,
            pane: 0,
        })
    }

    /// The panes drawn: all shown panes, or only the active one when it shows a full-window page
    /// (Settings, Recycle Bin, What's New, Welcome). Home renders inside its docked pane (#1031).
    pub(super) fn drawn(&self) -> Shown {
        let shown = self.shown();
        let whole_width = |spot| self.takes_whole_width(self.view_at(spot).entity_id());
        if !shown.is_two() || whole_width(self.spot_in_use()) {
            shown.alone()
        } else {
            shown
        }
    }

    /// Whether `view` shows a page nothing is drawn beside (all but Home).
    fn takes_whole_width(&self, view: EntityId) -> bool {
        self.page_icon(view).is_some() && self.home_of(view).is_none()
    }

    /// Whether docking tab `ix` beside the active tab would show both: neither it nor the active
    /// tab is on a page that takes the whole width (#2659).
    pub(super) fn can_be_beside(&self, ix: usize) -> bool {
        [ix, self.active]
            .into_iter()
            .filter_map(|ix| self.tabs.get(ix))
            .all(|tab| !self.takes_whole_width(tab.view().entity_id()))
    }

    /// Legacy horizontal-split helper (always `None` under always-dock).
    pub(super) const fn beside_tab(&self) -> Option<usize> {
        None
    }

    pub(super) fn view_at(&self, spot: Spot) -> &Entity<Explorer> {
        &self.tabs[spot.tab].panes[spot.pane].view
    }

    /// The pane shown beside `spot`: the next visible docked leaf in reading order.
    pub(super) fn beside(&self, spot: Spot) -> Option<Spot> {
        let shown = self.shown();
        let at = shown.position(spot)?;
        if shown.len() > 1 {
            shown.get((at + 1) % shown.len())
        } else {
            None
        }
    }

    /// What two docked panes share (synchronized browsing and folder comparison); `None` unless
    /// exactly 2 panes are open.
    pub(super) fn pair(&self) -> Option<&Pair> {
        (self.dock.leaf_count() == 2).then_some(&self.dock_pair)
    }

    pub(super) fn pair_mut(&mut self) -> Option<&mut Pair> {
        (self.dock.leaf_count() == 2).then_some(&mut self.dock_pair)
    }

    /// What `spot` and the pane beside it share.
    pub(super) fn pair_of(&mut self, spot: Spot) -> Option<&mut Pair> {
        self.beside(spot)?;
        (self.dock.leaf_count() == 2).then_some(&mut self.dock_pair)
    }

    pub(super) fn spot_in_use(&self) -> Spot {
        Spot {
            tab: self.active,
            pane: self.tabs[self.active].active_pane,
        }
    }

    /// Whether browsing in the two panes shown can be synchronized: a pinned tab keeps its
    /// folder, so there would be nothing to repeat.
    pub(super) fn pair_syncable(&self) -> bool {
        let shown = self.shown();
        shown.len() == 2 && shown.spots().all(|s| !self.tabs[s.tab].pinned)
    }

    /// Makes the pane `spot` the one in use.
    pub(super) fn activate_spot(
        &mut self,
        spot: Spot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_pane(spot.tab, spot.pane, window, cx);
    }

    /// No-op under always-dock (each leaf tracks its active tab directly in `self.dock`).
    pub(super) const fn note_shown(&mut self) {}
}

/// Tab ordering and insertion helpers.
impl Workspace {
    /// Range of all tabs in the window.
    pub(super) fn side_range(&self, _right: bool) -> Range<usize> {
        0..self.tabs.len()
    }

    /// Always `false` under always-dock.
    pub(super) const fn right_in_use(&self) -> bool {
        false
    }

    /// Always `false` under always-dock.
    pub(super) const fn is_right(&self, _ix: usize) -> bool {
        false
    }

    /// After the last tab in the window.
    pub(super) fn end_of_tabs(&self) -> usize {
        self.tabs.len()
    }

    /// Always `false` under always-dock (per-pane strips live in `render_dock_area`).
    pub(super) const fn two_strips(&self) -> bool {
        false
    }

    /// The tabs Ctrl+Tab and Ctrl+1 to 9 go through when not scoped by `active_dock_leaf_tab_indices`.
    pub(super) fn lane(&self) -> Range<usize> {
        0..self.tabs.len()
    }

    /// Activates the first or second docked leaf when two panes are open.
    pub(super) fn activate_side(
        &mut self,
        right: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaves = self.dock.leaves();
        let target = if right {
            leaves.get(1).copied()
        } else {
            leaves.first().copied()
        };
        if let Some(leaf) = target {
            self.activate_dock_leaf(leaf, window, cx);
        }
    }

    /// Slot before `at`.
    pub(super) const fn slot_at(&self, at: usize) -> Slot {
        Slot { at, right: false }
    }

    /// Puts `tab` at `slot`, keeping pinned tabs as a prefix within the active docked leaf, and
    /// keeps `self.tabs` aligned with `self.dock` reading order.
    pub(super) fn put_tab(&mut self, mut tab: Tab, slot: Slot) -> usize {
        let tab_id = tab.id;
        let tab_pinned = tab.pinned;
        let leaf = self.dock.active_leaf;
        let leaf_pos = if let Some(ids) = self.dock.leaf_tabs(leaf) {
            let pins_in_leaf = ids
                .iter()
                .filter(|&&id| self.tabs.iter().find(|t| t.id == id).is_some_and(|t| t.pinned))
                .count();
            let raw = if slot.at >= self.tabs.len() {
                ids.len()
            } else {
                self.tabs[slot.at..]
                    .iter()
                    .find_map(|t| ids.iter().position(|&id| id == t.id))
                    .unwrap_or(ids.len())
            };
            if tab_pinned {
                raw.min(pins_in_leaf)
            } else {
                raw.clamp(pins_in_leaf, ids.len())
            }
        } else {
            0
        };
        tab.right = false;
        self.release_tab_widths();
        self.tabs.push(tab);
        if self.dock.leaf_of_tab(tab_id).is_none() {
            self.dock
                .insert_tab_in_leaf(leaf, tab_id, Some(leaf_pos), false);
        }
        self.sync_tabs_from_dock();
        self.tabs
            .iter()
            .position(|t| t.id == tab_id)
            .unwrap_or(0)
    }

    /// Takes tab `ix` out of the window, removing it from `self.dock` and collapsing any now-empty
    /// split cleanly back to its sibling leaf.
    pub(super) fn take_tab(&mut self, ix: usize, _cx: &mut Context<Self>) -> Tab {
        let tab = self.tabs.remove(ix);
        if self.fresh_split_tab == Some(tab.id) {
            self.fresh_split_tab = None;
        }
        self.dock.remove_tab(tab.id);
        self.sync_tabs_from_dock();
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len().saturating_sub(1);
        }
        tab
    }

    /// Keeps pinned tabs as a prefix while preserving the active tab.
    pub(super) fn sort_tabs(&mut self) {
        let active_id = self.tabs.get(self.active).map(|t| t.id);
        self.tabs.sort_by_key(|t| !t.pinned);
        self.active = self
            .tabs
            .iter()
            .position(|t| Some(t.id) == active_id)
            .unwrap_or(0);
    }

    /// Whether two panes show the same folder, or both show Home.
    pub(super) fn same_folder_at(&self, a: Spot, b: Spot, cx: &gpui::App) -> bool {
        let home = |spot| self.home_of(self.view_at(spot).entity_id()).is_some();
        if home(a) || home(b) {
            return home(a) && home(b);
        }
        let path = |spot| self.view_at(spot).read(cx).display_path();
        match (path(a), path(b)) {
            (Some(a), Some(b)) => crate::explorer::same_folder(a, b),
            _ => false,
        }
    }

    /// Always `None` under always-dock (multi-pane layouts save under `Session::dock`).
    pub(super) const fn saved_sides(&self, _kept: &[u64]) -> Option<SessionSplit> {
        None
    }

    /// Whether the window shows two or more panes: a new window starts split if the last one was.
    pub(crate) fn shows_two(&self) -> bool {
        self.shown().is_two()
    }

    /// A new window starts split into two docked panes when the one used last was (#1090): both
    /// on what it opened on, the left one in use. Unsplit before the right one is used, that one
    /// closes.
    pub(crate) fn start_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.startup != super::Startup::Done {
            self.split_at_start = true;
            return;
        }
        let home = self.home_open();
        if self.shows_two() || (self.page_shown() && !home) {
            return;
        }
        let left = self.active_view().clone();
        self.toggle_split(self.spot_in_use(), window, cx);
        self.split_cue = (None, crate::motion::Cue::default());
        if home {
            self.open_home_as(false, true, window, cx);
        }
        let right = self.tabs[self.active].id;
        self.fresh_split_tab = Some(right);
        if let Some((tab, pane)) = self.locate(&left) {
            self.activate_pane(tab, pane, window, cx);
        }
    }

    /// Tab menu "Move to the other side" / "Show beside the current tab": moves `ix` into the
    /// next docked leaf in reading order, or splits it to the right when only 1 leaf is open.
    pub(crate) fn tab_to_other_side(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tabs.get(ix).map(|t| t.id) else {
            return;
        };
        let src_leaf = self
            .dock
            .leaf_of_tab(tab_id)
            .unwrap_or(self.dock.active_leaf);
        let dst_leaf = self.dock.next_leaf(src_leaf, true);
        if dst_leaf == src_leaf {
            self.dock_tab_onto_leaf(tab_id, src_leaf, super::DockZone::Right, window, cx);
        } else {
            self.move_tab_to_dock_leaf(tab_id, dst_leaf, None, window, cx);
        }
    }

    /// Tab menu "Open on the other side too": opens the folder of tab `ix` in a new tab in the
    /// next docked leaf, or splits it horizontally when only 1 leaf is open.
    pub(super) fn copy_tab_to_other_side(
        &mut self,
        ix: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self
            .tabs
            .get(ix)
            .and_then(|t| t.view().read(cx).display_path().map(PathBuf::from));
        let Some(folder) = folder else {
            return;
        };
        let src_leaf = self
            .tabs
            .get(ix)
            .and_then(|t| self.dock.leaf_of_tab(t.id))
            .unwrap_or(self.dock.active_leaf);
        let dst_leaf = self.dock.next_leaf(src_leaf, true);
        if dst_leaf == src_leaf {
            self.split_pane_in_direction(super::DockAxis::Horizontal, Some(folder), window, cx);
        } else {
            self.open_folder_in_dock_leaf(dst_leaf, folder, window, cx);
        }
    }

    /// Exchanges the two sides of a split dock tree, keeping the active pane active.
    pub(super) fn swap_sides(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dock.swap_root_children() {
            return;
        }
        if let Some(pair) = self.pair_mut()
            && pair.compare.is_some()
        {
            pair.compare = Some(CompareState::default());
        }
        self.focus_active(window, cx);
        cx.notify();
    }

    /// The new pane `view` slides in from the right.
    pub(super) fn slide_in(&mut self, view: EntityId) {
        self.split_cue.0 = Some(view);
        self.split_cue.1.fire();
    }

    /// Before each frame: keeps `self.dock` consistent with `self.tabs`.
    pub(super) fn settle_tabs(&mut self, cx: &mut Context<Self>) {
        self.settle_dock(cx);
    }
}

impl Tab {
    /// Both halves of a legacy split tab as tabs of their own, left and right, with what they
    /// shared (kept for backwards-compatible restore of legacy 2-pane saved sessions).
    pub(super) fn part(mut self) -> (Self, Self, Pair) {
        let merged = self.merged.take();
        let pair = std::mem::take(&mut self.pair);
        let out = merged
            .as_ref()
            .and_then(|m| {
                self.panes
                    .iter()
                    .position(|p| p.view.entity_id() == m.side())
            })
            .unwrap_or(self.panes.len() - 1);
        let mut pane = self.panes.remove(out);
        self.active_pane = 0;
        let stays_pinned = self.pinned && self.panes.iter().all(|p| !p.free);
        let pinned = self.pinned && !pane.free;
        pane.free = false;
        let mut other = Self::new(pane);
        if let Some(merged) = merged {
            if merged.give_back(&mut other) {
                self.pinned = false;
                self.name = None;
            }
        } else {
            other.pinned = pinned;
            self.pinned = stays_pinned;
            if !stays_pinned {
                other.name = self.name.take().filter(|_| pinned);
            }
        }
        self.hold_all();
        if out == 0 {
            (other, self, pair)
        } else {
            (self, other, pair)
        }
    }
}

// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Always-on recursive binary docking layout for 1..N pane workspaces.
//!
//! Every `Workspace` owns a non-optional [`DockTree`] partitioning the content area into a binary
//! tree of [`DockNode::Split`] containers (horizontal side-by-side or vertical top/bottom) and
//! [`DockNode::Leaf`] panes (1 leaf = single pane, N leaves = multi-pane). Each leaf owns an
//! ordered list of tab IDs (`Tab::id`) and an active tab ID.
//!
//! - [`DockBoundsCache`] records the painted bounds of the outer pane area, every split container,
//!   and every leaf container each frame so nested splitters clamp against live geometry and
//!   drag-to-dock overlays can hit-test leaves and render landing previews directly.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use gpui::{
    AnimationExt as _, AnyElement, Bounds, ClickEvent, Context, CursorStyle, MouseButton,
    MouseDownEvent, MouseMoveEvent, Pixels, Point, SharedString, Window, canvas, div, prelude::*,
    px,
};
use rust_i18n::t;
use serde::{Deserialize, Serialize};

use super::sides::Spot;
use super::{DraggedTab, Tab, TooltipBelowExt as _, Workspace, sidebar};
use crate::a11y::A11yExt as _;
use crate::assets::Icon;
use crate::components::{IconButton, IconButtonSize};
use crate::explorer::TakesDrops as _;
use crate::settings::{SessionDock, SessionDockNode};
use crate::splitter::{DragEnd, Splitter};
use crate::theme;

/// Hard lower bound for a split ratio so no child ever collapses to zero.
pub(crate) const DOCK_RATIO_MIN: f32 = 0.1;
/// Hard upper bound for a split ratio so no child ever collapses to zero.
pub(crate) const DOCK_RATIO_MAX: f32 = 0.9;

/// Minimum sensible width of a docked leaf pane before ratio clamping takes over.
pub(crate) fn min_leaf_width() -> Pixels {
    theme::scaled_px(180.)
}

/// Minimum sensible height of a docked leaf pane before ratio clamping takes over.
pub(crate) fn min_leaf_height() -> Pixels {
    theme::scaled_px(140.)
}

/// Clamps `ratio` to valid bounds for a split along `axis` spanning `extent`.
///
/// Always stays finite and within `[DOCK_RATIO_MIN, DOCK_RATIO_MAX]`. When `extent` is narrower
/// than twice the minimum leaf dimension (for example in a very small window), collapses safely to
/// `0.5` without dividing by zero or panicking.
pub(crate) fn clamp_split_ratio(axis: DockAxis, extent: Pixels, ratio: f32) -> f32 {
    if !ratio.is_finite() {
        return 0.5;
    }
    let ratio = ratio.clamp(DOCK_RATIO_MIN, DOCK_RATIO_MAX);
    if extent <= px(0.) {
        return ratio;
    }
    let min_child = match axis {
        DockAxis::Horizontal => min_leaf_width(),
        DockAxis::Vertical => min_leaf_height(),
    };
    let least = (min_child / extent).clamp(DOCK_RATIO_MIN, 0.5);
    ratio.clamp(least, 1. - least)
}

/// Direction for GlazeWM-style geometric pane focus navigation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FocusDirection {
    Left,
    Right,
    Up,
    Down,
}

/// Axis-aligned rectangle in logical pixels used for geometric pane focus targeting.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FocusRect {
    pub(crate) left: f32,
    pub(crate) top: f32,
    pub(crate) right: f32,
    pub(crate) bottom: f32,
}

impl FocusRect {
    #[cfg(test)]
    pub(crate) const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            left: f32::from(bounds.left()),
            top: f32::from(bounds.top()),
            right: f32::from(bounds.right()),
            bottom: f32::from(bounds.bottom()),
        }
    }

    fn width(self) -> f32 {
        (self.right - self.left).max(0.)
    }

    fn height(self) -> f32 {
        (self.bottom - self.top).max(0.)
    }

    fn center_x(self) -> f32 {
        f32::midpoint(self.left, self.right)
    }

    fn center_y(self) -> f32 {
        f32::midpoint(self.top, self.bottom)
    }
}

/// Shortest 1D distance from `value` to the closed interval `[min, max]`.
fn axis_distance(value: f32, min: f32, max: f32) -> f32 {
    if value < min {
        min - value
    } else if value > max {
        value - max
    } else {
        0.
    }
}

/// Selects the index in `candidates` that `spotco/glazewm`'s geometric focus algorithm targets
/// from `origin` in `direction`.
///
/// - Anchor is the midpoint of `origin`'s edge in `direction`.
/// - Candidates must lie wholly in `direction` (within a `1.0` px rounding/splitter tolerance).
/// - Picks the eligible candidate minimizing
///   `(squared_dist_from_anchor_to_rect, primary_distance, secondary_distance, input_order_index)`.
pub(crate) fn geometric_focus_target_index(
    origin: FocusRect,
    candidates: &[FocusRect],
    direction: FocusDirection,
) -> Option<usize> {
    const EDGE_EPS: f32 = 1.0;

    let (anchor_x, anchor_y) = match direction {
        FocusDirection::Up => (origin.center_x(), origin.top),
        FocusDirection::Down => (origin.center_x(), origin.bottom),
        FocusDirection::Left => (origin.left, origin.center_y()),
        FocusDirection::Right => (origin.right, origin.center_y()),
    };

    let mut best: Option<(usize, f32, f32, f32)> = None;
    for (idx, &cand) in candidates.iter().enumerate() {
        let (eligible, primary, secondary) = match direction {
            FocusDirection::Up => (
                cand.bottom <= origin.top + EDGE_EPS,
                (origin.top - cand.bottom).max(0.),
                (cand.center_x() - origin.center_x()).abs(),
            ),
            FocusDirection::Down => (
                cand.top >= origin.bottom - EDGE_EPS,
                (cand.top - origin.bottom).max(0.),
                (cand.center_x() - origin.center_x()).abs(),
            ),
            FocusDirection::Left => (
                cand.right <= origin.left + EDGE_EPS,
                (origin.left - cand.right).max(0.),
                (cand.center_y() - origin.center_y()).abs(),
            ),
            FocusDirection::Right => (
                cand.left >= origin.right - EDGE_EPS,
                (cand.left - origin.right).max(0.),
                (cand.center_y() - origin.center_y()).abs(),
            ),
        };
        if !eligible {
            continue;
        }
        let dx = axis_distance(anchor_x, cand.left, cand.right);
        let dy = axis_distance(anchor_y, cand.top, cand.bottom);
        let sq_dist = dx * dx + dy * dy;

        let better = match best {
            None => true,
            Some((best_idx, best_sq, best_pri, best_sec)) => sq_dist
                .total_cmp(&best_sq)
                .then_with(|| primary.total_cmp(&best_pri))
                .then_with(|| secondary.total_cmp(&best_sec))
                .then_with(|| idx.cmp(&best_idx))
                .is_lt(),
        };
        if better {
            best = Some((idx, sq_dist, primary, secondary));
        }
    }
    best.map(|(idx, ..)| idx)
}

/// Split orientation of a [`DockNode::Split`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DockAxis {
    /// Children arranged left (`first`) and right (`second`).
    Horizontal,
    /// Children arranged top (`first`) and bottom (`second`).
    Vertical,
}

/// Target zone for docking a tab onto a leaf or the outer pane area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DockZone {
    /// Merge into the target leaf's tab strip.
    Center,
    /// Split horizontally with the incoming tab on the left.
    Left,
    /// Split horizontally with the incoming tab on the right.
    Right,
    /// Split vertically with the incoming tab on top.
    Top,
    /// Split vertically with the incoming tab on the bottom.
    Bottom,
}

impl DockZone {
    /// Axis and whether the incoming leaf becomes `first` (`true`) or `second` (`false`).
    /// Returns `None` for [`Self::Center`].
    pub(crate) const fn split_spec(self) -> Option<(DockAxis, bool)> {
        match self {
            Self::Center => None,
            Self::Left => Some((DockAxis::Horizontal, true)),
            Self::Right => Some((DockAxis::Horizontal, false)),
            Self::Top => Some((DockAxis::Vertical, true)),
            Self::Bottom => Some((DockAxis::Vertical, false)),
        }
    }
}

/// Stable identifier of a [`DockNode::Leaf`] within a [`DockTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DockLeafId(pub(crate) u64);

/// Stable identifier of a [`DockNode::Split`] within a [`DockTree`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DockSplitId(pub(crate) u64);

/// A node in the recursive binary dock tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DockNode {
    Leaf {
        id: DockLeafId,
        /// Ordered tab IDs (`Tab::id`) belonging to this docked pane.
        tabs: Vec<u64>,
        /// Active tab ID shown in this pane (always present in `tabs` when non-empty).
        active: u64,
    },
    Split {
        id: DockSplitId,
        axis: DockAxis,
        /// Share of `first` child in `(0.0, 1.0)`.
        ratio: f32,
        first: Box<Self>,
        second: Box<Self>,
    },
}

impl DockNode {
    fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    fn collect_leaves(&self, out: &mut Vec<DockLeafId>) {
        match self {
            Self::Leaf { id, .. } => out.push(*id),
            Self::Split { first, second, .. } => {
                first.collect_leaves(out);
                second.collect_leaves(out);
            }
        }
    }

    fn compute_rects(&self, rect: FocusRect, out: &mut Vec<(DockLeafId, FocusRect)>) {
        match self {
            Self::Leaf { id, .. } => out.push((*id, rect)),
            Self::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let r = if ratio.is_finite() {
                    ratio.clamp(DOCK_RATIO_MIN, DOCK_RATIO_MAX)
                } else {
                    0.5
                };
                let (first_rect, second_rect) = match axis {
                    DockAxis::Horizontal => {
                        let split_x = rect.left + rect.width() * r;
                        (
                            FocusRect {
                                right: split_x,
                                ..rect
                            },
                            FocusRect {
                                left: split_x,
                                ..rect
                            },
                        )
                    }
                    DockAxis::Vertical => {
                        let split_y = rect.top + rect.height() * r;
                        (
                            FocusRect {
                                bottom: split_y,
                                ..rect
                            },
                            FocusRect {
                                top: split_y,
                                ..rect
                            },
                        )
                    }
                };
                first.compute_rects(first_rect, out);
                second.compute_rects(second_rect, out);
            }
        }
    }

    fn collect_active_tabs(&self, out: &mut Vec<(DockLeafId, u64)>) {
        match self {
            Self::Leaf { id, tabs, active } => {
                if !tabs.is_empty() {
                    out.push((*id, *active));
                }
            }
            Self::Split { first, second, .. } => {
                first.collect_active_tabs(out);
                second.collect_active_tabs(out);
            }
        }
    }

    fn collect_all_tabs(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { tabs, .. } => out.extend_from_slice(tabs),
            Self::Split { first, second, .. } => {
                first.collect_all_tabs(out);
                second.collect_all_tabs(out);
            }
        }
    }

    fn partition_pinned(&mut self, is_pinned: &impl Fn(u64) -> bool) {
        match self {
            Self::Leaf { tabs, .. } => {
                tabs.sort_by_key(|&id| !is_pinned(id));
            }
            Self::Split { first, second, .. } => {
                first.partition_pinned(is_pinned);
                second.partition_pinned(is_pinned);
            }
        }
    }

    fn first_leaf_id(&self) -> DockLeafId {
        match self {
            Self::Leaf { id, .. } => *id,
            Self::Split { first, .. } => first.first_leaf_id(),
        }
    }

    fn tab_count(&self) -> usize {
        match self {
            Self::Leaf { tabs, .. } => tabs.len(),
            Self::Split { first, second, .. } => first.tab_count() + second.tab_count(),
        }
    }

    fn leaf(&self, target: DockLeafId) -> Option<&Self> {
        match self {
            Self::Leaf { id, .. } if *id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first.leaf(target).or_else(|| second.leaf(target)),
        }
    }

    fn leaf_mut(&mut self, target: DockLeafId) -> Option<&mut Self> {
        match self {
            Self::Leaf { id, .. } if *id == target => Some(self),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => {
                first.leaf_mut(target).or_else(|| second.leaf_mut(target))
            }
        }
    }

    fn leaf_of_tab(&self, tab_id: u64) -> Option<DockLeafId> {
        match self {
            Self::Leaf { id, tabs, .. } => tabs.contains(&tab_id).then_some(*id),
            Self::Split { first, second, .. } => first
                .leaf_of_tab(tab_id)
                .or_else(|| second.leaf_of_tab(tab_id)),
        }
    }

    fn split_info(&self, target: DockSplitId) -> Option<(DockAxis, f32)> {
        match self {
            Self::Leaf { .. } => None,
            Self::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                if *id == target {
                    Some((*axis, *ratio))
                } else {
                    first
                        .split_info(target)
                        .or_else(|| second.split_info(target))
                }
            }
        }
    }

    fn set_ratio(&mut self, target: DockSplitId, new_ratio: f32) -> bool {
        match self {
            Self::Leaf { .. } => false,
            Self::Split {
                id,
                ratio,
                first,
                second,
                ..
            } => {
                if *id == target {
                    *ratio = new_ratio;
                    true
                } else {
                    first.set_ratio(target, new_ratio) || second.set_ratio(target, new_ratio)
                }
            }
        }
    }

    /// Replaces the leaf `target` with a new `Split` containing `target` and `new_leaf`.
    fn wrap_leaf(
        &mut self,
        target: DockLeafId,
        split_id: DockSplitId,
        axis: DockAxis,
        new_first: bool,
        new_leaf: Self,
    ) -> Option<Self> {
        match self {
            Self::Leaf { id, .. } if *id == target => {
                // Temporarily swap in `new_leaf` to take ownership of the target leaf.
                let existing = std::mem::replace(self, new_leaf);
                let incoming = std::mem::replace(
                    self,
                    Self::Leaf {
                        id: target,
                        tabs: Vec::new(),
                        active: 0,
                    },
                );
                let (first, second) = if new_first {
                    (Box::new(incoming), Box::new(existing))
                } else {
                    (Box::new(existing), Box::new(incoming))
                };
                *self = Self::Split {
                    id: split_id,
                    axis,
                    ratio: 0.5,
                    first,
                    second,
                };
                None
            }
            Self::Leaf { .. } => Some(new_leaf),
            Self::Split { first, second, .. } => {
                match first.wrap_leaf(target, split_id, axis, new_first, new_leaf) {
                    None => None,
                    Some(returned) => second.wrap_leaf(target, split_id, axis, new_first, returned),
                }
            }
        }
    }

    /// Removes `tab_id` from its leaf. Returns `(removed, collapsed_leaf, replacement_active_leaf)`:
    /// if the leaf became empty and was a child of a `Split`, the parent `Split` collapses to its
    /// sibling subtree and `replacement_active_leaf` names the sibling's first leaf.
    fn remove_tab(&mut self, tab_id: u64) -> RemoveOutcome {
        match self {
            Self::Leaf { id, tabs, active } => {
                let Some(pos) = tabs.iter().position(|&t| t == tab_id) else {
                    return RemoveOutcome::NotFound;
                };
                tabs.remove(pos);
                if tabs.is_empty() {
                    *active = 0;
                    return RemoveOutcome::BecameEmpty(*id);
                }
                if *active == tab_id {
                    *active = tabs[pos.min(tabs.len() - 1)];
                }
                RemoveOutcome::Removed {
                    collapsed: None,
                    fallback_leaf: None,
                }
            }
            Self::Split { first, second, .. } => match first.remove_tab(tab_id) {
                RemoveOutcome::Removed {
                    collapsed,
                    fallback_leaf,
                } => RemoveOutcome::Removed {
                    collapsed,
                    fallback_leaf,
                },
                RemoveOutcome::BecameEmpty(empty_leaf) => {
                    let placeholder = Self::Leaf {
                        id: empty_leaf,
                        tabs: Vec::new(),
                        active: 0,
                    };
                    let sibling = std::mem::replace(second.as_mut(), placeholder);
                    let fallback = sibling.first_leaf_id();
                    *self = sibling;
                    RemoveOutcome::Removed {
                        collapsed: Some(empty_leaf),
                        fallback_leaf: Some(fallback),
                    }
                }
                RemoveOutcome::NotFound => match second.remove_tab(tab_id) {
                    RemoveOutcome::Removed {
                        collapsed,
                        fallback_leaf,
                    } => RemoveOutcome::Removed {
                        collapsed,
                        fallback_leaf,
                    },
                    RemoveOutcome::BecameEmpty(empty_leaf) => {
                        let placeholder = Self::Leaf {
                            id: empty_leaf,
                            tabs: Vec::new(),
                            active: 0,
                        };
                        let sibling = std::mem::replace(first.as_mut(), placeholder);
                        let fallback = sibling.first_leaf_id();
                        *self = sibling;
                        RemoveOutcome::Removed {
                            collapsed: Some(empty_leaf),
                            fallback_leaf: Some(fallback),
                        }
                    }
                    RemoveOutcome::NotFound => RemoveOutcome::NotFound,
                },
            },
        }
    }

    /// Retains only valid, deduplicated tab IDs and collapses any empty subtrees.
    /// Returns `true` if this entire subtree became empty.
    fn retain_valid(&mut self, valid: &HashSet<u64>, seen: &mut HashSet<u64>) -> bool {
        match self {
            Self::Leaf { tabs, active, .. } => {
                tabs.retain(|t| valid.contains(t) && seen.insert(*t));
                if tabs.is_empty() {
                    *active = 0;
                    return true;
                }
                if !tabs.contains(active) {
                    *active = tabs[0];
                }
                false
            }
            Self::Split { first, second, .. } => {
                let first_empty = first.retain_valid(valid, seen);
                let second_empty = second.retain_valid(valid, seen);
                match (first_empty, second_empty) {
                    (true, true) => true,
                    (true, false) => {
                        let placeholder = Self::Leaf {
                            id: DockLeafId(0),
                            tabs: Vec::new(),
                            active: 0,
                        };
                        let kept = std::mem::replace(second.as_mut(), placeholder);
                        *self = kept;
                        false
                    }
                    (false, true) => {
                        let placeholder = Self::Leaf {
                            id: DockLeafId(0),
                            tabs: Vec::new(),
                            active: 0,
                        };
                        let kept = std::mem::replace(first.as_mut(), placeholder);
                        *self = kept;
                        false
                    }
                    (false, false) => false,
                }
            }
        }
    }

    fn to_session(
        &self,
        kept: &[u64],
        leaves_out: &mut Vec<DockLeafId>,
    ) -> Option<SessionDockNode> {
        match self {
            Self::Leaf { id, tabs, active } => {
                let mapped: Vec<usize> = tabs
                    .iter()
                    .filter_map(|&tab_id| kept.iter().position(|&k| k == tab_id))
                    .collect();
                if mapped.is_empty() {
                    return None;
                }
                let active_pos = tabs
                    .iter()
                    .filter(|&&tab_id| kept.contains(&tab_id))
                    .position(|&tab_id| tab_id == *active)
                    .unwrap_or(0);
                leaves_out.push(*id);
                Some(SessionDockNode::Leaf {
                    tabs: mapped,
                    active: active_pos,
                })
            }
            Self::Split {
                axis,
                ratio,
                first,
                second,
                ..
            } => {
                let first_node = first.to_session(kept, leaves_out);
                let second_node = second.to_session(kept, leaves_out);
                match (first_node, second_node) {
                    (Some(first), Some(second)) => Some(SessionDockNode::Split {
                        axis: *axis,
                        ratio: *ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

enum RemoveOutcome {
    NotFound,
    BecameEmpty(DockLeafId),
    Removed {
        collapsed: Option<DockLeafId>,
        fallback_leaf: Option<DockLeafId>,
    },
}

/// Recursive binary dock layout tree owned by a `Workspace`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DockTree {
    pub(crate) root: DockNode,
    pub(crate) active_leaf: DockLeafId,
    next_leaf_id: u64,
    next_split_id: u64,
}

impl DockTree {
    /// Creates a single-leaf dock tree holding `tabs` with `active` shown.
    pub(crate) fn new_single(tabs: Vec<u64>, active: u64) -> Self {
        let active = if tabs.contains(&active) {
            active
        } else {
            tabs.first().copied().unwrap_or(0)
        };
        let id = DockLeafId(1);
        Self {
            root: DockNode::Leaf { id, tabs, active },
            active_leaf: id,
            next_leaf_id: 2,
            next_split_id: 1,
        }
    }

    /// Creates a two-leaf dock tree split along `axis` with `ratio`.
    pub(crate) fn new_split(
        axis: DockAxis,
        ratio: f32,
        first_tabs: Vec<u64>,
        first_active: u64,
        second_tabs: Vec<u64>,
        second_active: u64,
        active_second: bool,
    ) -> Self {
        let first_active = if first_tabs.contains(&first_active) {
            first_active
        } else {
            first_tabs.first().copied().unwrap_or(0)
        };
        let second_active = if second_tabs.contains(&second_active) {
            second_active
        } else {
            second_tabs.first().copied().unwrap_or(0)
        };
        let first_id = DockLeafId(1);
        let second_id = DockLeafId(2);
        let ratio = if ratio.is_finite() {
            ratio.clamp(DOCK_RATIO_MIN, DOCK_RATIO_MAX)
        } else {
            0.5
        };
        Self {
            root: DockNode::Split {
                id: DockSplitId(1),
                axis,
                ratio,
                first: Box::new(DockNode::Leaf {
                    id: first_id,
                    tabs: first_tabs,
                    active: first_active,
                }),
                second: Box::new(DockNode::Leaf {
                    id: second_id,
                    tabs: second_tabs,
                    active: second_active,
                }),
            },
            active_leaf: if active_second { second_id } else { first_id },
            next_leaf_id: 3,
            next_split_id: 2,
        }
    }

    /// Reconstructs a `DockTree` from a persisted [`SessionDock`] and restored tab IDs.
    pub(crate) fn from_session(session: &SessionDock, ids: &[Option<u64>]) -> Option<Self> {
        let mut next_leaf_id = 1u64;
        let mut next_split_id = 1u64;
        let mut seen = HashSet::new();
        let root = build_node_from_session(
            &session.root,
            ids,
            &mut seen,
            &mut next_leaf_id,
            &mut next_split_id,
        )?;
        let mut leaves = Vec::new();
        root.collect_leaves(&mut leaves);
        let active_leaf = leaves
            .get(session.active_leaf)
            .copied()
            .or_else(|| leaves.first().copied())?;
        Some(Self {
            root,
            active_leaf,
            next_leaf_id,
            next_split_id,
        })
    }

    /// Serializes this tree against `kept` (saved tab IDs in session order).
    /// Returns `None` if fewer than 2 leaves survive serialization.
    pub(crate) fn to_session(&self, kept: &[u64], synced: bool) -> Option<SessionDock> {
        let mut leaves = Vec::new();
        let root = self.root.to_session(kept, &mut leaves)?;
        if leaves.len() < 2 {
            return None;
        }
        let active_leaf = leaves
            .iter()
            .position(|&id| id == self.active_leaf)
            .unwrap_or(0);
        Some(SessionDock {
            root,
            active_leaf,
            synced: synced && leaves.len() == 2,
            other: serde_json::Map::new(),
        })
    }

    /// Ratio of the root horizontal split when the tree has exactly 2 leaves side by side.
    pub(crate) fn root_horizontal_ratio(&self) -> Option<f32> {
        if self.leaf_count() != 2 {
            return None;
        }
        match self.root {
            DockNode::Split {
                axis: DockAxis::Horizontal,
                ratio,
                ..
            } => Some(ratio),
            _ => None,
        }
    }

    const fn alloc_leaf(&mut self) -> DockLeafId {
        let id = DockLeafId(self.next_leaf_id);
        self.next_leaf_id += 1;
        id
    }

    const fn alloc_split(&mut self) -> DockSplitId {
        let id = DockSplitId(self.next_split_id);
        self.next_split_id += 1;
        id
    }

    /// Number of leaf panes in this tree.
    pub(crate) fn leaf_count(&self) -> usize {
        self.root.leaf_count()
    }

    /// Whether the tree has collapsed down to a single leaf pane.
    pub(crate) const fn is_single_leaf(&self) -> bool {
        matches!(self.root, DockNode::Leaf { .. })
    }

    /// All leaf IDs in deterministic reading order (left-to-right, top-to-bottom).
    pub(crate) fn leaves(&self) -> Vec<DockLeafId> {
        let mut out = Vec::new();
        self.root.collect_leaves(&mut out);
        out
    }

    /// Computes exact geometric rectangles for every leaf in reading order inside `area`.
    pub(crate) fn layout_rects(&self, area: FocusRect) -> Vec<(DockLeafId, FocusRect)> {
        let mut out = Vec::new();
        self.root.compute_rects(area, &mut out);
        out
    }

    /// Active tab ID of every non-empty leaf in reading order.
    pub(crate) fn active_tabs(&self) -> Vec<(DockLeafId, u64)> {
        let mut out = Vec::new();
        self.root.collect_active_tabs(&mut out);
        out
    }

    /// All tab IDs across every leaf in reading order.
    pub(crate) fn all_tab_ids(&self) -> Vec<u64> {
        let mut out = Vec::new();
        self.root.collect_all_tabs(&mut out);
        out
    }

    /// Stably partitions every leaf's tab list so pinned tabs stay as a prefix within each leaf.
    pub(crate) fn partition_pinned(&mut self, is_pinned: impl Fn(u64) -> bool) {
        self.root.partition_pinned(&is_pinned);
    }

    /// Borrows the [`DockNode::Leaf`] with `id`, if present.
    pub(crate) fn leaf(&self, id: DockLeafId) -> Option<&DockNode> {
        self.root.leaf(id)
    }

    /// Mutably borrows the [`DockNode::Leaf`] with `id`, if present.
    pub(crate) fn leaf_mut(&mut self, id: DockLeafId) -> Option<&mut DockNode> {
        self.root.leaf_mut(id)
    }

    /// Ordered tab IDs in leaf `id`.
    pub(crate) fn leaf_tabs(&self, id: DockLeafId) -> Option<&[u64]> {
        match self.leaf(id)? {
            DockNode::Leaf { tabs, .. } => Some(tabs.as_slice()),
            DockNode::Split { .. } => None,
        }
    }

    /// The leaf currently holding `tab_id`, if any.
    pub(crate) fn leaf_of_tab(&self, tab_id: u64) -> Option<DockLeafId> {
        self.root.leaf_of_tab(tab_id)
    }

    /// Active tab ID displayed in `leaf_id`.
    pub(crate) fn active_tab_of(&self, leaf_id: DockLeafId) -> Option<u64> {
        match self.leaf(leaf_id)? {
            DockNode::Leaf { tabs, active, .. } if !tabs.is_empty() => Some(*active),
            _ => None,
        }
    }

    /// Active tab ID of `self.active_leaf`.
    pub(crate) fn active_tab(&self) -> Option<u64> {
        self.active_tab_of(self.active_leaf)
    }

    /// Activates `tab_id` within its owning leaf and makes that leaf active.
    pub(crate) fn activate_tab(&mut self, tab_id: u64) -> Option<DockLeafId> {
        let leaf_id = self.leaf_of_tab(tab_id)?;
        if let Some(DockNode::Leaf { active, .. }) = self.leaf_mut(leaf_id) {
            *active = tab_id;
        }
        self.active_leaf = leaf_id;
        Some(leaf_id)
    }

    /// Makes `leaf_id` the active leaf if it exists.
    pub(crate) fn set_active_leaf(&mut self, leaf_id: DockLeafId) -> bool {
        if self.leaf(leaf_id).is_some() {
            self.active_leaf = leaf_id;
            true
        } else {
            false
        }
    }

    /// Inserts a tab ID not already in the tree into `leaf_id` at `at` (end when `None`).
    pub(crate) fn insert_tab_in_leaf(
        &mut self,
        leaf_id: DockLeafId,
        tab_id: u64,
        at: Option<usize>,
        activate: bool,
    ) -> bool {
        if self.leaf_of_tab(tab_id).is_some() {
            return false;
        }
        let Some(DockNode::Leaf { tabs, active, .. }) = self.leaf_mut(leaf_id) else {
            return false;
        };
        let pos = at.map_or(tabs.len(), |ix| ix.min(tabs.len()));
        tabs.insert(pos, tab_id);
        if activate || tabs.len() == 1 {
            *active = tab_id;
        }
        if activate {
            self.active_leaf = leaf_id;
        }
        true
    }

    /// Docks `moving_tab` onto `target` in `zone`.
    ///
    /// - [`DockZone::Center`] merges `moving_tab` into `target`'s tab list and activates it.
    /// - Directional zones split `target` along the matching axis and place `moving_tab` in a new
    ///   sibling leaf (`Left`/`Top` as `first`, `Right`/`Bottom` as `second`).
    /// - Returns `None` without mutating the tree if `target` does not exist or if `moving_tab` is
    ///   the sole tab of `target` (a no-op self-dock).
    pub(crate) fn split_leaf(
        &mut self,
        target: DockLeafId,
        zone: DockZone,
        moving_tab: u64,
    ) -> Option<DockLeafId> {
        let target_tabs = self.leaf_tabs(target)?;
        if target_tabs.len() == 1 && target_tabs[0] == moving_tab {
            return None;
        }
        let Some((axis, new_first)) = zone.split_spec() else {
            // Center: merge `moving_tab` into `target` and activate it.
            if self.move_tab_to_leaf(moving_tab, target, None) {
                return Some(target);
            }
            return None;
        };
        // Detach `moving_tab` if it already lives in this tree; since it is not the sole tab of
        // `target`, `target` is guaranteed to remain present afterwards.
        if self.leaf_of_tab(moving_tab).is_some() {
            self.remove_tab(moving_tab);
        }
        let new_leaf_id = self.alloc_leaf();
        let new_split_id = self.alloc_split();
        let new_leaf = DockNode::Leaf {
            id: new_leaf_id,
            tabs: vec![moving_tab],
            active: moving_tab,
        };
        let leftover = self
            .root
            .wrap_leaf(target, new_split_id, axis, new_first, new_leaf);
        debug_assert!(leftover.is_none(), "target leaf disappeared during split");
        self.active_leaf = new_leaf_id;
        Some(new_leaf_id)
    }

    /// Wraps the entire root in a new outer [`DockNode::Split`] for full-width/full-height edge
    /// docking.
    ///
    /// Returns `None` if `moving_tab` is the only tab in the entire tree (no-op).
    pub(crate) fn split_root(&mut self, zone: DockZone, moving_tab: u64) -> Option<DockLeafId> {
        let Some((axis, new_first)) = zone.split_spec() else {
            return self.split_leaf(self.active_leaf, DockZone::Center, moving_tab);
        };
        if self.leaf_of_tab(moving_tab).is_some() && self.root.tab_count() <= 1 {
            return None;
        }
        if self.leaf_of_tab(moving_tab).is_some() {
            self.remove_tab(moving_tab);
        }
        let new_leaf_id = self.alloc_leaf();
        let new_split_id = self.alloc_split();
        let new_leaf = DockNode::Leaf {
            id: new_leaf_id,
            tabs: vec![moving_tab],
            active: moving_tab,
        };
        let placeholder = DockNode::Leaf {
            id: new_leaf_id,
            tabs: Vec::new(),
            active: 0,
        };
        let old_root = std::mem::replace(&mut self.root, placeholder);
        let (first, second) = if new_first {
            (Box::new(new_leaf), Box::new(old_root))
        } else {
            (Box::new(old_root), Box::new(new_leaf))
        };
        self.root = DockNode::Split {
            id: new_split_id,
            axis,
            ratio: 0.5,
            first,
            second,
        };
        self.active_leaf = new_leaf_id;
        Some(new_leaf_id)
    }

    /// Moves or reorders `tab_id` into `target` at index `at` (end when `None`), collapsing the
    /// source leaf if it becomes empty.
    pub(crate) fn move_tab_to_leaf(
        &mut self,
        tab_id: u64,
        target: DockLeafId,
        at: Option<usize>,
    ) -> bool {
        if self.leaf(target).is_none() {
            return false;
        }
        if self.leaf_of_tab(tab_id) == Some(target) {
            if let Some(DockNode::Leaf { tabs, active, .. }) = self.leaf_mut(target)
                && let Some(from) = tabs.iter().position(|&t| t == tab_id)
            {
                let mut to =
                    at.map_or_else(|| tabs.len().saturating_sub(1), |ix| ix.min(tabs.len()));
                tabs.remove(from);
                if to > tabs.len() {
                    to = tabs.len();
                }
                tabs.insert(to, tab_id);
                *active = tab_id;
                self.active_leaf = target;
                return true;
            }
            return false;
        }
        if self.leaf_of_tab(tab_id).is_some() {
            self.remove_tab(tab_id);
        }
        self.insert_tab_in_leaf(target, tab_id, at, true)
    }

    /// Removes `tab_id` from its leaf, selecting an adjacent remaining tab or cleanly collapsing
    /// the leaf's parent split if the leaf becomes empty.
    pub(crate) fn remove_tab(&mut self, tab_id: u64) -> bool {
        match self.root.remove_tab(tab_id) {
            RemoveOutcome::NotFound => false,
            RemoveOutcome::BecameEmpty(_) => true,
            RemoveOutcome::Removed {
                collapsed,
                fallback_leaf,
            } => {
                if collapsed == Some(self.active_leaf) {
                    self.active_leaf = fallback_leaf.unwrap_or_else(|| self.root.first_leaf_id());
                }
                true
            }
        }
    }

    /// Updates the ratio of `split_id`, clamped to `[DOCK_RATIO_MIN, DOCK_RATIO_MAX]`.
    pub(crate) fn set_ratio(&mut self, split_id: DockSplitId, ratio: f32) -> bool {
        if !ratio.is_finite() {
            return false;
        }
        self.root
            .set_ratio(split_id, ratio.clamp(DOCK_RATIO_MIN, DOCK_RATIO_MAX))
    }

    /// Axis of `split_id`, if present.
    pub(crate) fn split_axis(&self, split_id: DockSplitId) -> Option<DockAxis> {
        self.root.split_info(split_id).map(|(axis, _)| axis)
    }

    /// Stored ratio of `split_id`, if present.
    #[cfg(test)]
    pub(crate) fn split_ratio(&self, split_id: DockSplitId) -> Option<f32> {
        self.root.split_info(split_id).map(|(_, ratio)| ratio)
    }

    /// Cycles to the next (or previous) leaf in deterministic reading order, wrapping around.
    pub(crate) fn next_leaf(&self, current: DockLeafId, forward: bool) -> DockLeafId {
        let leaves = self.leaves();
        if leaves.is_empty() {
            return current;
        }
        let Some(pos) = leaves.iter().position(|&id| id == current) else {
            return leaves[0];
        };
        let next = if forward {
            (pos + 1) % leaves.len()
        } else {
            (pos + leaves.len() - 1) % leaves.len()
        };
        leaves[next]
    }

    /// Reconciles the tree against `valid_tabs`: drops missing or duplicate tab IDs, collapses
    /// empty leaves, appends orphaned valid tabs to `active_leaf`, and guarantees every leaf's
    /// `active` tab is valid.
    pub(crate) fn sanitize(&mut self, valid_tabs: &[u64]) {
        let valid_set: HashSet<u64> = valid_tabs.iter().copied().collect();
        let mut seen = HashSet::new();
        let all_empty = self.root.retain_valid(&valid_set, &mut seen);
        if all_empty {
            let id = self.alloc_leaf();
            let active = valid_tabs.first().copied().unwrap_or(0);
            self.root = DockNode::Leaf {
                id,
                tabs: valid_tabs.to_vec(),
                active,
            };
            self.active_leaf = id;
            return;
        }
        if self.leaf(self.active_leaf).is_none() {
            self.active_leaf = self.root.first_leaf_id();
        }
        for &tab_id in valid_tabs {
            if !seen.contains(&tab_id) {
                self.insert_tab_in_leaf(self.active_leaf, tab_id, None, false);
                seen.insert(tab_id);
            }
        }
    }
}

fn build_node_from_session(
    node: &SessionDockNode,
    ids: &[Option<u64>],
    seen: &mut HashSet<u64>,
    next_leaf_id: &mut u64,
    next_split_id: &mut u64,
) -> Option<DockNode> {
    match node {
        SessionDockNode::Leaf { tabs, active } => {
            let mut mapped = Vec::with_capacity(tabs.len());
            for &ix in tabs {
                if let Some(id) = ids.get(ix).copied().flatten()
                    && seen.insert(id)
                {
                    mapped.push(id);
                }
            }
            if mapped.is_empty() {
                return None;
            }
            let active_id = mapped.get(*active).copied().unwrap_or(mapped[0]);
            let id = DockLeafId(*next_leaf_id);
            *next_leaf_id += 1;
            Some(DockNode::Leaf {
                id,
                tabs: mapped,
                active: active_id,
            })
        }
        SessionDockNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let first_node = build_node_from_session(first, ids, seen, next_leaf_id, next_split_id);
            let second_node =
                build_node_from_session(second, ids, seen, next_leaf_id, next_split_id);
            match (first_node, second_node) {
                (Some(first), Some(second)) => {
                    let id = DockSplitId(*next_split_id);
                    *next_split_id += 1;
                    let ratio = if ratio.is_finite() {
                        ratio.clamp(DOCK_RATIO_MIN, DOCK_RATIO_MAX)
                    } else {
                        0.5
                    };
                    Some(DockNode::Split {
                        id,
                        axis: *axis,
                        ratio,
                        first: Box::new(first),
                        second: Box::new(second),
                    })
                }
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            }
        }
    }
}

/// Painted window-coordinate bounds of the pane area, every docked leaf, every per-pane tab strip,
/// and every split container. Updated each frame during prepaint and queried by splitters and
/// drag-to-dock overlays.
#[derive(Default)]
pub(crate) struct DockBoundsCache {
    /// Outer bounds of the entire pane area (populated in both single-pane and docked modes).
    pub(crate) area: Option<Bounds<Pixels>>,
    /// Rendered bounds of each docked leaf (its per-pane tab strip + pane body).
    pub(crate) leaves: HashMap<DockLeafId, Bounds<Pixels>>,
    /// Rendered bounds of each docked leaf's tab strip.
    pub(crate) strips: HashMap<DockLeafId, Bounds<Pixels>>,
    /// Rendered bounds of each docked tab item inside its leaf's tab strip, paired with its
    /// owning leaf so hit-testing can clip off-screen horizontally scrolled tabs to their strip.
    pub(crate) strip_tabs: HashMap<u64, (DockLeafId, Bounds<Pixels>)>,
    /// Rendered bounds of each split container (spanning both children and its divider).
    pub(crate) splits: HashMap<DockSplitId, Bounds<Pixels>>,
    /// Previous-frame snapshots retained across [`Self::begin_frame`] so render-time readers
    /// (ratio clamping and drag-to-dock overlays) read the last painted geometry before prepaint.
    prev_area: Option<Bounds<Pixels>>,
    prev_leaves: HashMap<DockLeafId, Bounds<Pixels>>,
    prev_strips: HashMap<DockLeafId, Bounds<Pixels>>,
    prev_strip_tabs: HashMap<u64, (DockLeafId, Bounds<Pixels>)>,
    prev_splits: HashMap<DockSplitId, Bounds<Pixels>>,
}

impl DockBoundsCache {
    /// Prepares the cache for a new render frame, preserving previous-frame bounds until prepaint.
    pub(crate) fn begin_frame(&mut self) {
        self.prev_area = self.area.take();
        self.prev_leaves = std::mem::take(&mut self.leaves);
        self.prev_strips = std::mem::take(&mut self.strips);
        self.prev_strip_tabs = std::mem::take(&mut self.strip_tabs);
        self.prev_splits = std::mem::take(&mut self.splits);
    }

    const fn use_prev(&self) -> bool {
        self.area.is_none()
    }

    /// Outer bounds of the pane area from the last painted frame.
    pub(crate) const fn area(&self) -> Option<Bounds<Pixels>> {
        match self.area {
            Some(bounds) => Some(bounds),
            None => self.prev_area,
        }
    }

    fn current_leaves(&self) -> &HashMap<DockLeafId, Bounds<Pixels>> {
        if self.use_prev() {
            &self.prev_leaves
        } else {
            &self.leaves
        }
    }

    fn current_strips(&self) -> &HashMap<DockLeafId, Bounds<Pixels>> {
        if self.use_prev() {
            &self.prev_strips
        } else {
            &self.strips
        }
    }

    fn current_strip_tabs(&self) -> &HashMap<u64, (DockLeafId, Bounds<Pixels>)> {
        if self.use_prev() {
            &self.prev_strip_tabs
        } else {
            &self.strip_tabs
        }
    }

    /// Rendered bounds of `leaf_id` from the last painted frame.
    pub(crate) fn leaf_bounds(&self, leaf_id: DockLeafId) -> Option<Bounds<Pixels>> {
        self.current_leaves().get(&leaf_id).copied()
    }

    /// Rendered content bounds of `leaf_id` (below its per-pane tab strip when present).
    pub(crate) fn leaf_content_bounds(&self, leaf_id: DockLeafId) -> Option<Bounds<Pixels>> {
        let leaf = self.leaf_bounds(leaf_id)?;
        let Some(strip) = self.current_strips().get(&leaf_id).copied() else {
            return Some(leaf);
        };
        let top = strip.bottom().min(leaf.bottom());
        let height = (leaf.bottom() - top).max(px(0.));
        if height <= px(0.) {
            return Some(leaf);
        }
        Some(Bounds::new(
            gpui::point(leaf.left(), top),
            gpui::size(leaf.size.width, height),
        ))
    }

    /// Rendered bounds of `split_id` from the last painted frame (or previous frame during render).
    pub(crate) fn split_bounds(&self, split_id: DockSplitId) -> Option<Bounds<Pixels>> {
        self.splits
            .get(&split_id)
            .or_else(|| self.prev_splits.get(&split_id))
            .copied()
    }

    /// Finds the docked leaf whose painted bounds contain `pos`.
    pub(crate) fn leaf_at(&self, pos: Point<Pixels>) -> Option<(DockLeafId, Bounds<Pixels>)> {
        self.current_leaves()
            .iter()
            .find(|(_, bounds)| bounds.contains(&pos))
            .map(|(&id, &bounds)| (id, bounds))
    }

    /// Finds the docked leaf tab strip whose painted bounds contain `pos`.
    pub(crate) fn strip_at(&self, pos: Point<Pixels>) -> Option<(DockLeafId, Bounds<Pixels>)> {
        self.current_strips()
            .iter()
            .find(|(_, bounds)| bounds.contains(&pos))
            .map(|(&id, &bounds)| (id, bounds))
    }

    /// Finds the visible docked tab item whose painted bounds contain `pos`, gated by its owning
    /// leaf's tab strip bounds so horizontally scrolled off-screen tabs cannot suppress
    /// drag-to-dock on a sibling pane (e.g. in L-shape layouts).
    pub(crate) fn strip_tab_at(&self, pos: Point<Pixels>) -> Option<(u64, Bounds<Pixels>)> {
        let strips = self.current_strips();
        self.current_strip_tabs()
            .iter()
            .find(|(_, (leaf_id, bounds))| {
                bounds.contains(&pos)
                    && strips
                        .get(leaf_id)
                        .is_none_or(|strip_bounds| strip_bounds.contains(&pos))
            })
            .map(|(&id, &(_, bounds))| (id, bounds))
    }

    /// Rendered bounds of docked tab `tab_id` inside its leaf's tab strip.
    pub(crate) fn strip_tab_bounds(&self, tab_id: u64) -> Option<Bounds<Pixels>> {
        self.current_strip_tabs()
            .get(&tab_id)
            .map(|&(_, bounds)| bounds)
    }

    /// Iterates all painted docked leaves and their bounds.
    #[cfg(test)]
    pub(crate) fn iter_leaves(&self) -> impl Iterator<Item = (DockLeafId, Bounds<Pixels>)> + '_ {
        self.current_leaves()
            .iter()
            .map(|(&id, &bounds)| (id, bounds))
    }
}

/// Zero-size overlay canvas recording its `relative()` parent's bounds into [`DockBoundsCache`].
pub(super) fn record_dock_bounds(
    cache: &Rc<RefCell<DockBoundsCache>>,
    put: impl Fn(&mut DockBoundsCache, Bounds<Pixels>) + 'static,
) -> AnyElement {
    let cache = Rc::clone(cache);
    canvas(
        move |bounds, _, _| put(&mut cache.borrow_mut(), bounds),
        |_, (), _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

// --- Workspace integration ---

impl Workspace {
    /// Current recursive dock tree (always active from 1 pane through N panes).
    pub(crate) const fn dock(&self) -> &DockTree {
        &self.dock
    }

    /// Shared cache of the outer pane area, docked leaf bounds, and split container bounds.
    pub(crate) fn dock_bounds(&self) -> Rc<RefCell<DockBoundsCache>> {
        Rc::clone(&self.dock_bounds)
    }

    /// Axis of the dock split divider currently being dragged, if any.
    pub(super) fn dragging_dock_axis(&self) -> Option<DockAxis> {
        let split_id = self.dividers.dragging_split?;
        self.dock.split_axis(split_id)
    }

    /// Ensures the always-on [`DockTree`] is consistent with `self.tabs` and returns the active
    /// [`DockLeafId`].
    pub(crate) fn promote_to_dock(&mut self, cx: &mut Context<Self>) -> DockLeafId {
        self.settle_dock(cx);
        self.dock.active_leaf
    }

    /// Docks `tab_id` onto `target_leaf` in `zone`.
    pub(crate) fn dock_tab_onto_leaf(
        &mut self,
        tab_id: u64,
        target_leaf: DockLeafId,
        zone: DockZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DockLeafId> {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return None;
        }
        let landed = self.dock.split_leaf(target_leaf, zone, tab_id)?;
        self.fresh_split_tab = None;
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
        Some(landed)
    }

    /// Docks `tab_id` onto the outer edge of the pane area (wrapping the whole root tree).
    pub(crate) fn dock_tab_onto_root(
        &mut self,
        tab_id: u64,
        zone: DockZone,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DockLeafId> {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return None;
        }
        self.settle_dock(cx);
        let landed = self.dock.split_root(zone, tab_id)?;
        self.fresh_split_tab = None;
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
        Some(landed)
    }

    /// Moves or reorders `tab_id` into `target_leaf` at `at` (end when `None`).
    pub(crate) fn move_tab_to_dock_leaf(
        &mut self,
        tab_id: u64,
        target_leaf: DockLeafId,
        at: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return false;
        }
        if !self.dock.move_tab_to_leaf(tab_id, target_leaf, at) {
            return false;
        }
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
        true
    }

    /// Opens `folder` as a new tab inside docked leaf `leaf_id`, inserting into `self.tabs`
    /// respecting the pinned prefix, activating it, and focusing it.
    pub(crate) fn open_folder_in_dock_leaf(
        &mut self,
        leaf_id: DockLeafId,
        folder: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let pane = self.make_pane(folder, None, Instant::now(), window, cx);
        let tab = Tab::new(pane);
        let id = tab.id;
        let at = self.tabs.len();
        self.put_tab(tab, super::sides::Slot { at });
        if !self.dock.move_tab_to_leaf(id, leaf_id, None) {
            self.dock.activate_tab(id);
        }
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
        id
    }

    /// Splits the active pane along `axis` with a new tab showing `path` (or the current folder).
    /// Works uniformly from 1 pane through N panes.
    pub(crate) fn split_pane_in_direction(
        &mut self,
        axis: DockAxis,
        path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<DockLeafId> {
        let folder = path.unwrap_or_else(|| self.current_dir(cx));
        let target_leaf = self.promote_to_dock(cx);
        let pane = self.make_pane(folder, None, Instant::now(), window, cx);
        self.slide_in(pane.view.entity_id());
        let tab = Tab::new(pane);
        let new_tab_id = tab.id;
        let at = self.tabs.len();
        self.put_tab(tab, super::sides::Slot { at });
        let zone = match axis {
            DockAxis::Horizontal => DockZone::Right,
            DockAxis::Vertical => DockZone::Bottom,
        };
        let landed = self.dock.split_leaf(target_leaf, zone, new_tab_id)?;
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
        Some(landed)
    }

    /// Collapses a 2-pane docked layout back to a single leaf, keeping `keep_leaf`'s active tab
    /// in front. If `fresh_split_tab` was just created by `ToggleSplit` / `start_split` and never
    /// used, closes it instead of leaving a duplicate tab behind (#796); otherwise moves the other
    /// leaf's tabs into `keep_leaf` so nothing is lost.
    pub(super) fn unsplit_dock(
        &mut self,
        keep_leaf: DockLeafId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let leaves = self.dock.leaves();
        if leaves.len() != 2 {
            return;
        }
        let keep = if leaves.contains(&keep_leaf) {
            keep_leaf
        } else {
            leaves[0]
        };
        let other = if leaves[0] == keep {
            leaves[1]
        } else {
            leaves[0]
        };
        let keep_tab_id = self.dock.active_tab_of(keep);
        let other_tab_id = self.dock.active_tab_of(other);
        if let Some(compare) = self.dock_pair.compare.take() {
            compare.end(cx);
        }
        self.dock_pair.synced = false;

        // Drop an untouched duplicate tab created by ToggleSplit / start_split.
        if let Some(fresh_id) = self.fresh_split_tab.take()
            && let Some(fresh_ix) = self.tabs.iter().position(|t| t.id == fresh_id)
            && self.is_unused_fresh_tab(fresh_ix, cx)
        {
            let same_as_other = match (keep_tab_id, other_tab_id) {
                (Some(a), Some(b)) => {
                    let spot_of = |id| {
                        self.tabs
                            .iter()
                            .position(|t| t.id == id)
                            .map(|tab| Spot { tab, pane: 0 })
                    };
                    match (spot_of(a), spot_of(b)) {
                        (Some(sa), Some(sb)) => self.same_folder_at(sa, sb, cx),
                        _ => false,
                    }
                }
                _ => false,
            };
            if same_as_other {
                let target_active = if Some(fresh_id) == keep_tab_id {
                    other_tab_id
                } else {
                    keep_tab_id
                };
                self.take_tab(fresh_ix, cx);
                if let Some(id) = target_active {
                    self.dock.activate_tab(id);
                }
                self.sync_active_from_dock();
                self.focus_active(window, cx);
                cx.notify();
                return;
            }
        }

        // Otherwise merge the other leaf's tabs into `keep` while preserving order and active tab.
        let other_tabs: Vec<u64> = self.dock.leaf_tabs(other).map_or_default(<[u64]>::to_vec);
        for tab_id in other_tabs {
            self.dock.move_tab_to_leaf(tab_id, keep, None);
        }
        if let Some(id) = keep_tab_id {
            self.dock.activate_tab(id);
        }
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
    }

    fn is_unused_fresh_tab(&self, ix: usize, cx: &gpui::App) -> bool {
        let Some(tab) = self.tabs.get(ix) else {
            return false;
        };
        let Some(leaf) = self.dock.leaf_of_tab(tab.id) else {
            return false;
        };
        let sole_in_leaf = self.dock.leaf_tabs(leaf).is_some_and(|t| t.len() == 1);
        let view = tab.view();
        sole_in_leaf
            && !tab.pinned
            && !view.read(cx).can_go(true)
            && (self.page_icon(view.entity_id()).is_none()
                || self.home_of(view.entity_id()).is_some())
    }

    /// `Ctrl+Shift+T`: duplicates the active pane's current folder (or home if none) into a new
    /// tab and splits it to the right (`DockZone::Right`) of the active pane using the recursive
    /// dock tree. Works from any pane, including Settings and other pages.
    pub(super) fn new_pane_beside(
        &mut self,
        _: &super::NewPaneBeside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.current_dir(cx);
        self.fresh_split_tab = None;
        self.split_pane_in_direction(DockAxis::Horizontal, Some(folder), window, cx);
    }

    /// `Ctrl+Alt+T`: duplicates the active pane's current folder (or home if none) into a new
    /// tab and splits it below (`DockZone::Bottom`) the active pane using the recursive dock tree.
    /// Works from any pane, including Settings and other pages.
    pub(super) fn new_pane_below(
        &mut self,
        _: &super::NewPaneBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folder = self.current_dir(cx);
        self.fresh_split_tab = None;
        self.split_pane_in_direction(DockAxis::Vertical, Some(folder), window, cx);
    }

    /// Command palette action: closes all tabs in the active docked pane when 2+ panes are open,
    /// collapsing the leaf back to its sibling (closed tabs remain restorable with Reopen closed tab).
    pub(super) fn close_active_pane(
        &mut self,
        _: &super::ClosePane,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock.is_single_leaf() {
            return;
        }
        let Some(doomed) = self
            .dock
            .leaf_tabs(self.dock.active_leaf)
            .map(<[u64]>::to_vec)
        else {
            return;
        };
        if doomed.is_empty() {
            return;
        }
        for ix in (0..self.tabs.len()).rev() {
            if doomed.contains(&self.tabs[ix].id) {
                self.remember_closed(ix, cx);
                self.take_tab(ix, cx);
            }
        }
        self.sync_tabs_from_dock();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Command palette action: moves the active tab out of its current pane into a new docked pane
    /// to the right (no-op if the active pane has only one tab).
    pub(super) fn move_active_tab_to_pane_beside(
        &mut self,
        _: &super::MoveTabToPaneBeside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tabs.get(self.active).map(|t| t.id) else {
            return;
        };
        let src_leaf = self
            .dock
            .leaf_of_tab(tab_id)
            .unwrap_or(self.dock.active_leaf);
        self.dock_tab_onto_leaf(tab_id, src_leaf, DockZone::Right, window, cx);
    }

    /// Command palette action: moves the active tab out of its current pane into a new docked pane
    /// below (no-op if the active pane has only one tab).
    pub(super) fn move_active_tab_to_pane_below(
        &mut self,
        _: &super::MoveTabToPaneBelow,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab_id) = self.tabs.get(self.active).map(|t| t.id) else {
            return;
        };
        let src_leaf = self
            .dock
            .leaf_of_tab(tab_id)
            .unwrap_or(self.dock.active_leaf);
        self.dock_tab_onto_leaf(tab_id, src_leaf, DockZone::Bottom, window, cx);
    }

    /// Cycles active focus across all docked panes.
    #[cfg(test)]
    pub(crate) fn focus_next_pane(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = self.dock.next_leaf(self.dock.active_leaf, forward);
        if next == self.dock.active_leaf {
            return;
        }
        self.dock.active_leaf = next;
        self.sync_active_from_dock();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// GlazeWM-style spatial pane focus (`Alt+Arrows`): focuses the best neighboring pane in
    /// `direction` using painted leaf bounds (falling back to exact `DockTree` split geometry when
    /// not yet painted).
    pub(crate) fn focus_pane_direction(
        &mut self,
        direction: FocusDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from_sidebar = self.sidebar.read(cx).focus.is_focused(window);
        if self.dock.is_single_leaf() {
            if from_sidebar && direction == FocusDirection::Right {
                self.focus_active(window, cx);
                cx.notify();
            }
            return;
        }
        let active_leaf = self.dock.active_leaf;
        let leaves = self.dock.leaves();
        let painted: Option<Vec<(DockLeafId, FocusRect)>> = {
            let cache = self.dock_bounds.borrow();
            leaves
                .iter()
                .map(|&id| {
                    let b = cache.leaf_bounds(id)?;
                    (b.size.width > px(0.) && b.size.height > px(0.))
                        .then(|| (id, FocusRect::from_bounds(b)))
                })
                .collect()
        };
        let rects = painted.unwrap_or_else(|| {
            self.dock.layout_rects(FocusRect {
                left: 0.,
                top: 0.,
                right: 1000.,
                bottom: 1000.,
            })
        });
        let Some(&(_, origin)) = rects.iter().find(|&&(id, _)| id == active_leaf) else {
            return;
        };
        let mut other_ids = Vec::with_capacity(rects.len().saturating_sub(1));
        let mut other_rects = Vec::with_capacity(rects.len().saturating_sub(1));
        for (id, rect) in rects {
            if id != active_leaf {
                other_ids.push(id);
                other_rects.push(rect);
            }
        }
        if let Some(target_ix) = geometric_focus_target_index(origin, &other_rects, direction) {
            self.activate_dock_leaf(other_ids[target_ix], window, cx);
        } else if from_sidebar {
            // Focus left the active pane (e.g. via F6 into the sidebar) and Alt+Arrow pointed
            // toward the already-active edge pane: return focus into that active pane.
            self.focus_active(window, cx);
            cx.notify();
        }
    }

    /// Activates docked leaf `leaf_id` and focuses its currently shown tab.
    pub(crate) fn activate_dock_leaf(
        &mut self,
        leaf_id: DockLeafId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dock.set_active_leaf(leaf_id) {
            return;
        }
        self.sync_active_from_dock();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Activates `tab_id` inside docked leaf `leaf_id` and moves keyboard focus there.
    pub(crate) fn activate_dock_tab(
        &mut self,
        leaf_id: DockLeafId,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dock.leaf_of_tab(tab_id) != Some(leaf_id) {
            return;
        }
        self.dock.activate_tab(tab_id);
        self.sync_active_from_dock();
        self.focus_active(window, cx);
        cx.notify();
    }

    /// Opens a new tab scoped to `leaf_id` on that leaf's active folder.
    pub(crate) fn new_tab_in_leaf(
        &mut self,
        leaf_id: DockLeafId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> u64 {
        let folder = self
            .dock
            .active_tab_of(leaf_id)
            .and_then(|id| self.tabs.iter().find(|t| t.id == id))
            .and_then(|tab| tab.view().read(cx).display_path().map(Path::to_path_buf))
            .unwrap_or_else(|| self.current_dir(cx));
        self.open_folder_in_dock_leaf(leaf_id, folder, window, cx)
    }

    /// Closes the tab with `tab_id` (collapsing its docked leaf if it was the last tab there).
    pub(crate) fn close_tab_by_id(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(ix) = self.tabs.iter().position(|t| t.id == tab_id) {
            self.close_tab(ix, window, cx);
        }
    }

    /// Sets the split ratio of `split_id`, clamped to safe bounds.
    pub(crate) fn set_dock_split_ratio(
        &mut self,
        split_id: DockSplitId,
        ratio: f32,
        cx: &mut Context<Self>,
    ) {
        if self.dock.set_ratio(split_id, ratio) {
            cx.notify();
        }
    }

    /// Updates a split divider's ratio from pointer coordinates during drag.
    fn drag_dock_split(
        &mut self,
        split_id: DockSplitId,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(axis) = self.dock.split_axis(split_id) else {
            return;
        };
        let Some(bounds) = self.dock_bounds.borrow().split_bounds(split_id) else {
            return;
        };
        let (extent, raw) = match axis {
            DockAxis::Horizontal => {
                let w = bounds.size.width;
                if w <= px(0.) {
                    return;
                }
                (w, (pos.x - bounds.left()) / w)
            }
            DockAxis::Vertical => {
                let h = bounds.size.height;
                if h <= px(0.) {
                    return;
                }
                (h, (pos.y - bounds.top()) / h)
            }
        };
        let clamped = clamp_split_ratio(axis, extent, raw);
        self.set_dock_split_ratio(split_id, clamped, cx);
    }

    /// Keeps `self.active` aligned with `dock.active_tab()`.
    pub(super) fn sync_active_from_dock(&mut self) {
        if let Some(active_id) = self.dock.active_tab()
            && let Some(ix) = self.tabs.iter().position(|t| t.id == active_id)
        {
            self.active = ix;
        }
    }

    /// Reconciles `self.tabs` to match the exact reading order of `self.dock`'s leaves and tab
    /// lists, keeping pinned tabs as a prefix inside each leaf and keeping `self.active` aligned.
    pub(super) fn sync_tabs_from_dock(&mut self) {
        let pinned_ids: HashSet<u64> = self
            .tabs
            .iter()
            .filter(|t| t.pinned)
            .map(|t| t.id)
            .collect();
        self.dock.partition_pinned(|id| pinned_ids.contains(&id));
        let ordered_ids = self.dock.all_tab_ids();
        let mut remaining = std::mem::take(&mut self.tabs);
        let mut reordered = Vec::with_capacity(remaining.len());
        for id in ordered_ids {
            if let Some(pos) = remaining.iter().position(|t| t.id == id) {
                reordered.push(remaining.remove(pos));
            }
        }
        reordered.extend(remaining);
        self.tabs = reordered;
        self.sync_active_from_dock();
    }

    /// Keeps `self.dock` consistent with `self.tabs` before rendering.
    ///
    /// Guarantees structural invariants: no `tab.right` flags, every valid tab belongs to a leaf,
    /// and stale 2-pane compare/sync state is cleared whenever the pane count leaves 2.
    pub(super) fn settle_dock(&mut self, cx: &mut Context<Self>) {
        for tab in &mut self.tabs {
            tab.right = false;
        }
        let valid: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        self.dock.sanitize(&valid);
        let live_leaves: HashSet<DockLeafId> = self.dock.leaves().into_iter().collect();
        self.dock_scrolls
            .borrow_mut()
            .retain(|id, _| live_leaves.contains(id));
        self.dock_revealed
            .borrow_mut()
            .retain(|id, _| live_leaves.contains(id));
        if live_leaves.len() != 2 {
            if let Some(compare) = self.dock_pair.compare.take() {
                compare.end(cx);
            }
            if live_leaves.len() < 2 {
                self.dock_pair.synced = false;
                self.fresh_split_tab = None;
                self.dividers.dragging_split = None;
            }
        }
        self.sync_tabs_from_dock();
    }

    /// Serializes `self.dock` against saved tab IDs `kept`.
    pub(super) fn saved_dock(&self, kept: &[u64]) -> Option<SessionDock> {
        self.dock.to_session(kept, self.dock_pair.synced)
    }

    /// Restores `self.dock` from `session_dock`, auto-upgrading legacy `session_split` (2-side
    /// horizontal split) or legacy 2-pane `SessionTab` entries cleanly into `DockTree`.
    /// Always leaves `self.dock` populated and aligned with `self.tabs`.
    pub(super) fn restore_dock(
        &mut self,
        session_dock: Option<&SessionDock>,
        session_split: Option<&crate::settings::SessionSplit>,
        ids: &[Option<u64>],
        legacy_splits: &[super::restore::LegacySplit],
        cx: &mut Context<Self>,
    ) {
        self.dividers.dragging_split = None;
        self.fresh_split_tab = None;
        if let Some(compare) = self.dock_pair.compare.take() {
            compare.end(cx);
        }
        self.dock_pair = super::sides::Pair::default();
        for tab in &mut self.tabs {
            tab.right = false;
        }
        let valid: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
        let active_id = self
            .tabs
            .get(self.active)
            .map(|t| t.id)
            .or_else(|| valid.first().copied())
            .unwrap_or(0);

        if let Some(session_dock) = session_dock
            && let Some(mut tree) = DockTree::from_session(session_dock, ids)
        {
            tree.sanitize(&valid);
            self.dock = tree;
            self.dock_pair.synced = session_dock.synced && self.dock.leaf_count() == 2;
            self.settle_dock(cx);
            cx.notify();
            return;
        }

        // Auto-upgrade legacy 2-side horizontal `SessionSplit` into a 2-leaf horizontal DockTree.
        if let Some(split) = session_split {
            let right_ids: HashSet<u64> = ids
                .get(split.right_from..)
                .unwrap_or_default()
                .iter()
                .copied()
                .flatten()
                .collect();
            let left_tabs: Vec<u64> = valid
                .iter()
                .copied()
                .filter(|id| !right_ids.contains(id))
                .collect();
            let right_tabs: Vec<u64> = valid
                .iter()
                .copied()
                .filter(|id| right_ids.contains(id))
                .collect();
            if !left_tabs.is_empty() && !right_tabs.is_empty() {
                let saved = split.shown.map(|ix| ids.get(ix).copied().flatten());
                let left_active = saved[0]
                    .filter(|id| left_tabs.contains(id))
                    .unwrap_or(left_tabs[0]);
                let right_active = saved[1]
                    .filter(|id| right_tabs.contains(id))
                    .unwrap_or(right_tabs[0]);
                let active_second = right_tabs.contains(&active_id);
                let mut tree = DockTree::new_split(
                    DockAxis::Horizontal,
                    split.ratio.clamp(0.2, 0.8),
                    left_tabs,
                    left_active,
                    right_tabs,
                    right_active,
                    active_second,
                );
                tree.sanitize(&valid);
                self.dock = tree;
                self.dock_pair.synced = split.synced;
                self.settle_dock(cx);
                cx.notify();
                return;
            }
        }

        // Auto-upgrade a legacy 2-pane `SessionTab` into a 2-leaf horizontal `DockTree`.
        if let Some(legacy) = legacy_splits
            .iter()
            .find(|s| s.left_id == active_id || s.right_id == active_id)
            && valid.contains(&legacy.left_id)
            && valid.contains(&legacy.right_id)
        {
            let left_tabs: Vec<u64> = valid
                .iter()
                .copied()
                .filter(|&id| id != legacy.right_id)
                .collect();
            let mut tree = DockTree::new_split(
                DockAxis::Horizontal,
                legacy.ratio.clamp(0.2, 0.8),
                left_tabs,
                legacy.left_id,
                vec![legacy.right_id],
                legacy.right_id,
                legacy.active_second,
            );
            tree.sanitize(&valid);
            self.dock = tree;
            self.dock_pair.synced = legacy.synced;
            self.settle_dock(cx);
            cx.notify();
            return;
        }

        // Default single-leaf DockTree.
        self.dock = DockTree::new_single(valid, active_id);
        self.settle_dock(cx);
        cx.notify();
    }

    /// Tab indices in the active docked leaf.
    pub(super) fn active_dock_leaf_tab_indices(&self) -> Option<Vec<usize>> {
        let ids = self.dock.leaf_tabs(self.dock.active_leaf)?;
        let indices: Vec<usize> = ids
            .iter()
            .filter_map(|&id| self.tabs.iter().position(|t| t.id == id))
            .collect();
        (!indices.is_empty()).then_some(indices)
    }

    /// Vertical breathing room above the top-most docked strip and below each docked strip,
    /// matching the single-pane horizontal strip's vertical centering (`(h_bar() - h_row()) / 2`,
    /// 8 px at 100%) so splitting or un-splitting causes zero vertical shift.
    fn dock_strip_margin() -> Pixels {
        ((theme::h_bar() - theme::h_row()) / 2.).max(theme::s_4())
    }

    /// Minimum width of a docked tab (logical pixels at 100%) so its icon, pin button (when
    /// pinned), and close button never overlap or clip:
    /// - Unpinned chrome: `pl(8) + border(2) + icon(16) + gap(8) + gap(4) + close(20) + pr(6) = 64 px` -> `72 px` floor.
    /// - Pinned chrome: `+ pin(20) + gap(4) = 88 px` -> `96 px` floor.
    fn dock_tab_min_w(pinned: bool) -> Pixels {
        theme::scaled_px(if pinned { 96. } else { 72. })
    }

    /// Renders the entire recursive dock layout tree with per-pane tab strips, splitters, and
    /// (in multi-pane mode when preview is enabled) the unified right-hand shared preview pane.
    pub(super) fn render_dock_area(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let leaves = self.dock.leaves();
        let tree_el =
            self.render_dock_node(&self.dock.root, self.dock.active_leaf, &leaves, window, cx);
        let gap = theme::paper_gap();
        let shared = self.shared_preview.and_then(|shared| {
            let host = self.active_view().clone();
            let preview = host.update(cx, |e, cx| e.render_shared_preview(window, cx))?;
            Some(
                div()
                    .flex_none()
                    .h_full()
                    .pb(gap)
                    .pr(gap)
                    .w(shared.width + gap)
                    .child(preview),
            )
        });
        let top_pad = if Self::tabs_in_title(cx) && self.dock.is_single_leaf() {
            px(0.)
        } else {
            Self::dock_strip_margin()
        };
        div()
            .id("dock-area")
            .debug_selector(|| "dock-area".to_owned())
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_h_0()
            .w_full()
            .pt(top_pad)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .child(record_dock_bounds(&self.dock_bounds, |cache, bounds| {
                        cache.area = Some(bounds);
                    }))
                    .child(tree_el),
            )
            .children(shared)
            .into_any_element()
    }

    fn render_dock_node(
        &self,
        node: &DockNode,
        active_leaf: DockLeafId,
        leaves: &[DockLeafId],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match node {
            DockNode::Leaf { id, tabs, active } => {
                let leaf_index = leaves.iter().position(|&l| l == *id).unwrap_or(0);
                self.render_dock_leaf(
                    *id,
                    leaf_index,
                    tabs,
                    *active,
                    *id == active_leaf,
                    window,
                    cx,
                )
            }
            DockNode::Split {
                id,
                axis,
                ratio,
                first,
                second,
            } => {
                let split_id = *id;
                let axis = *axis;
                let extent = self
                    .dock_bounds
                    .borrow()
                    .split_bounds(split_id)
                    .map_or(px(0.), |b| match axis {
                        DockAxis::Horizontal => b.size.width,
                        DockAxis::Vertical => b.size.height,
                    });
                let clamped = clamp_split_ratio(axis, extent, *ratio);
                let first_el = self.render_dock_node(first, active_leaf, leaves, window, cx);
                let second_el = self.render_dock_node(second, active_leaf, leaves, window, cx);
                let divider = self.render_dock_splitter(split_id, axis, cx);
                let container = div()
                    .id(("dock-split", split_id.0 as usize))
                    .debug_selector(move || format!("dock-split-{}", split_id.0))
                    .relative()
                    .flex()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(record_dock_bounds(
                        &self.dock_bounds,
                        move |cache, bounds| {
                            cache.splits.insert(split_id, bounds);
                        },
                    ));
                match axis {
                    DockAxis::Horizontal => container
                        .flex_row()
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(clamped)
                                .h_full()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(1. - clamped)
                                .h_full()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .into_any_element(),
                    DockAxis::Vertical => container
                        .flex_col()
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(clamped)
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .child(first_el),
                        )
                        .child(divider)
                        .child(
                            div()
                                .flex_basis(px(0.))
                                .flex_grow(1. - clamped)
                                .w_full()
                                .min_w_0()
                                .min_h_0()
                                .overflow_hidden()
                                .child(second_el),
                        )
                        .into_any_element(),
                }
            }
        }
    }

    fn render_dock_splitter(
        &self,
        split_id: DockSplitId,
        axis: DockAxis,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let gap = theme::paper_gap();
        let dragging = self.dividers.dragging_split == Some(split_id);
        let id = SharedString::from(format!("dock-splitter-{}", split_id.0));
        let (cursor, hit, pill, wrapper) = match axis {
            DockAxis::Horizontal => (
                CursorStyle::ResizeColumn,
                div()
                    .absolute()
                    .top_0()
                    .bottom(gap)
                    .left(-gap / 2. - theme::s_6())
                    .w(theme::s_12())
                    .flex()
                    .items_center()
                    .justify_center(),
                div()
                    .w(theme::scaled_px(3.))
                    .h(theme::s_32() + theme::s_8())
                    .rounded(theme::R_FULL)
                    .bg(theme::line_strong()),
                div().relative().w(px(0.)).h_full().flex_none(),
            ),
            DockAxis::Vertical => (
                CursorStyle::ResizeRow,
                div()
                    .absolute()
                    .left_0()
                    .right(gap)
                    .top(-gap / 2. - theme::s_6())
                    .h(theme::s_12())
                    .flex()
                    .items_center()
                    .justify_center(),
                div()
                    .h(theme::scaled_px(3.))
                    .w(theme::s_32() + theme::s_8())
                    .rounded(theme::R_FULL)
                    .bg(theme::line_strong()),
                div().relative().h(px(0.)).w_full().flex_none(),
            ),
        };
        let handle = Splitter::new(id, cursor)
            .round(true)
            .dragging(dragging)
            .on_start(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.dividers.dragging_split = Some(split_id);
                cx.notify();
            }))
            .on_double_click(cx.listener(move |this, _: &MouseDownEvent, _, cx| {
                this.set_dock_split_ratio(split_id, 0.5, cx);
            }))
            .on_drag(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                this.drag_dock_split(split_id, e.position, cx);
            }))
            .on_end(cx.listener(move |this, _: &DragEnd, _, cx| {
                if this.dividers.dragging_split == Some(split_id) {
                    this.dividers.dragging_split = None;
                    cx.notify();
                }
            }))
            .render(hit, pill);
        wrapper.child(handle).into_any_element()
    }

    fn render_dock_leaf(
        &self,
        leaf_id: DockLeafId,
        leaf_index: usize,
        tab_ids: &[u64],
        active_tab_id: u64,
        is_active_leaf: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let strip = (!(Self::tabs_in_title(cx) && self.dock.is_single_leaf())).then(|| {
            self.render_dock_tab_strip(
                leaf_id,
                leaf_index,
                tab_ids,
                active_tab_id,
                is_active_leaf,
                window,
                cx,
            )
        });
        let shown_index = self
            .tabs
            .iter()
            .position(|t| t.id == active_tab_id)
            .or_else(|| {
                tab_ids
                    .first()
                    .and_then(|&id| self.tabs.iter().position(|t| t.id == id))
            });
        let body = if let Some(tab_index) = shown_index {
            let spot = Spot {
                tab: tab_index,
                pane: 0,
            };
            self.render_page_side(leaf_index, spot, window, cx)
                .unwrap_or_else(|| self.view_at(spot).clone().into_any_element())
        } else {
            div().flex_1().min_h_0().w_full().into_any_element()
        };
        div()
            .id(("dock-leaf", leaf_id.0 as usize))
            .debug_selector(move || format!("dock-leaf-{}", leaf_id.0))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .child(record_dock_bounds(
                &self.dock_bounds,
                move |cache, bounds| {
                    cache.leaves.insert(leaf_id, bounds);
                },
            ))
            .children(strip)
            .child(div().flex_1().min_h_0().min_w_0().w_full().child(body))
            .into_any_element()
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders per-leaf docked tab strip with scroll, drop targets, and actions"
    )]
    fn render_dock_tab_strip(
        &self,
        leaf_id: DockLeafId,
        leaf_index: usize,
        tab_ids: &[u64],
        active_tab_id: u64,
        is_active_leaf: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scroll = self
            .dock_scrolls
            .borrow_mut()
            .entry(leaf_id)
            .or_default()
            .clone();
        if let Some(active_pos) = tab_ids.iter().position(|&id| id == active_tab_id) {
            let reveal = (active_tab_id, scroll.bounds().size.width);
            if self.dock_revealed.borrow().get(&leaf_id).copied() != Some(reveal) {
                if scroll.bounds_for_item(active_pos).is_some() {
                    self.dock_revealed.borrow_mut().insert(leaf_id, reveal);
                    scroll.scroll_to_item(active_pos);
                } else {
                    window.request_animation_frame();
                }
            }
        }
        let tabs: Vec<AnyElement> = tab_ids
            .iter()
            .filter_map(|&tab_id| {
                let tab_ix = self.tabs.iter().position(|t| t.id == tab_id)?;
                Some(self.render_dock_tab_item(
                    leaf_id,
                    tab_ix,
                    tab_id,
                    tab_id == active_tab_id,
                    is_active_leaf,
                    cx,
                ))
            })
            .collect();
        let add = IconButton::new(
            ("dock-leaf-new-tab", leaf_id.0 as usize),
            Icon::Plus,
            t!("sidebar.new_tab").into_owned(),
        )
        .size(IconButtonSize::Large)
        .icon_color(theme::text_muted())
        .into_div()
        .flex_none()
        .debug_selector(move || format!("dock-leaf-new-tab-{}", leaf_id.0))
        .tooltip_below(t!("sidebar.new_tab").into_owned())
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.new_tab_in_leaf(leaf_id, window, cx);
        }));
        let strip_label = self
            .tabs
            .iter()
            .position(|t| t.id == active_tab_id)
            .map_or_else(
                || t!("sidebar.tabs").into_owned(),
                |ix| {
                    let (title, _, _) = self.dock_tab_meta(ix, cx);
                    crate::a11y::item_label(&t!("sidebar.tabs"), &[title.to_string()])
                },
            );
        div()
            .id(("dock-tab-strip", leaf_id.0 as usize))
            .debug_selector(move || format!("dock-tab-strip-{}", leaf_id.0))
            .a11y(gpui::Role::TabList, strip_label)
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(theme::s_4())
            .h(theme::h_row())
            .mr(theme::paper_gap())
            .mb(Self::dock_strip_margin())
            .pl(theme::s_8())
            .pr(theme::s_4())
            .rounded(theme::r_8())
            .child(record_dock_bounds(
                &self.dock_bounds,
                move |cache, bounds| {
                    cache.strips.insert(leaf_id, bounds);
                },
            ))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                    this.activate_dock_leaf(leaf_id, window, cx);
                }),
            )
            .drag_over::<DraggedTab>(|s, _, _, _| s.bg(theme::signal_wash()))
            .on_drop(cx.listener(move |this, dragged: &DraggedTab, window, cx| {
                this.tab_drag.clear_dock();
                let from = this.tab_drag.tab.take().unwrap_or(dragged.ix);
                this.tab_drag.tabs_origin = None;
                if let Some(tab_id) = this.tabs.get(from).map(|t| t.id) {
                    let at = this.dock_strip_drop_index(leaf_id, tab_id, window.mouse_position());
                    this.move_tab_to_dock_leaf(tab_id, leaf_id, Some(at), window, cx);
                }
            }))
            .child(
                div()
                    .id(("dock-tab-scroll", leaf_id.0 as usize))
                    .debug_selector(move || format!("dock-tab-scroll-{}", leaf_id.0))
                    .flex()
                    .min_w_0()
                    .flex_shrink(1.)
                    .items_center()
                    .gap(theme::s_4())
                    .overflow_x_scroll()
                    .track_scroll(&scroll)
                    .children(tabs),
            )
            .child(add)
            .child(
                super::strip_drag_area_for(("dock-strip-drag", leaf_id.0 as usize), cx)
                    .debug_selector(move || {
                        if leaf_index == 0 {
                            "strip-drag".to_owned()
                        } else {
                            format!("dock-strip-drag-{}", leaf_id.0)
                        }
                    })
                    .flex_1()
                    .min_w(theme::s_12())
                    .h_full(),
            )
            .into_any_element()
    }

    /// Computes the target insertion index inside `leaf_id`'s tab strip for `moving_tab_id`
    /// dropped at `at` (counting other tabs whose horizontal midline is to the left of `at.x`).
    fn dock_strip_drop_index(
        &self,
        leaf_id: DockLeafId,
        moving_tab_id: u64,
        at: Point<Pixels>,
    ) -> usize {
        let Some(tab_ids) = self.dock.leaf_tabs(leaf_id) else {
            return 0;
        };
        let cache = self.dock_bounds.borrow();
        let mut slot = 0usize;
        for &tab_id in tab_ids {
            if tab_id == moving_tab_id {
                continue;
            }
            if let Some(bounds) = cache.strip_tab_bounds(tab_id) {
                if at.x > bounds.center().x {
                    slot += 1;
                }
            } else {
                slot += 1;
            }
        }
        slot
    }

    /// Live-reorders a dragged tab inside its own docked leaf tab strip once the pointer crosses
    /// another tab's midline.
    fn on_dock_tab_drag_move(
        &mut self,
        leaf_id: DockLeafId,
        over_tab_id: u64,
        e: &gpui::DragMoveEvent<DraggedTab>,
        cx: &mut Context<Self>,
    ) {
        if self.tab_drag.moved {
            return;
        }
        let Some(from_ix) = self.tab_drag.tab else {
            return;
        };
        let Some(from_tab_id) = self.tabs.get(from_ix).map(|t| t.id) else {
            return;
        };
        if from_tab_id == over_tab_id {
            return;
        }
        let p = e.event.position;
        let b = e.bounds;
        if p.y < b.top() || p.y > b.bottom() {
            return;
        }
        if self.dock.leaf_of_tab(from_tab_id) != Some(leaf_id) {
            return;
        }
        let Some(tabs) = self.dock.leaf_tabs(leaf_id) else {
            return;
        };
        let (Some(from_pos), Some(over_pos)) = (
            tabs.iter().position(|&t| t == from_tab_id),
            tabs.iter().position(|&t| t == over_tab_id),
        ) else {
            return;
        };
        if !super::tabdrag::crosses(
            from_pos,
            over_pos,
            p.x.into(),
            b.left().into(),
            b.size.width.into(),
        ) {
            return;
        }
        let from_pinned = self.tabs.get(from_ix).is_some_and(|t| t.pinned);
        let over_pinned = self
            .tabs
            .iter()
            .find(|t| t.id == over_tab_id)
            .is_some_and(|t| t.pinned);
        if from_pinned && !over_pinned {
            self.tabs[from_ix].pinned = false;
            self.tabs[from_ix].name = None;
        }
        let target_pos = if !from_pinned && over_pinned {
            tabs.iter()
                .filter(|&&id| {
                    self.tabs
                        .iter()
                        .find(|t| t.id == id)
                        .is_some_and(|t| t.pinned)
                })
                .count()
        } else {
            over_pos
        };
        if self
            .dock
            .move_tab_to_leaf(from_tab_id, leaf_id, Some(target_pos))
        {
            self.tab_drag.moved = true;
            self.sync_tabs_from_dock();
            self.tab_drag.tab = self.tabs.iter().position(|t| t.id == from_tab_id);
            cx.notify();
        }
    }

    fn dock_tab_meta(
        &self,
        index: usize,
        cx: &Context<Self>,
    ) -> (SharedString, Option<Icon>, Option<sidebar::Root>) {
        let tab = &self.tabs[index];
        let view = tab.view();
        let view_id = view.entity_id();
        let page_icon = self.page_icon(view_id);
        let title: SharedString = self
            .page_title(view_id)
            .map(|(title, _)| SharedString::from(title))
            .or_else(|| {
                tab.name
                    .as_ref()
                    .filter(|_| tab.pinned)
                    .cloned()
                    .map(SharedString::from)
            })
            .unwrap_or_else(|| view.read(cx).tab_title());
        let root = {
            let explorer = view.read(cx);
            explorer
                .display_path()
                .and_then(|p| sidebar::Root::of(p, &explorer.places, &explorer.known))
        };
        (title, page_icon, root)
    }

    fn dock_tab_pin_el(id: u64, cx: &mut Context<Self>) -> AnyElement {
        IconButton::new(
            ("dock-tab-pin", id as usize),
            Icon::Pin,
            t!("sidebar.unpin_tab").into_owned(),
        )
        .size(IconButtonSize::Small)
        .icon_color(theme::text_subtle())
        .tooltip(crate::workspace::tooltip(
            t!("sidebar.unpin_tab").to_string(),
        ))
        .into_div()
        .flex_none()
        .debug_selector(move || format!("dock-tab-pin-{id}"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                this.toggle_pin(ix, cx);
            }
        }))
        .into_any_element()
    }

    fn dock_tab_close_el(id: u64, cx: &mut Context<Self>) -> AnyElement {
        IconButton::new(
            ("dock-tab-close", id as usize),
            Icon::Close,
            t!("sidebar.close_tab").into_owned(),
        )
        .size(IconButtonSize::Small)
        .icon_color(theme::text_subtle())
        .tooltip(crate::workspace::tooltip(
            t!("sidebar.close_tab").to_string(),
        ))
        .into_div()
        .flex_none()
        .debug_selector(move || format!("dock-tab-close-{id}"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.close_tab_by_id(id, window, cx);
        }))
        .into_any_element()
    }

    fn attach_dock_tab_interactions(
        el: gpui::Stateful<gpui::Div>,
        leaf_id: DockLeafId,
        index: usize,
        id: u64,
        dragged: DraggedTab,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let ws = cx.entity().downgrade();
        el.on_drag_move(
            cx.listener(move |this, e: &gpui::DragMoveEvent<DraggedTab>, _, cx| {
                this.on_dock_tab_drag_move(leaf_id, id, e, cx);
            }),
        )
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                this.tab_clicked(ix, None, e.click_count(), window, cx);
            }
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.close_tab_by_id(id, window, cx);
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                if let Some(ix) = this.tabs.iter().position(|t| t.id == id) {
                    let items = this.tab_menu(ix, cx);
                    this.open_sidebar_menu(e.position, items, cx);
                }
            }),
        )
        .on_drag(dragged, move |dragged, grab, _, cx| {
            let _ = ws.update(cx, |ws, cx| {
                ws.note_tabs_origin();
                ws.tab_drag.tab = Some(index);
                if let Some(tab) = ws.tabs.get(index) {
                    ws.tab_drag.tabs.lift(tab.id, grab);
                }
                cx.notify();
            });
            cx.new(|_| dragged.clone())
        })
    }

    #[expect(
        clippy::too_many_lines,
        reason = "renders a single docked tab item with drag, rename, pin, and close"
    )]
    fn render_dock_tab_item(
        &self,
        leaf_id: DockLeafId,
        index: usize,
        id: u64,
        is_leaf_active: bool,
        is_active_leaf: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pinned = self.tabs[index].pinned;
        let (title, page_icon, root) = self.dock_tab_meta(index, cx);
        let tip = self.tab_hover_text(index, cx);
        let description = self.tab_aria_description(index, cx);
        let icon = sidebar::page_or_root(page_icon, root.as_ref());
        let pin = pinned.then(|| Self::dock_tab_pin_el(id, cx));
        let close = Self::dock_tab_close_el(id, cx);
        let flash = self.tab_flash(index);
        let place = self.sidebar.read(cx).tab_drop_place(index, "dock");
        let title_el = match self.sidebar.read(cx).tab_rename_input(id) {
            Some(input) => crate::place_names::rename_box(input),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(title.clone())
                .into_any_element(),
        };
        let dragged = DraggedTab {
            ix: index,
            title: title.clone(),
            page: page_icon,
            root,
        };
        let tab = div()
            .id(("dock-tab", id as usize))
            .debug_selector(move || format!("dock-tab-{id}"))
            .a11y(gpui::Role::Tab, title)
            .aria_selected(is_leaf_active)
            .when_some(
                description,
                gpui::StatefulInteractiveElement::aria_description,
            )
            .when_some(tip, |d, tip| d.tooltip(crate::workspace::tooltip(tip)))
            .relative()
            .flex()
            .items_center()
            .gap(theme::s_4())
            .h(theme::h_row())
            .pl(theme::s_8())
            .pr(theme::s_6())
            .w(theme::scaled_px(200.))
            .min_w(Self::dock_tab_min_w(pinned))
            .flex_shrink(1.)
            .rounded(theme::r_8())
            .cursor_pointer()
            .text_size(if pinned {
                theme::fs_13()
            } else {
                theme::fs_14()
            })
            .child(record_dock_bounds(
                &self.dock_bounds,
                move |cache, bounds| {
                    cache.strip_tabs.insert(id, (leaf_id, bounds));
                },
            ))
            .when(is_leaf_active && is_active_leaf, |d| {
                d.bg(theme::here_fill())
                    .border_1()
                    .border_color(theme::here_line())
                    .text_color(theme::text())
            })
            .when(is_leaf_active && !is_active_leaf, |d| {
                d.bg(theme::wash_strong()).text_color(theme::text())
            })
            .when_some(flash, |d, serial| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(theme::r_8())
                        .with_animation(
                            ("dock-tab-flash", serial as usize),
                            gpui::Animation::new(crate::motion::FLASH),
                            |el, t| el.bg(theme::blend(theme::signal_wash(), theme::clear(), t)),
                        ),
                )
            })
            .when(!is_leaf_active, |d| {
                d.text_color(theme::text_muted())
                    .hover(|s| s.bg(theme::wash()).text_color(theme::text()))
            })
            .children(place.spring_bar(cx))
            .drop_target(place);
        Self::attach_dock_tab_interactions(tab, leaf_id, index, id, dragged, cx)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .items_center()
                    .gap(theme::s_8())
                    .child(
                        div()
                            .flex_none()
                            .debug_selector(move || format!("dock-tab-icon-{id}"))
                            .child(icon),
                    )
                    .child(title_el),
            )
            .children(pin)
            .child(close)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_leaf_and_two_pane_splits() {
        let mut tree = DockTree::new_single(vec![10, 20], 10);
        let root_leaf = tree.active_leaf;
        assert!(tree.is_single_leaf());
        assert_eq!(tree.leaf_count(), 1);
        assert_eq!(tree.active_tab(), Some(10));

        // Self-docking a sole tab is a no-op; here root has 2 tabs so splitting 20 right works.
        let right = tree
            .split_leaf(root_leaf, DockZone::Right, 20)
            .expect("split right");
        assert!(!tree.is_single_leaf());
        assert_eq!(tree.leaf_count(), 2);
        assert_eq!(tree.leaves(), vec![root_leaf, right]);
        assert_eq!(tree.leaf_tabs(root_leaf), Some(&[10][..]));
        assert_eq!(tree.leaf_tabs(right), Some(&[20][..]));
        assert_eq!(tree.active_leaf, right);
        assert_eq!(tree.active_tab(), Some(20));

        // Self-docking a leaf's sole tab onto itself in any zone is a no-op.
        for zone in [
            DockZone::Center,
            DockZone::Left,
            DockZone::Right,
            DockZone::Top,
            DockZone::Bottom,
        ] {
            assert_eq!(tree.split_leaf(right, zone, 20), None);
        }
    }

    #[test]
    fn l_shape_and_2x2_grid_reading_order() {
        // Start with 10 on left, split 20 to right.
        let mut tree = DockTree::new_single(vec![10], 10);
        let tl = tree.active_leaf;
        let tr = tree.split_leaf(tl, DockZone::Right, 20).expect("right");
        // Split left leaf vertically to form an L-shape (top-left, bottom-left, right).
        let bl = tree.split_leaf(tl, DockZone::Bottom, 30).expect("bottom");
        assert_eq!(tree.leaf_count(), 3);
        assert_eq!(tree.leaves(), vec![tl, bl, tr]);

        // Split right leaf vertically to complete a 2x2 grid.
        let br = tree.split_leaf(tr, DockZone::Bottom, 40).expect("br");
        assert_eq!(tree.leaf_count(), 4);
        assert_eq!(tree.leaves(), vec![tl, bl, tr, br]);

        // Leaf cycling wraps cleanly both forward and backward.
        assert_eq!(tree.next_leaf(tl, true), bl);
        assert_eq!(tree.next_leaf(bl, true), tr);
        assert_eq!(tree.next_leaf(tr, true), br);
        assert_eq!(tree.next_leaf(br, true), tl);
        assert_eq!(tree.next_leaf(tl, false), br);
    }

    #[test]
    fn deep_mixed_axis_nesting_and_root_split() {
        let mut tree = DockTree::new_single(vec![1], 1);
        // Root split with the sole tab is a no-op.
        assert_eq!(tree.split_root(DockZone::Left, 1), None);

        let a = tree.active_leaf;
        let b = tree.split_leaf(a, DockZone::Right, 2).expect("b");
        let c = tree.split_leaf(b, DockZone::Top, 3).expect("c");
        let d = tree.split_leaf(c, DockZone::Left, 4).expect("d");
        let outer = tree.split_root(DockZone::Bottom, 5).expect("outer bottom");

        assert_eq!(tree.leaf_count(), 5);
        // Reading order: a, (d, c), b, then outer bottom.
        assert_eq!(tree.leaves(), vec![a, d, c, b, outer]);
        assert_eq!(tree.active_leaf, outer);
    }

    #[test]
    fn center_merge_and_move_tab_collapses_empty_leaf() {
        let mut tree = DockTree::new_single(vec![1], 1);
        let left = tree.active_leaf;
        let right = tree.split_leaf(left, DockZone::Right, 2).expect("right");
        let bottom = tree.split_leaf(right, DockZone::Bottom, 3).expect("bottom");
        assert_eq!(tree.leaf_count(), 3);

        // Merging bottom's sole tab into left's Center collapses bottom.
        assert_eq!(tree.split_leaf(left, DockZone::Center, 3), Some(left));
        assert_eq!(tree.leaf_count(), 2);
        assert_eq!(tree.leaf_tabs(left), Some(&[1, 3][..]));
        assert_eq!(tree.active_tab_of(left), Some(3));
        assert_eq!(tree.active_leaf, left);
        assert_eq!(tree.leaf(bottom), None);

        // Reordering within left keeps 2 leaves.
        assert!(tree.move_tab_to_leaf(3, left, Some(0)));
        assert_eq!(tree.leaf_tabs(left), Some(&[3, 1][..]));
    }

    #[test]
    fn remove_tab_selects_adjacent_and_collapses_to_single_leaf() {
        let mut tree = DockTree::new_single(vec![1, 2, 3], 2);
        let left = tree.active_leaf;
        let right = tree.split_leaf(left, DockZone::Right, 4).expect("right");
        assert_eq!(tree.active_leaf, right);

        // Removing active tab 2 from left switches left's active to adjacent tab 3.
        assert!(tree.remove_tab(2));
        assert_eq!(tree.leaf_tabs(left), Some(&[1, 3][..]));
        assert_eq!(tree.active_tab_of(left), Some(3));

        // Removing sole tab 4 from active right leaf collapses right and focuses left.
        assert!(tree.remove_tab(4));
        assert!(tree.is_single_leaf());
        assert_eq!(tree.active_leaf, left);
        assert_eq!(tree.active_tab(), Some(3));
    }

    #[test]
    fn ratio_clamping_and_sanitize() {
        let mut tree = DockTree::new_single(vec![1, 2], 1);
        let left = tree.active_leaf;
        let right = tree.split_leaf(left, DockZone::Right, 2).expect("right");
        let DockNode::Split { id: split_id, .. } = tree.root else {
            panic!("expected root split");
        };

        assert!(tree.set_ratio(split_id, 0.01));
        assert_eq!(tree.split_ratio(split_id), Some(DOCK_RATIO_MIN));
        assert!(tree.set_ratio(split_id, 0.99));
        assert_eq!(tree.split_ratio(split_id), Some(DOCK_RATIO_MAX));
        assert!(!tree.set_ratio(split_id, f32::NAN));
        assert_eq!(tree.split_ratio(split_id), Some(DOCK_RATIO_MAX));

        // Clamp against narrow and zero extents never panics or exceeds 0.5..=0.5.
        assert_eq!(clamp_split_ratio(DockAxis::Horizontal, px(0.), 0.25), 0.25);
        assert_eq!(clamp_split_ratio(DockAxis::Horizontal, px(200.), 0.15), 0.5);
        assert_eq!(clamp_split_ratio(DockAxis::Vertical, px(100.), 0.85), 0.5);

        // Sanitize drops missing tab 2 (collapsing right) and appends orphan tab 99 to active_leaf.
        tree.sanitize(&[1, 99]);
        assert!(tree.is_single_leaf());
        assert_eq!(tree.leaf(right), None);
        assert_eq!(tree.leaf_tabs(left), Some(&[1, 99][..]));
        assert_eq!(tree.active_tab(), Some(1));
    }

    #[test]
    fn session_round_trip_preserves_nested_tree() {
        let mut tree = DockTree::new_single(vec![100, 101], 101);
        let tl = tree.active_leaf;
        let tr = tree.split_leaf(tl, DockZone::Right, 200).expect("tr");
        let bl = tree.split_leaf(tl, DockZone::Bottom, 300).expect("bl");
        let _br = tree.split_leaf(tr, DockZone::Bottom, 400).expect("br");
        tree.set_active_leaf(bl);
        if let DockNode::Split { id, .. } = tree.root {
            tree.set_ratio(id, 0.35);
        }

        let kept = vec![100, 101, 200, 300, 400];
        let saved = tree.to_session(&kept, false).expect("session dock");
        assert_eq!(saved.active_leaf, 1); // bl is 2nd in reading order [tl, bl, tr, br]

        let restored_ids: Vec<Option<u64>> = vec![Some(10), Some(11), Some(20), Some(30), Some(40)];
        let restored = DockTree::from_session(&saved, &restored_ids).expect("restored");
        assert_eq!(restored.leaf_count(), 4);
        assert_eq!(restored.active_tab(), Some(30));
        let restored_leaves = restored.leaves();
        assert_eq!(restored.leaf_tabs(restored_leaves[0]), Some(&[10, 11][..]));
        assert_eq!(restored.active_tab_of(restored_leaves[0]), Some(11));
        if let DockNode::Split { ratio, axis, .. } = restored.root {
            assert_eq!(axis, DockAxis::Horizontal);
            assert!((ratio - 0.35).abs() < 1e-5);
        } else {
            panic!("expected root split");
        }
    }

    #[test]
    fn geometric_focus_l_shape_and_midpoint_tie_breaking() {
        // L-shape: TL (0,0)-(500,500), BL (0,500)-(500,1000), Right (500,0)-(1000,1000).
        let tl = FocusRect::new(0., 0., 500., 500.);
        let bl = FocusRect::new(0., 500., 500., 1000.);
        let right = FocusRect::new(500., 0., 1000., 1000.);

        assert_eq!(
            geometric_focus_target_index(tl, &[bl, right], FocusDirection::Down),
            Some(0)
        );
        assert_eq!(
            geometric_focus_target_index(tl, &[bl, right], FocusDirection::Right),
            Some(1)
        );
        assert_eq!(
            geometric_focus_target_index(tl, &[bl, right], FocusDirection::Left),
            None
        );
        assert_eq!(
            geometric_focus_target_index(tl, &[bl, right], FocusDirection::Up),
            None
        );

        assert_eq!(
            geometric_focus_target_index(bl, &[tl, right], FocusDirection::Up),
            Some(0)
        );
        assert_eq!(
            geometric_focus_target_index(bl, &[tl, right], FocusDirection::Right),
            Some(1)
        );
        assert_eq!(
            geometric_focus_target_index(bl, &[tl, right], FocusDirection::Down),
            None
        );

        // From Right going Left: midpoint (500, 500) touches both TL and BL equally; tie-breaks
        // deterministically by input order (index 0).
        assert_eq!(
            geometric_focus_target_index(right, &[tl, bl], FocusDirection::Left),
            Some(0)
        );
        assert_eq!(
            geometric_focus_target_index(right, &[bl, tl], FocusDirection::Left),
            Some(0)
        );
        assert_eq!(
            geometric_focus_target_index(right, &[tl, bl], FocusDirection::Right),
            None
        );

        // Asymmetric left split (30/70): Right's midpoint y=500 lies strictly inside BL (300..1000),
        // so Right -> Left must pick BL over TL regardless of input order.
        let tl_small = FocusRect::new(0., 0., 500., 300.);
        let bl_tall = FocusRect::new(0., 300., 500., 1000.);
        assert_eq!(
            geometric_focus_target_index(right, &[tl_small, bl_tall], FocusDirection::Left),
            Some(1)
        );
    }

    #[test]
    fn geometric_focus_2x2_grid_and_nested_splits() {
        let tl = FocusRect::new(0., 0., 500., 500.);
        let tr = FocusRect::new(500., 0., 1000., 500.);
        let bl = FocusRect::new(0., 500., 500., 1000.);
        let br = FocusRect::new(500., 500., 1000., 1000.);

        assert_eq!(
            geometric_focus_target_index(tl, &[tr, bl, br], FocusDirection::Right),
            Some(0)
        );
        assert_eq!(
            geometric_focus_target_index(tl, &[tr, bl, br], FocusDirection::Down),
            Some(1)
        );
        assert_eq!(
            geometric_focus_target_index(br, &[tl, tr, bl], FocusDirection::Up),
            Some(1)
        );
        assert_eq!(
            geometric_focus_target_index(br, &[tl, tr, bl], FocusDirection::Left),
            Some(2)
        );
        assert_eq!(
            geometric_focus_target_index(br, &[tl, tr, bl], FocusDirection::Right),
            None
        );
        assert_eq!(
            geometric_focus_target_index(br, &[tl, tr, bl], FocusDirection::Down),
            None
        );

        // Nested splits via `DockTree::layout_rects` (3 columns where middle column is split
        // vertically): moving right from left pane targets the nearest middle pane; moving right
        // from top-middle reaches the far-right column cleanly.
        let mut tree = DockTree::new_single(vec![1], 1);
        let left = tree.active_leaf;
        let mid_top = tree.split_leaf(left, DockZone::Right, 2).expect("mid");
        let far_right = tree.split_leaf(mid_top, DockZone::Right, 3).expect("far");
        let mid_bot = tree.split_leaf(mid_top, DockZone::Bottom, 4).expect("bot");
        let rects = tree.layout_rects(FocusRect::new(0., 0., 1000., 1000.));
        assert_eq!(rects.len(), 4);

        let rect_of = |leaf| rects.iter().find(|&&(id, _)| id == leaf).unwrap().1;
        let others = |skip| -> (Vec<DockLeafId>, Vec<FocusRect>) {
            rects.iter().filter(|&&(id, _)| id != skip).copied().unzip()
        };

        let (ids, cands) = others(mid_top);
        let target = geometric_focus_target_index(rect_of(mid_top), &cands, FocusDirection::Right)
            .map(|i| ids[i]);
        assert_eq!(target, Some(far_right));

        let (ids, cands) = others(mid_top);
        let target = geometric_focus_target_index(rect_of(mid_top), &cands, FocusDirection::Down)
            .map(|i| ids[i]);
        assert_eq!(target, Some(mid_bot));

        let (ids, cands) = others(mid_bot);
        let target = geometric_focus_target_index(rect_of(mid_bot), &cands, FocusDirection::Left)
            .map(|i| ids[i]);
        assert_eq!(target, Some(left));

        // 0.75 px overlap tolerance (splitter/subpixel rounding) still accepts adjacent candidate.
        let origin = FocusRect::new(0., 0., 500.5, 500.);
        let slightly_overlapping = FocusRect::new(499.75, 0., 1000., 500.);
        assert_eq!(
            geometric_focus_target_index(origin, &[slightly_overlapping], FocusDirection::Right),
            Some(0)
        );
    }

    #[test]
    fn strip_tab_at_ignores_clipped_offscreen_tabs_outside_owning_strip() {
        let left_leaf = DockLeafId(1);
        let right_leaf = DockLeafId(2);
        let mut cache = DockBoundsCache {
            area: Some(Bounds::new(
                gpui::point(px(0.), px(0.)),
                gpui::size(px(1000.), px(600.)),
            )),
            ..Default::default()
        };
        // Left leaf strip spans x: 0..400, y: 0..32.
        cache.strips.insert(
            left_leaf,
            Bounds::new(gpui::point(px(0.), px(0.)), gpui::size(px(400.), px(32.))),
        );
        // Right leaf strip spans x: 420..1000, y: 0..32 (e.g. L-shape sibling pane).
        cache.strips.insert(
            right_leaf,
            Bounds::new(gpui::point(px(420.), px(0.)), gpui::size(px(580.), px(32.))),
        );
        // Visible tab 10 inside left strip.
        let visible_tab = Bounds::new(gpui::point(px(10.), px(0.)), gpui::size(px(150.), px(32.)));
        cache.strip_tabs.insert(10, (left_leaf, visible_tab));
        // Horizontally scrolled off-screen tab 11 from left leaf whose unscrolled bounds extend
        // across x: 450..650 (overlapping right leaf's area).
        let offscreen_tab =
            Bounds::new(gpui::point(px(450.), px(0.)), gpui::size(px(200.), px(32.)));
        cache.strip_tabs.insert(11, (left_leaf, offscreen_tab));

        // Inside the visible tab AND inside its owning strip: matches.
        assert_eq!(
            cache.strip_tab_at(gpui::point(px(50.), px(16.))),
            Some((10, visible_tab))
        );
        // Over the off-screen scrolled tab's layout bounds (outside left strip): ignored!
        assert_eq!(cache.strip_tab_at(gpui::point(px(500.), px(16.))), None);
    }
}

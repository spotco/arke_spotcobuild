// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! File Pilot-style drag-to-dock overlay: pure hit-testing geometry, drop-zone compass,
//! outer-edge dock paddles, and live translucent landing preview.
//!
//! - Activates only while an eligible tab is dragged over the pane content area (never over
//!   tab strips, the pin drop zone, or outside the window where `tabghost`/`tabmove` handle
//!   tear-off).
//! - Works uniformly across single-pane mode, legacy 2-pane mode, and arbitrary recursive
//!   [`DockTree`](super::dock::DockTree) layouts (2, 3, 4+ panes, mixed axes).
//! - Pure geometry functions ([`hit_test_dock_target`], [`preview_bounds`], [`CompassGeometry`],
//!   [`OuterPaddles`]) drive both hit-testing and painting so pointer targets and visuals stay
//!   pixel-aligned with zero flicker.

use gpui::{
    AnyElement, App, Bounds, Context, Pixels, Point, Window, div, point, prelude::*, px, size,
};
use rust_i18n::t;

use super::dock::{DockBoundsCache, DockLeafId, DockZone};
use super::{DraggedTab, Tab, Workspace};
use crate::theme;

/// Fractional thickness of a leaf pane's direct edge-docking bands (outer 26% per edge, leaving
/// the central 48% for center-merge / compass targeting).
const LEAF_EDGE_FRACTION: f32 = 0.26;
/// Maximum fractional share of the outer pane area that outer-edge bands may claim in tiny windows.
const OUTER_EDGE_MAX_FRACTION: f32 = 0.15;
/// Preview share for outer-edge docking when wrapping an existing multi-pane tree.
const OUTER_PREVIEW_FRACTION: f32 = 0.35;
/// Preview share for splitting a single pane.
const SINGLE_PREVIEW_FRACTION: f32 = 0.5;

/// Target for dropping a dragged tab onto the workspace dock overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DockDropTarget {
    /// Dock onto a specific leaf pane (`Center` = merge into its tab strip;
    /// `Left`/`Right`/`Top`/`Bottom` = split that leaf).
    Leaf { leaf: DockLeafId, zone: DockZone },
    /// Single-pane or legacy 2-pane window promoted on drop, or full-width/full-height outer
    /// edge docking around an existing multi-pane tree (`Left`/`Right`/`Top`/`Bottom`).
    Root { zone: DockZone },
}

/// Snapshot of the dragged tab's ownership used by pure hit-testing and eligibility checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DockDragContext {
    /// Leaf currently owning the dragged tab (`None` outside recursive `DockTree` mode).
    pub(crate) source_leaf: Option<DockLeafId>,
    /// Number of tabs inside `source_leaf` (`0` outside recursive `DockTree` mode).
    pub(crate) source_leaf_tab_count: usize,
    /// Number of leaves in the current `DockTree` (`0` in single-pane or legacy 2-pane mode).
    pub(crate) leaf_count: usize,
}

impl DockDragContext {
    /// Whether `zone` is a valid, non-no-op dock action on `leaf`.
    ///
    /// - Never offers `Center` on the dragged tab's own leaf (tab reordering happens on its strip).
    /// - Never splits a leaf with its own sole tab (no-op self-dock).
    /// - Splitting a multi-tab leaf (`source_leaf_tab_count >= 2`) along any edge is allowed.
    /// - Docking onto a different leaf allows all 5 zones.
    pub(crate) fn allows_leaf_zone(self, leaf: DockLeafId, zone: DockZone) -> bool {
        if self.source_leaf == Some(leaf) {
            match zone {
                DockZone::Center => false,
                DockZone::Left | DockZone::Right | DockZone::Top | DockZone::Bottom => {
                    self.source_leaf_tab_count >= 2
                }
            }
        } else {
            true
        }
    }

    /// Whether any directional or center zone is allowed on `leaf`.
    pub(crate) fn allows_any_leaf_zone(self, leaf: DockLeafId) -> bool {
        self.source_leaf != Some(leaf) || self.source_leaf_tab_count >= 2
    }

    /// Whether `zone` is a valid root / outer-edge dock action.
    pub(crate) const fn allows_root_zone(zone: DockZone) -> bool {
        matches!(
            zone,
            DockZone::Left | DockZone::Right | DockZone::Top | DockZone::Bottom
        )
    }
}

/// Thickness of the outer window-edge docking band along `cache.area()`.
pub(crate) fn outer_edge_band() -> Pixels {
    theme::scaled_px(28.)
}

/// Width and height of each square cell in the drop-zone compass.
fn compass_cell_size() -> Pixels {
    theme::scaled_px(32.)
}

/// Gap between adjacent cells in the 3x3 compass cross.
fn compass_gap() -> Pixels {
    theme::s_4()
}

/// Inner padding around the 3x3 compass cross container.
fn compass_pad() -> Pixels {
    theme::s_6()
}

/// Exact window-coordinate bounds of the 5-zone compass cluster centered in a pane.
#[derive(Clone, Copy, Debug)]
pub(crate) struct CompassGeometry {
    pub(crate) cluster: Bounds<Pixels>,
    pub(crate) center: Bounds<Pixels>,
    pub(crate) left: Bounds<Pixels>,
    pub(crate) right: Bounds<Pixels>,
    pub(crate) top: Bounds<Pixels>,
    pub(crate) bottom: Bounds<Pixels>,
}

impl CompassGeometry {
    /// Computes the centered compass bounds inside `pane`, returning `None` if `pane` is too small
    /// to display the compass cleanly.
    pub(crate) fn in_bounds(pane: Bounds<Pixels>) -> Option<Self> {
        let cell = compass_cell_size();
        let gap = compass_gap();
        let pad = compass_pad();
        let side = cell * 3. + gap * 2. + pad * 2.;
        if pane.size.width < side || pane.size.height < side {
            return None;
        }
        let origin = point(
            pane.left() + (pane.size.width - side) / 2.,
            pane.top() + (pane.size.height - side) / 2.,
        );
        let step = cell + gap;
        let cell_at = |col: f32, row: f32| {
            Bounds::new(
                point(origin.x + pad + step * col, origin.y + pad + step * row),
                size(cell, cell),
            )
        };
        Some(Self {
            cluster: Bounds::new(origin, size(side, side)),
            top: cell_at(1., 0.),
            left: cell_at(0., 1.),
            center: cell_at(1., 1.),
            right: cell_at(2., 1.),
            bottom: cell_at(1., 2.),
        })
    }

    /// Returns the compass zone directly under `pos`, if any.
    pub(crate) fn zone_at(&self, pos: Point<Pixels>) -> Option<DockZone> {
        if !self.cluster.contains(&pos) {
            return None;
        }
        for (zone, rect) in [
            (DockZone::Center, self.center),
            (DockZone::Left, self.left),
            (DockZone::Right, self.right),
            (DockZone::Top, self.top),
            (DockZone::Bottom, self.bottom),
        ] {
            if rect.contains(&pos) {
                return Some(zone);
            }
        }
        None
    }
}

/// Exact window-coordinate bounds of the 4 outer-edge docking paddles along `cache.area()`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OuterPaddles {
    pub(crate) left: Bounds<Pixels>,
    pub(crate) right: Bounds<Pixels>,
    pub(crate) top: Bounds<Pixels>,
    pub(crate) bottom: Bounds<Pixels>,
}

impl OuterPaddles {
    /// Computes the 4 outer-edge paddle rectangles inset from `area`.
    /// The top paddle sits close to the very top edge so a top-row pane's tab strip stays easy to
    /// drop onto without colliding with full-width top docking.
    pub(crate) fn in_area(area: Bounds<Pixels>) -> Option<Self> {
        let short = theme::scaled_px(26.);
        let top_short = theme::scaled_px(16.);
        let long = theme::scaled_px(44.);
        let inset = theme::s_8();
        if area.size.width < short * 3. || area.size.height < short * 3. {
            return None;
        }
        let cx = area.left() + (area.size.width - long) / 2.;
        let cy = area.top() + (area.size.height - long) / 2.;
        Some(Self {
            left: Bounds::new(point(area.left() + inset, cy), size(short, long)),
            right: Bounds::new(point(area.right() - inset - short, cy), size(short, long)),
            top: Bounds::new(point(cx, area.top() + theme::s_2()), size(long, top_short)),
            bottom: Bounds::new(point(cx, area.bottom() - inset - short), size(long, short)),
        })
    }

    /// Returns the outer-edge zone directly under `pos`, if any.
    pub(crate) fn zone_at(&self, pos: Point<Pixels>) -> Option<DockZone> {
        for (zone, rect) in [
            (DockZone::Left, self.left),
            (DockZone::Right, self.right),
            (DockZone::Top, self.top),
            (DockZone::Bottom, self.bottom),
        ] {
            if rect.contains(&pos) {
                return Some(zone);
            }
        }
        None
    }
}

/// Picks the closest edge zone within `edge_fraction` of `bounds`, or `DockZone::Center` in the
/// interior. Corner tie-breaking compares normalized distances to all four edges cleanly.
fn edge_or_center_zone(pos: Point<Pixels>, bounds: Bounds<Pixels>, edge_fraction: f32) -> DockZone {
    let w = bounds.size.width;
    let h = bounds.size.height;
    if w <= px(0.) || h <= px(0.) {
        return DockZone::Center;
    }
    let nx = ((pos.x - bounds.left()) / w).clamp(0., 1.);
    let ny = ((pos.y - bounds.top()) / h).clamp(0., 1.);
    let distances = [
        (nx, DockZone::Left),
        (1. - nx, DockZone::Right),
        (ny, DockZone::Top),
        (1. - ny, DockZone::Bottom),
    ];
    let (min_dist, nearest) = distances
        .into_iter()
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .unwrap_or((1., DockZone::Center));
    if min_dist <= edge_fraction {
        nearest
    } else {
        DockZone::Center
    }
}

/// Checks if `pos` lies within the thin outer-edge band of `area` for full-window outer docking.
fn outer_edge_band_zone(pos: Point<Pixels>, area: Bounds<Pixels>) -> Option<DockZone> {
    let w = area.size.width;
    let h = area.size.height;
    if w <= px(0.) || h <= px(0.) {
        return None;
    }
    let band_x = outer_edge_band().min(w * OUTER_EDGE_MAX_FRACTION);
    let band_y = outer_edge_band().min(h * OUTER_EDGE_MAX_FRACTION);
    let dl = pos.x - area.left();
    let dr = area.right() - pos.x;
    let dt = pos.y - area.top();
    let db = area.bottom() - pos.y;
    let mut best: Option<(f32, DockZone)> = None;
    for (dist, band, zone) in [
        (dl, band_x, DockZone::Left),
        (dr, band_x, DockZone::Right),
        (dt, band_y, DockZone::Top),
        (db, band_y, DockZone::Bottom),
    ] {
        if band > px(0.) && dist >= px(0.) && dist <= band {
            let norm = dist / band;
            if best.is_none_or(|(best_norm, _)| norm < best_norm) {
                best = Some((norm, zone));
            }
        }
    }
    best.map(|(_, zone)| zone)
}

/// Pure hit-test resolving the pointer position `pos` (window coordinates) against `cache` and
/// `ctx` into a [`DockDropTarget`].
///
/// Priority order:
/// 1. Outside `cache.area()` -> `None`.
/// 2. Over a docked tab item -> `None` (never blocks per-pane tab strip reordering).
/// 3. In multi-pane `DockTree` mode (`ctx.leaf_count >= 2`):
///    - Explicit outer-edge paddles -> `Root { zone }`.
///    - Over a docked leaf's tab strip -> `None` (lets tab strip drop handle it).
///    - Outer window edge band (`~28px`) -> `Root { zone }`.
///    - Hovered leaf pane: compass cells take precedence, then direct 26% edge bands / 48% center.
/// 4. In single-pane or legacy 2-pane mode (`ctx.leaf_count < 2`):
///    - Compass directional cells take precedence, then direct 26% edge bands -> `Root { zone }`.
pub(crate) fn hit_test_dock_target(
    pos: Point<Pixels>,
    cache: &DockBoundsCache,
    ctx: DockDragContext,
) -> Option<DockDropTarget> {
    let area = cache.area()?;
    if !area.contains(&pos) {
        return None;
    }
    if cache.strip_tab_at(pos).is_some() {
        return None;
    }
    if ctx.leaf_count >= 2 {
        let over_strip = cache.strip_at(pos).is_some();
        let top_edge_sliver = pos.y <= area.top() + theme::scaled_px(10.);
        if let Some(paddles) = OuterPaddles::in_area(area)
            && let Some(zone) = paddles.zone_at(pos)
            && DockDragContext::allows_root_zone(zone)
            && (!over_strip || (zone == DockZone::Top && top_edge_sliver))
        {
            return Some(DockDropTarget::Root { zone });
        }
        if over_strip {
            return None;
        }
        if let Some(zone) = outer_edge_band_zone(pos, area)
            && DockDragContext::allows_root_zone(zone)
        {
            return Some(DockDropTarget::Root { zone });
        }
        let (leaf, leaf_bounds) = cache.leaf_at(pos)?;
        let content = cache.leaf_content_bounds(leaf).unwrap_or(leaf_bounds);
        if let Some(compass) = CompassGeometry::in_bounds(content)
            && let Some(zone) = compass.zone_at(pos)
        {
            return ctx
                .allows_leaf_zone(leaf, zone)
                .then_some(DockDropTarget::Leaf { leaf, zone });
        }
        let zone = edge_or_center_zone(pos, content, LEAF_EDGE_FRACTION);
        return ctx
            .allows_leaf_zone(leaf, zone)
            .then_some(DockDropTarget::Leaf { leaf, zone });
    }
    // Single-pane or legacy 2-pane mode: promote on drop along the chosen root edge.
    if let Some(compass) = CompassGeometry::in_bounds(area)
        && let Some(zone) = compass.zone_at(pos)
    {
        return DockDragContext::allows_root_zone(zone).then_some(DockDropTarget::Root { zone });
    }
    let zone = edge_or_center_zone(pos, area, LEAF_EDGE_FRACTION);
    DockDragContext::allows_root_zone(zone).then_some(DockDropTarget::Root { zone })
}

/// Insets `bounds` evenly on all four sides while guaranteeing positive dimensions.
fn inset_bounds(bounds: Bounds<Pixels>, inset: Pixels) -> Bounds<Pixels> {
    let dx = inset.min((bounds.size.width / 2. - px(1.)).max(px(0.)));
    let dy = inset.min((bounds.size.height / 2. - px(1.)).max(px(0.)));
    Bounds::new(
        point(bounds.left() + dx, bounds.top() + dy),
        size(
            (bounds.size.width - dx * 2.).max(px(1.)),
            (bounds.size.height - dy * 2.).max(px(1.)),
        ),
    )
}

/// Computes the window-coordinate landing preview rectangle for `target`.
///
/// - Leaf `Center` -> full bounds of that leaf (inset by `s_4()`).
/// - Leaf `Left`/`Right`/`Top`/`Bottom` -> matching half of that leaf (inset by `s_4()`).
/// - Root `Left`/`Right`/`Top`/`Bottom` -> outer 50% strip in single-pane mode, or 35% strip
///   when wrapping an existing 2+ pane tree so the preview clearly signals full-height/full-width
///   outer docking.
pub(crate) fn preview_bounds(
    target: DockDropTarget,
    cache: &DockBoundsCache,
    leaf_count: usize,
) -> Option<Bounds<Pixels>> {
    let inset = theme::s_4();
    let raw = match target {
        DockDropTarget::Leaf { leaf, zone } => {
            let b = cache.leaf_bounds(leaf)?;
            let half_w = b.size.width / 2.;
            let half_h = b.size.height / 2.;
            match zone {
                DockZone::Center => b,
                DockZone::Left => Bounds::new(b.origin, size(half_w, b.size.height)),
                DockZone::Right => Bounds::new(
                    point(b.left() + half_w, b.top()),
                    size(half_w, b.size.height),
                ),
                DockZone::Top => Bounds::new(b.origin, size(b.size.width, half_h)),
                DockZone::Bottom => Bounds::new(
                    point(b.left(), b.top() + half_h),
                    size(b.size.width, half_h),
                ),
            }
        }
        DockDropTarget::Root { zone } => {
            let a = cache.area()?;
            let frac = if leaf_count >= 2 {
                OUTER_PREVIEW_FRACTION
            } else {
                SINGLE_PREVIEW_FRACTION
            };
            let strip_w = a.size.width * frac;
            let strip_h = a.size.height * frac;
            match zone {
                DockZone::Center => a,
                DockZone::Left => Bounds::new(a.origin, size(strip_w, a.size.height)),
                DockZone::Right => Bounds::new(
                    point(a.right() - strip_w, a.top()),
                    size(strip_w, a.size.height),
                ),
                DockZone::Top => Bounds::new(a.origin, size(a.size.width, strip_h)),
                DockZone::Bottom => Bounds::new(
                    point(a.left(), a.bottom() - strip_h),
                    size(a.size.width, strip_h),
                ),
            }
        }
    };
    Some(inset_bounds(raw, inset))
}

/// Localized label describing what dropping on `target` will do.
fn target_label(target: DockDropTarget, leaf_count: usize) -> String {
    match target {
        DockDropTarget::Root { zone } if leaf_count >= 2 => match zone {
            DockZone::Center => t!("dock.center").into_owned(),
            DockZone::Left => t!("dock.outer_left").into_owned(),
            DockZone::Right => t!("dock.outer_right").into_owned(),
            DockZone::Top => t!("dock.outer_top").into_owned(),
            DockZone::Bottom => t!("dock.outer_bottom").into_owned(),
        },
        DockDropTarget::Leaf { zone, .. } | DockDropTarget::Root { zone } => match zone {
            DockZone::Center => t!("dock.center").into_owned(),
            DockZone::Left => t!("dock.left").into_owned(),
            DockZone::Right => t!("dock.right").into_owned(),
            DockZone::Top => t!("dock.top").into_owned(),
            DockZone::Bottom => t!("dock.bottom").into_owned(),
        },
    }
}

/// Miniature schematic inside a compass cell showing which region of the pane the zone targets.
fn zone_schematic(zone: DockZone, active: bool) -> AnyElement {
    let frame_border = if active {
        theme::on_signal()
    } else {
        theme::line_strong()
    };
    let fill = if active {
        theme::on_signal()
    } else {
        theme::text_muted()
    };
    let w = theme::scaled_px(18.);
    let h = theme::scaled_px(14.);
    let pad = theme::s_2();
    let frame = div()
        .w(w)
        .h(h)
        .p(pad)
        .rounded(theme::r_4())
        .border_1()
        .border_color(frame_border)
        .flex();
    match zone {
        DockZone::Left => frame
            .flex_row()
            .child(div().w_1_2().h_full().rounded(theme::r_4()).bg(fill))
            .into_any_element(),
        DockZone::Right => frame
            .flex_row()
            .justify_end()
            .child(div().w_1_2().h_full().rounded(theme::r_4()).bg(fill))
            .into_any_element(),
        DockZone::Top => frame
            .flex_col()
            .child(div().w_full().h_1_2().rounded(theme::r_4()).bg(fill))
            .into_any_element(),
        DockZone::Bottom => frame
            .flex_col()
            .justify_end()
            .child(div().w_full().h_1_2().rounded(theme::r_4()).bg(fill))
            .into_any_element(),
        DockZone::Center => frame
            .items_center()
            .justify_center()
            .child(div().size_full().rounded(theme::r_4()).bg(fill))
            .into_any_element(),
    }
}

/// Single square cell inside the drop-zone compass.
fn compass_cell(
    zone: DockZone,
    rect: Bounds<Pixels>,
    cluster_origin: Point<Pixels>,
    enabled: bool,
    active: bool,
) -> AnyElement {
    let selector = match zone {
        DockZone::Center => "dock-compass-center",
        DockZone::Left => "dock-compass-left",
        DockZone::Right => "dock-compass-right",
        DockZone::Top => "dock-compass-top",
        DockZone::Bottom => "dock-compass-bottom",
    };
    let cell = div()
        .debug_selector(move || selector.to_owned())
        .absolute()
        .left(rect.left() - cluster_origin.x)
        .top(rect.top() - cluster_origin.y)
        .w(rect.size.width)
        .h(rect.size.height)
        .rounded(theme::r_8())
        .border_1()
        .flex()
        .items_center()
        .justify_center();
    if !enabled {
        return cell
            .border_color(theme::line())
            .bg(theme::clear())
            .child(
                div()
                    .w(theme::s_6())
                    .h(theme::s_6())
                    .rounded(theme::R_FULL)
                    .bg(theme::line_strong()),
            )
            .into_any_element();
    }
    cell.when(active, |d| {
        d.bg(theme::signal()).border_color(theme::signal())
    })
    .when(!active, |d| d.bg(theme::wash()).border_color(theme::line()))
    .child(zone_schematic(zone, active))
    .into_any_element()
}

/// Renders the centered 5-zone compass cluster at `geom` inside `area_origin`.
fn compass_cluster(
    geom: CompassGeometry,
    area_origin: Point<Pixels>,
    enabled_fn: impl Fn(DockZone) -> bool,
    active_fn: impl Fn(DockZone) -> bool,
) -> AnyElement {
    let cells = [
        (DockZone::Top, geom.top),
        (DockZone::Left, geom.left),
        (DockZone::Center, geom.center),
        (DockZone::Right, geom.right),
        (DockZone::Bottom, geom.bottom),
    ]
    .map(|(zone, rect)| {
        let enabled = enabled_fn(zone);
        let active = enabled && active_fn(zone);
        compass_cell(zone, rect, geom.cluster.origin, enabled, active)
    });
    div()
        .debug_selector(|| "dock-compass".to_owned())
        .absolute()
        .left(geom.cluster.left() - area_origin.x)
        .top(geom.cluster.top() - area_origin.y)
        .w(geom.cluster.size.width)
        .h(geom.cluster.size.height)
        .rounded(theme::r_12())
        .bg(theme::overlay())
        .border_1()
        .border_color(theme::line())
        .shadow(theme::elev_float())
        .children(cells)
        .into_any_element()
}

/// Compact floating paddle docked to an outer edge of the pane area for full-height / full-width
/// outer docking.
fn outer_paddle(
    zone: DockZone,
    rect: Bounds<Pixels>,
    area_origin: Point<Pixels>,
    active: bool,
) -> AnyElement {
    let selector = match zone {
        DockZone::Left => "dock-outer-left",
        DockZone::Right => "dock-outer-right",
        DockZone::Top => "dock-outer-top",
        DockZone::Bottom => "dock-outer-bottom",
        DockZone::Center => "dock-outer-center",
    };
    let bar_color = if active {
        theme::on_signal()
    } else {
        theme::text_muted()
    };
    let horizontal_bar = matches!(zone, DockZone::Top | DockZone::Bottom);
    let bar = if horizontal_bar {
        div()
            .w(theme::s_20())
            .h(theme::s_4())
            .rounded(theme::R_FULL)
            .bg(bar_color)
    } else {
        div()
            .w(theme::s_4())
            .h(theme::s_20())
            .rounded(theme::R_FULL)
            .bg(bar_color)
    };
    div()
        .debug_selector(move || selector.to_owned())
        .absolute()
        .left(rect.left() - area_origin.x)
        .top(rect.top() - area_origin.y)
        .w(rect.size.width)
        .h(rect.size.height)
        .rounded(theme::r_8())
        .border_1()
        .shadow(theme::elev_float())
        .flex()
        .items_center()
        .justify_center()
        .when(active, |d| {
            d.bg(theme::signal()).border_color(theme::signal())
        })
        .when(!active, |d| {
            d.bg(theme::overlay()).border_color(theme::line())
        })
        .child(bar)
        .into_any_element()
}

/// Translucent landing preview showing where the dragged tab will dock and what action will occur.
fn landing_preview(
    rect: Bounds<Pixels>,
    area_origin: Point<Pixels>,
    zone: DockZone,
    label: String,
) -> AnyElement {
    let pill = div()
        .flex()
        .items_center()
        .gap(theme::s_6())
        .px(theme::s_12())
        .py(theme::s_4())
        .rounded(theme::R_FULL)
        .bg(theme::overlay())
        .border_1()
        .border_color(theme::signal_line())
        .shadow(theme::elev_float())
        .text_size(theme::fs_12())
        .font_weight(theme::FW_STRONG)
        .text_color(theme::text())
        .child(
            div()
                .w(theme::s_6())
                .h(theme::s_6())
                .rounded(theme::R_FULL)
                .bg(theme::signal()),
        )
        .child(label);
    let preview = div()
        .debug_selector(|| "dock-landing-preview".to_owned())
        .absolute()
        .left(rect.left() - area_origin.x)
        .top(rect.top() - area_origin.y)
        .w(rect.size.width)
        .h(rect.size.height)
        .rounded(theme::r_paper())
        .border_2()
        .border_color(theme::signal())
        .bg(theme::signal_wash())
        .flex()
        .justify_center();
    // Place the pill away from the pane's centered compass so neither obscures the other.
    match zone {
        DockZone::Center | DockZone::Top => preview.items_start().pt(theme::s_12()).child(pill),
        DockZone::Bottom => preview.items_end().pb(theme::s_12()).child(pill),
        DockZone::Left | DockZone::Right => preview.items_center().child(pill),
    }
    .into_any_element()
}

impl Workspace {
    /// Whether the currently dragged tab is eligible for drag-to-dock.
    pub(super) fn can_dock_dragged_tab(&self) -> bool {
        let Some(from) = self.tab_drag.tab else {
            return false;
        };
        if self.tabs.len() < 2 {
            return false;
        }
        if self.tabs.get(from).is_none_or(Tab::is_split) {
            return false;
        }
        self.can_be_beside(from)
    }

    /// Builds the pure [`DockDragContext`] describing the dragged tab's current ownership.
    fn dock_drag_context(&self) -> Option<DockDragContext> {
        let from = self.tab_drag.tab?;
        let tab_id = self.tabs.get(from)?.id;
        if let Some(dock) = self.dock() {
            let source_leaf = dock.leaf_of_tab(tab_id);
            let source_leaf_tab_count = source_leaf
                .and_then(|leaf| dock.leaf_tabs(leaf))
                .map_or(0, <[u64]>::len);
            Some(DockDragContext {
                source_leaf,
                source_leaf_tab_count,
                leaf_count: dock.leaf_count(),
            })
        } else {
            Some(DockDragContext {
                source_leaf: None,
                source_leaf_tab_count: 0,
                leaf_count: 0,
            })
        }
    }

    /// Whether `pos` lies inside the floating horizontal pin-drop zone above the pane area.
    fn in_floating_pin_zone(&self, pos: Point<Pixels>, cx: &App) -> bool {
        if self.dock.is_some() {
            return false;
        }
        let floating_shown = theme::sidebar_gone()
            || theme::sidebar_collapsed()
            || super::sidebar::section_hidden(crate::settings::SidebarSection::Tabs, cx);
        if !floating_shown {
            return false;
        }
        let Some(from) = self.tab_drag.tab else {
            return false;
        };
        if self.tabs.get(from).is_none_or(|t| t.pinned) {
            return false;
        }
        let zone = Bounds::new(
            point(
                theme::sidebar_width() + theme::s_8(),
                self.floating_pin_zone_top(cx),
            ),
            size(
                theme::sidebar_full_width() - theme::s_16(),
                theme::h_row_side(),
            ),
        );
        zone.contains(&pos)
    }

    /// Updates the drag-to-dock overlay state from the live pointer coordinates `pos`.
    /// Only triggers a repaint (`cx.notify()`) when the overlay visibility, hovered leaf, or
    /// resolved target actually changes so 120–240 Hz pointer moves stay zero-flicker.
    pub(super) fn update_dock_drag_hover(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        if !self.can_dock_dragged_tab() || self.in_floating_pin_zone(pos, cx) {
            self.clear_dock_drag_hover(cx);
            return;
        }
        let Some(ctx) = self.dock_drag_context() else {
            self.clear_dock_drag_hover(cx);
            return;
        };
        let cache = self.dock_bounds();
        let cache = cache.borrow();
        let Some(area) = cache.area() else {
            drop(cache);
            self.clear_dock_drag_hover(cx);
            return;
        };
        if !area.contains(&pos) {
            drop(cache);
            self.clear_dock_drag_hover(cx);
            return;
        }
        let target = hit_test_dock_target(pos, &cache, ctx);
        // Hide the overlay when hovering a docked leaf's tab strip (unless on an outer paddle) so
        // per-pane tab reordering and cross-pane strip drops stay unobstructed.
        let on_strip = target.is_none()
            && (cache.strip_tab_at(pos).is_some() || cache.strip_at(pos).is_some());
        if on_strip {
            drop(cache);
            self.clear_dock_drag_hover(cx);
            return;
        }
        let hovered_leaf = cache.leaf_at(pos).map(|(id, _)| id);
        drop(cache);
        let changed = !self.tab_drag.dock_overlay_active
            || self.tab_drag.dock_target != target
            || self.tab_drag.dock_hovered_leaf != hovered_leaf;
        self.tab_drag.dock_overlay_active = true;
        self.tab_drag.dock_target = target;
        self.tab_drag.dock_hovered_leaf = hovered_leaf;
        if changed {
            cx.notify();
        }
    }

    /// Clears active drag-to-dock overlay state, notifying only if anything was active.
    pub(super) fn clear_dock_drag_hover(&mut self, cx: &mut Context<Self>) {
        if self.tab_drag.clear_dock() {
            cx.notify();
        }
    }

    /// Executes the active drag-to-dock target on drop, clearing overlay and drag state cleanly.
    /// Returns `true` if a dock drop was executed.
    pub(super) fn finish_dock_drop(
        &mut self,
        dragged_ix: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(target) = self.tab_drag.dock_target else {
            return false;
        };
        self.tab_drag.clear_dock();
        let Some(from) = self.tab_drag.tab.take().or(dragged_ix) else {
            cx.notify();
            return false;
        };
        self.tab_drag.tabs_origin = None;
        let Some(tab_id) = self.tabs.get(from).map(|t| t.id) else {
            cx.notify();
            return false;
        };
        let landed = match target {
            DockDropTarget::Leaf { leaf, zone } => self
                .dock_tab_onto_leaf(tab_id, leaf, zone, window, cx)
                .is_some(),
            DockDropTarget::Root { zone } => {
                self.dock_tab_onto_root(tab_id, zone, window, cx).is_some()
            }
        };
        if !landed {
            cx.notify();
        }
        landed
    }

    /// Renders the File Pilot-style drag-to-dock overlay: translucent landing preview, centered
    /// 5-zone compass on the hovered pane, and outer-edge paddles in multi-pane mode.
    ///
    /// Keeps `"split-drop-zone"` as the outer overlay container debug selector when active so
    /// existing drag-eligibility tests stay 100% compatible.
    pub(super) fn render_dock_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tab_drag.dock_overlay_active || !self.can_dock_dragged_tab() {
            return None;
        }
        let ctx = self.dock_drag_context()?;
        let cache_rc = self.dock_bounds();
        let cache = cache_rc.borrow();
        let area = cache.area()?;
        let target = self.tab_drag.dock_target;
        let preview = target.and_then(|t| {
            let rect = preview_bounds(t, &cache, ctx.leaf_count)?;
            let zone = match t {
                DockDropTarget::Leaf { zone, .. } | DockDropTarget::Root { zone } => zone,
            };
            Some(landing_preview(
                rect,
                area.origin,
                zone,
                target_label(t, ctx.leaf_count),
            ))
        });

        let compass = if ctx.leaf_count >= 2 {
            self.tab_drag.dock_hovered_leaf.and_then(|leaf| {
                if !ctx.allows_any_leaf_zone(leaf) {
                    return None;
                }
                let content = cache.leaf_content_bounds(leaf)?;
                let geom = CompassGeometry::in_bounds(content)?;
                Some(compass_cluster(
                    geom,
                    area.origin,
                    |zone| ctx.allows_leaf_zone(leaf, zone),
                    |zone| target == Some(DockDropTarget::Leaf { leaf, zone }),
                ))
            })
        } else {
            CompassGeometry::in_bounds(area).map(|geom| {
                compass_cluster(
                    geom,
                    area.origin,
                    DockDragContext::allows_root_zone,
                    |zone| target == Some(DockDropTarget::Root { zone }),
                )
            })
        };

        let paddles: Vec<AnyElement> = if ctx.leaf_count >= 2 {
            OuterPaddles::in_area(area).map_or_default(|p| {
                [
                    (DockZone::Left, p.left),
                    (DockZone::Right, p.right),
                    (DockZone::Top, p.top),
                    (DockZone::Bottom, p.bottom),
                ]
                .into_iter()
                .map(|(zone, rect)| {
                    let active = target == Some(DockDropTarget::Root { zone });
                    outer_paddle(zone, rect, area.origin, active)
                })
                .collect()
            })
        } else {
            Vec::new()
        };
        drop(cache);

        let overlay = div()
            .id("split-drop-zone")
            .debug_selector(|| "split-drop-zone".into())
            .absolute()
            .left(area.left())
            .top(area.top())
            .w(area.size.width)
            .h(area.size.height)
            .when(target.is_some(), |d| {
                d.on_drop(cx.listener(|this, dragged: &DraggedTab, window, cx| {
                    this.finish_dock_drop(Some(dragged.ix), window, cx);
                }))
            })
            .children(preview)
            .children(compass)
            .children(paddles);
        Some(overlay.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(w), px(h)))
    }

    fn two_leaf_cache() -> (DockBoundsCache, DockLeafId, DockLeafId) {
        let mut cache = DockBoundsCache::default();
        let left = DockLeafId(1);
        let right = DockLeafId(2);
        cache.area = Some(rect(200., 80., 1000., 600.));
        cache.leaves.insert(left, rect(200., 80., 500., 600.));
        cache.leaves.insert(right, rect(700., 80., 500., 600.));
        cache.strips.insert(left, rect(200., 80., 500., 34.));
        cache.strips.insert(right, rect(700., 80., 500., 34.));
        (cache, left, right)
    }

    #[test]
    fn edge_zones_and_center_hit_testing_with_corner_tie_breaking() {
        let (cache, left, right) = two_leaf_cache();
        // Dragging a tab from `left` (sole tab) over `right` (different leaf): all 5 zones work.
        let ctx = DockDragContext {
            source_leaf: Some(left),
            source_leaf_tab_count: 1,
            leaf_count: 2,
        };
        // Content of `right` is x: 700..1200 (w=500), y: 114..680 (h=566).
        // Left edge of `right` (inside outer 26%, away from outer area edge).
        assert_eq!(
            hit_test_dock_target(point(px(740.), px(400.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Left
            })
        );
        // Right edge of `right` (inside 26% of leaf, but left of the 28px outer edge band).
        assert_eq!(
            hit_test_dock_target(point(px(1130.), px(400.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Right
            })
        );
        // Top edge of `right` content (below its 34px tab strip).
        assert_eq!(
            hit_test_dock_target(point(px(950.), px(140.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Top
            })
        );
        // Bottom edge of `right` (above the 28px outer bottom edge band).
        assert_eq!(
            hit_test_dock_target(point(px(950.), px(610.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Bottom
            })
        );
        // Interior of `right` -> Center merge.
        assert_eq!(
            hit_test_dock_target(point(px(950.), px(397.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Center
            })
        );
        // Corner tie-breaking inside `right` top-left corner: closer to left than top -> Left.
        assert_eq!(
            hit_test_dock_target(point(px(715.), px(190.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Left
            })
        );
        // Closer to top than left -> Top.
        assert_eq!(
            hit_test_dock_target(point(px(790.), px(130.)), &cache, ctx),
            Some(DockDropTarget::Leaf {
                leaf: right,
                zone: DockZone::Top
            })
        );
    }

    #[test]
    fn compass_cells_and_outer_edge_paddles_take_precedence() {
        let (cache, left, right) = two_leaf_cache();
        let ctx = DockDragContext {
            source_leaf: Some(left),
            source_leaf_tab_count: 1,
            leaf_count: 2,
        };
        let content = cache.leaf_content_bounds(right).expect("right content");
        let compass = CompassGeometry::in_bounds(content).expect("compass fits");
        for (zone, cell) in [
            (DockZone::Center, compass.center),
            (DockZone::Left, compass.left),
            (DockZone::Right, compass.right),
            (DockZone::Top, compass.top),
            (DockZone::Bottom, compass.bottom),
        ] {
            assert_eq!(
                hit_test_dock_target(cell.center(), &cache, ctx),
                Some(DockDropTarget::Leaf { leaf: right, zone }),
                "compass cell {zone:?}"
            );
        }

        // Outer paddles & outer 28px window edge bands select Root.
        let area = cache.area().unwrap();
        let paddles = OuterPaddles::in_area(area).expect("paddles fit");
        for (zone, paddle) in [
            (DockZone::Left, paddles.left),
            (DockZone::Right, paddles.right),
            (DockZone::Top, paddles.top),
            (DockZone::Bottom, paddles.bottom),
        ] {
            assert_eq!(
                hit_test_dock_target(paddle.center(), &cache, ctx),
                Some(DockDropTarget::Root { zone }),
                "outer paddle {zone:?}"
            );
        }
        // Thin outer band away from paddles also hits Root.
        assert_eq!(
            hit_test_dock_target(point(px(1190.), px(200.)), &cache, ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Right
            })
        );
        assert_eq!(
            hit_test_dock_target(point(px(500.), px(670.)), &cache, ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Bottom
            })
        );
        // Hovering a leaf's tab strip (including centered below the top 10px edge sliver) returns None.
        assert_eq!(
            hit_test_dock_target(point(px(300.), px(96.)), &cache, ctx),
            None
        );
        // Full-width top leaf strip at y = area.top() + 16px (below 10px sliver) yields to strip drop.
        let mut stacked = DockBoundsCache::default();
        let top_l = DockLeafId(10);
        let bot_l = DockLeafId(11);
        stacked.area = Some(rect(200., 80., 1000., 600.));
        stacked.leaves.insert(top_l, rect(200., 80., 1000., 300.));
        stacked.leaves.insert(bot_l, rect(200., 380., 1000., 300.));
        stacked.strips.insert(top_l, rect(200., 80., 1000., 34.));
        stacked.strips.insert(bot_l, rect(200., 380., 1000., 34.));
        let stacked_ctx = DockDragContext {
            source_leaf: Some(bot_l),
            source_leaf_tab_count: 1,
            leaf_count: 2,
        };
        assert_eq!(
            hit_test_dock_target(point(px(700.), px(96.)), &stacked, stacked_ctx),
            None
        );
        // Very top 10px sliver on the centered top paddle still selects Root Top.
        assert_eq!(
            hit_test_dock_target(point(px(700.), px(88.)), &stacked, stacked_ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Top
            })
        );
    }

    #[test]
    fn self_docking_rules_suppress_single_tab_noop_but_allow_multi_tab_split() {
        let (cache, left, _right) = two_leaf_cache();
        let content = cache.leaf_content_bounds(left).unwrap();
        let compass = CompassGeometry::in_bounds(content).unwrap();

        // Single-tab source leaf: all 5 zones on `left` are suppressed.
        let single_ctx = DockDragContext {
            source_leaf: Some(left),
            source_leaf_tab_count: 1,
            leaf_count: 2,
        };
        for cell in [
            compass.center,
            compass.left,
            compass.right,
            compass.top,
            compass.bottom,
        ] {
            assert_eq!(
                hit_test_dock_target(cell.center(), &cache, single_ctx),
                None
            );
        }
        // Still allowed to dock onto an outer edge when 2+ leaves exist!
        let paddles = OuterPaddles::in_area(cache.area().unwrap()).unwrap();
        assert_eq!(
            hit_test_dock_target(paddles.bottom.center(), &cache, single_ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Bottom
            })
        );

        // Multi-tab source leaf: Center is suppressed, Left/Right/Top/Bottom split cleanly!
        let multi_ctx = DockDragContext {
            source_leaf: Some(left),
            source_leaf_tab_count: 2,
            leaf_count: 2,
        };
        assert_eq!(
            hit_test_dock_target(compass.center.center(), &cache, multi_ctx),
            None
        );
        for (zone, cell) in [
            (DockZone::Left, compass.left),
            (DockZone::Right, compass.right),
            (DockZone::Top, compass.top),
            (DockZone::Bottom, compass.bottom),
        ] {
            assert_eq!(
                hit_test_dock_target(cell.center(), &cache, multi_ctx),
                Some(DockDropTarget::Leaf { leaf: left, zone })
            );
        }
    }

    #[test]
    fn single_pane_root_targeting_and_preview_geometry() {
        let mut single_cache = DockBoundsCache::default();
        single_cache.area = Some(rect(200., 80., 1000., 600.));
        let single_ctx = DockDragContext {
            source_leaf: None,
            source_leaf_tab_count: 0,
            leaf_count: 0,
        };
        let compass = CompassGeometry::in_bounds(single_cache.area.unwrap()).unwrap();
        // Center is not offered in single-pane mode.
        assert_eq!(
            hit_test_dock_target(compass.center.center(), &single_cache, single_ctx),
            None
        );
        // Directional cells & edge bands target Root.
        assert_eq!(
            hit_test_dock_target(compass.right.center(), &single_cache, single_ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Right
            })
        );
        assert_eq!(
            hit_test_dock_target(point(px(250.), px(380.)), &single_cache, single_ctx),
            Some(DockDropTarget::Root {
                zone: DockZone::Left
            })
        );
        // Outside pane area returns None.
        assert_eq!(
            hit_test_dock_target(point(px(100.), px(380.)), &single_cache, single_ctx),
            None
        );

        // Preview bounds: single-pane Root Right is 50% width (inset by s_4()).
        let inset = theme::s_4();
        let single_right = preview_bounds(
            DockDropTarget::Root {
                zone: DockZone::Right,
            },
            &single_cache,
            0,
        )
        .unwrap();
        assert_eq!(single_right.left(), px(700.) + inset);
        assert_eq!(single_right.size.width, px(500.) - inset * 2.);

        // Multi-pane outer Root Right is 35% width (350px on 1000px area).
        let (multi_cache, left, _right) = two_leaf_cache();
        let outer_right = preview_bounds(
            DockDropTarget::Root {
                zone: DockZone::Right,
            },
            &multi_cache,
            2,
        )
        .unwrap();
        assert_eq!(outer_right.left(), px(850.) + inset);
        assert_eq!(outer_right.size.width, px(350.) - inset * 2.);

        // Leaf Bottom preview is bottom half of leaf `left` (500x600 -> y: 380..680).
        let leaf_bottom = preview_bounds(
            DockDropTarget::Leaf {
                leaf: left,
                zone: DockZone::Bottom,
            },
            &multi_cache,
            2,
        )
        .unwrap();
        assert_eq!(leaf_bottom.top(), px(380.) + inset);
        assert_eq!(leaf_bottom.size.height, px(300.) - inset * 2.);

        // Leaf Center preview covers full leaf `left` (inset by s_4()).
        let leaf_center = preview_bounds(
            DockDropTarget::Leaf {
                leaf: left,
                zone: DockZone::Center,
            },
            &multi_cache,
            2,
        )
        .unwrap();
        assert_eq!(leaf_center.left(), px(200.) + inset);
        assert_eq!(leaf_center.size.width, px(500.) - inset * 2.);
        assert_eq!(leaf_center.size.height, px(600.) - inset * 2.);
    }
}

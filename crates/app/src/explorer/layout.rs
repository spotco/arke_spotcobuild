// Copyright (C) 2026 Koimsurai
// SPDX-License-Identifier: AGPL-3.0-only
// Additional terms under section 7 of the license: see NOTICE.

//! Layout math for the explorer pane, kept free of gpui state so it can be unit tested:
//!
//! - the Details columns' geometry ([`columns`]),
//! - whether the preview pane fits ([`fit`]),
//! - the preview pane's width for a window size, or the width the user dragged it to
//!   ([`preview_width`]), and how wide it may be dragged ([`preview_room`]),
//! - how wide a split tab's shared preview is ([`shared_preview`]),
//! - how wide the column view's columns may be dragged ([`parent_room`], [`current_room`]), and
//!   how many levels stay beside the parent ([`levels_beside`]),
//! - which breadcrumb segments collapse into "…" ([`collapse_crumbs`]),
//! - how wide the title row's search box is ([`search_width`]).
//!
//! Details columns work like File Explorer's: laid out left to right from Name, each with its own
//! width (Name too). What's right of the last column is blank list background; when the columns
//! are wider than the pane, the list scrolls sideways instead of dropping any.

use std::ops::Range;

use gpui::{Pixels, px};

use crate::prefs::Col;
use crate::theme;

/// The narrowest list the preview pane leaves: room for a name this wide and the Size column.
/// Below that the preview pane narrows and then hides.
pub(super) fn name_min() -> gpui::Pixels {
    crate::theme::scaled_px(200.)
}
/// Preview pane width bounds; in between it takes [`PREVIEW_SHARE`] of the window.
pub(super) fn preview_w_min() -> gpui::Pixels {
    crate::theme::scaled_px(280.)
}
pub(super) fn preview_w_max() -> gpui::Pixels {
    crate::theme::scaled_px(380.)
}
/// Share of the window width the preview pane takes between its bounds.
const PREVIEW_SHARE: f32 = 0.22;
/// Narrowest the preview pane gets when squeezed by a narrow pane; below this it's hidden instead.
/// Also the narrowest it can be dragged.
pub(super) fn preview_min() -> gpui::Pixels {
    crate::theme::scaled_px(220.)
}
/// Widest the preview pane can be dragged (the list keeps its own minimum on top of this).
pub(super) fn preview_drag_max() -> gpui::Pixels {
    crate::theme::scaled_px(960.)
}
/// Details row padding: left and right (the last column keeps this much air before its divider).
pub(super) fn row_pad_l() -> Pixels {
    theme::s_6()
}
pub(super) fn row_pad_r() -> Pixels {
    theme::s_16()
}
/// Gap between Details columns. A column's divider sits in the middle of the gap after it.
pub(super) fn col_gap() -> Pixels {
    theme::s_12()
}
/// Blank strip right of the columns, even when they fill the pane or scroll: there's always empty
/// space beside the rows to right-click for the folder menu or to start a marquee.
pub(super) fn list_gutter() -> Pixels {
    theme::s_24()
}
/// Horizontal space a Details row can't use for columns: [`paper_margin()`], the list's left
/// inset ([`theme::list_inset()`]) and right padding (8), [`list_gutter()`], the row's padding
/// ([`row_pad_l()`] + [`row_pad_r()`]), and the icon with its gap. At standard spacing this is
/// what it was before the inset (#448): the inset took the place of 8 px once counted as a left
/// margin the paper doesn't have.
pub(super) fn row_chrome() -> Pixels {
    paper_margin()
        + theme::list_inset()
        + row_pad_l()
        + row_pad_r()
        + theme::scaled_px(8. + 24. + 16. + 12.)
}
/// What a pane's box loses before its rows: [`paper_margin()`], the list's left inset and right
/// padding, and [`list_gutter()`].
pub(super) fn list_chrome() -> Pixels {
    paper_margin() + theme::list_inset() + theme::scaled_px(8. + 24.)
}
/// The paper's right margin (its left edge touches the sidebar or the split divider): a pane's
/// box less this is the list and the preview pane.
pub(super) fn paper_margin() -> Pixels {
    theme::paper_gap()
}
/// Column view: narrowest a column can be dragged, and the bounds of fitting one to its names.
pub(super) fn view_column_min() -> gpui::Pixels {
    crate::theme::scaled_px(160.)
}
pub(super) fn view_column_fit_max() -> gpui::Pixels {
    crate::theme::scaled_px(600.)
}

/// A Details row's geometry: the Name column's width (its checkbox, tree indent and icon
/// included) and the whole row's, padding included. Rows, their selection wash and the header
/// span exactly [`Self::row`]; the list is blank background after that.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Columns {
    pub(super) name: Pixels,
    pub(super) row: Pixels,
}

/// The Details columns in a list with `room` for rows (the pane less [`list_chrome()`]). `name` is
/// the width the user gave the Name column; until then it takes what the other columns
/// (`others`, left to right, as shown and sized) leave, kept between [`theme::col_name()`] and
/// [`theme::col_name_max()`] so it's roomy in a wide window without pushing the other columns far
/// away. So Name gives way first when the pane narrows (the preview pane widens, a column is
/// switched on or sized wider); only once it's at its minimum do the columns scroll.
pub(super) fn columns(room: Pixels, name: Option<Pixels>, others: &[Pixels]) -> Columns {
    let rest = others.iter().fold(px(0.), |sum, w| sum + col_gap() + *w);
    let pad = row_pad_l() + row_pad_r();
    let name =
        name.unwrap_or_else(|| (room - pad - rest).clamp(theme::col_name(), theme::col_name_max()));
    Columns {
        name,
        row: pad + name + rest,
    }
}

/// Whether the preview pane fits at the current width, decided before each render. In a narrow
/// pane it narrows (down to [`preview_min()`]) and then hides so the list keeps its minimum; the
/// Details columns keep their widths and scroll sideways instead.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Fit {
    /// Preview pane, or the column view's preview column, when switched on.
    pub(super) preview: bool,
    /// Width of the preview pane when shown.
    pub(super) preview_w: Pixels,
}

impl Default for Fit {
    fn default() -> Self {
        Self {
            preview: true,
            preview_w: preview_w_min(),
        }
    }
}

/// Everything [`fit`] needs about the pane and the visible columns.
#[derive(Clone, Copy, Debug)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "a flat snapshot of independent view flags, read once by `fit`"
)]
pub(super) struct FitInput {
    /// The pane's full width (window minus sidebar, times the split share).
    pub(super) bar: Pixels,
    /// The whole window's width (the preview pane scales with it).
    pub(super) window: Pixels,
    /// Details view outside search.
    pub(super) details: bool,
    pub(super) checkboxes: bool,
    /// Column view: a fixed parent column instead of Details columns.
    pub(super) columns_view: bool,
    /// Search results: fixed location, modified and size columns.
    pub(super) search: bool,
    /// Preview pane (or the column view's preview column) is switched on.
    pub(super) wants_preview: bool,
    /// Width the user dragged the preview pane to (`None`: automatic, see [`preview_width`]).
    pub(super) preview_user: Option<Pixels>,
    /// The `bar` the dragged width was set in (`None`: not known, the width is taken as it is).
    pub(super) preview_room: Option<Pixels>,
    /// Width of the parent column in column view.
    pub(super) parent_w: Pixels,
    /// Column view: the width the user gave the current folder's column (`None`: it fills what
    /// the preview leaves). Set, the preview takes the rest instead.
    pub(super) current_w: Option<Pixels>,
    /// Location column in search results.
    pub(super) location_w: Pixels,
    /// Each Details column's width, by [`Col`] (`None` when switched off; Name is ignored).
    pub(super) col_w: [Option<Pixels>; Col::ALL.len()],
    /// Width the user gave the Name column (`None`: it takes what is left, at least
    /// [`theme::col_name()`]).
    pub(super) name_w: Option<Pixels>,
}

/// Preview pane width for a window `window` wide. Automatic (`user` is `None`): 22 % of the
/// window, kept between 280 and 380 px so it neither crowds a laptop screen nor turns into a
/// billboard on a wide monitor. Dragged: that width, between [`preview_min()`] and
/// [`preview_drag_max()`]. Either way [`fit`] may still squeeze or hide it in a narrow pane.
pub(super) fn preview_width(window: Pixels, user: Option<Pixels>) -> Pixels {
    user.map_or_else(
        || (window * PREVIEW_SHARE).clamp(preview_w_min(), preview_w_max()),
        |w| w.clamp(preview_min(), preview_drag_max()),
    )
}

/// The width the user dragged the preview to, for a room `now` wide: kept as a share of the room
/// it was dragged in `was`, so the list and the preview shrink and grow together as the window
/// changes, and back in the same room it is exactly the width dragged. Without the room (a width
/// saved before it was kept) the width is taken as it is.
pub(super) fn user_width(user: Option<Pixels>, was: Option<Pixels>, now: Pixels) -> Option<Pixels> {
    let width = user?;
    match was {
        Some(was) if was > px(0.) && (now - was).abs() >= px(1.) => Some(width * (now / was)),
        _ => Some(width),
    }
}

/// Widest the preview pane can be dragged in this pane: whatever the list leaves at its minimum
/// ([`bare_list`]), up to [`preview_drag_max()`]. Never below [`preview_min()`], so a drag in a
/// cramped pane still has a valid range. Not what the list's columns want: a folder with wide
/// columns (a wide Name, extra columns) left no room at all, and its pane couldn't be widened
/// (#1684); the columns scroll instead.
pub(super) fn preview_room(input: &FitInput) -> Pixels {
    (input.bar - list_min(input)).clamp(preview_min(), preview_drag_max())
}

/// The list width that shows every column in full (#1006): row chrome, the Name column (the
/// user's width, else its minimum) and each other column with its gap. The preview pane gives
/// up width down to [`preview_min()`] to leave the list this much; only then does the list
/// shrink, towards [`list_min`]. Grid and column view have no such columns: [`list_min`].
fn list_want(input: &FitInput) -> Pixels {
    let min = list_min(input);
    if input.columns_view || !(input.details || input.search) {
        return min;
    }
    let gap = col_gap();
    let width = |col: Col| input.col_w[col as usize];
    let rest = if input.search {
        let modified = width(Col::Modified).unwrap_or_else(theme::col_modified);
        let size = width(Col::Size).unwrap_or_else(theme::col_size);
        gap * 3. + input.location_w + modified + size
    } else {
        Col::ALL
            .iter()
            .filter(|col| **col != Col::Name)
            .filter_map(|col| width(*col))
            .fold(px(0.), |sum, w| sum + gap + w)
    };
    let name = input.name_w.unwrap_or_else(theme::col_name);
    (list_chrome() + row_pad_l() + row_pad_r() + name + rest).max(min)
}

/// Width the preview pane is shown at in `bar` for a stored width `stored`, and whether the pane
/// fits at all: it gives up width first, down to [`preview_min()`], so the list keeps `want`
/// (all its columns); only then does the list shrink, down to `min`, and when even that doesn't
/// fit beside the narrowest preview the pane hides. The stored width isn't touched: a wider
/// pane returns to it. Pure arithmetic on widths.
fn preview_shown(bar: Pixels, stored: Pixels, want: Pixels, min: Pixels) -> Option<Pixels> {
    let cap = (bar - want).max(preview_min());
    let shown = stored.min(cap);
    (bar - shown >= min).then_some(shown)
}

/// The narrowest list the preview pane leaves: row chrome, a name [`name_min()`] wide and the Size
/// column (search: its fixed columns; column view: the parent column). Wider columns scroll.
fn list_min(input: &FitInput) -> Pixels {
    let gap = col_gap();
    let width = |col: Col| input.col_w[col as usize];
    let mut fixed = row_chrome() + name_min();
    if input.checkboxes {
        fixed += theme::icon() + gap;
    }
    // Search modified/size are always shown; fall back to the default widths if switched off.
    if input.columns_view {
        // A current folder column the user made narrower than that is its own minimum.
        if let Some(current) = input.current_w {
            fixed = fixed.min(paper_margin() + current);
        }
        fixed += input.parent_w;
    } else if input.search {
        let modified = width(Col::Modified).unwrap_or_else(theme::col_modified);
        let size = width(Col::Size).unwrap_or_else(theme::col_size);
        fixed += gap * 3. + input.location_w + modified + size;
    } else if input.details
        && let Some(size) = width(Col::Size)
    {
        fixed += gap + size;
    }
    fixed
}

/// Decides whether and how wide the preview pane shows (see [`Fit`]).
pub(super) fn fit(input: &FitInput) -> Fit {
    let list = list_min(input);
    let preview_w = match input.current_w {
        // Like Finder's last column: the sized columns keep their widths, the preview gets the
        // rest (so the current column comes out exactly as wide as the user made it).
        Some(current) if input.columns_view => {
            (input.bar - paper_margin() - input.parent_w - current).max(preview_min())
        }
        _ => preview_width(
            input.window,
            user_width(input.preview_user, input.preview_room, input.bar),
        ),
    };
    // The automatic width gives way to the list's columns. A width the user dragged to is kept
    // as a share of the room: the list shrinks with it down to its minimum, then only the
    // preview does, and it hides once it would be narrower than its own minimum (#1684).
    let want = if input.preview_user.is_some() {
        list
    } else {
        list_want(input)
    };
    if input.wants_preview
        && let Some(shown) = preview_shown(input.bar, preview_w, want, list)
    {
        // Narrower pane: the preview gives up width first, then the list (#1006).
        return Fit {
            preview: true,
            preview_w: shown,
        };
    }
    Fit {
        preview: false,
        preview_w,
    }
}

/// Space between the right pane's paper and a split tab's shared preview.
pub(crate) fn shared_gap() -> gpui::Pixels {
    theme::paper_gap()
}

/// A split tab's preview: one for the whole tab, at its right end after both panes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SharedPreview {
    /// Width of the preview.
    pub(crate) width: Pixels,
    /// Widest it may be dragged before a pane would get narrower than its bare list.
    pub(crate) room: Pixels,
    /// The room it was laid out in (the panes' width): what a dragged width is kept a share of.
    pub(crate) content: Pixels,
}

impl SharedPreview {
    /// Room the preview takes at the right end of the tab, its gap to the right pane included.
    pub(crate) fn reserve(self) -> Pixels {
        self.width + shared_gap()
    }
}

/// The shared preview of a split tab `content` wide (the window minus the sidebar) in a window
/// `window` wide. `ratio` is the left pane's share of what the preview leaves and `mins` each
/// pane's narrowest list ([`list_min`]) and `wants` what shows each pane's columns in full
/// ([`list_want`]). Like one pane's preview in [`fit`]: it gives up width first, down to
/// [`preview_min()`], to leave both panes their full columns; then the panes narrow towards
/// `mins`, and only when even that doesn't fit beside the minimum preview does it hide (`None`).
#[cfg(test)]
pub(crate) fn shared_preview(
    window: Pixels,
    content: Pixels,
    ratio: f32,
    mins: [Pixels; 2],
    wants: [Pixels; 2],
    user: Option<Pixels>,
    user_room: Option<Pixels>,
) -> Option<SharedPreview> {
    let user = user_width(user, user_room, content);
    let ratio = ratio.clamp(0.05, 0.95);
    let left = |w: [Pixels; 2]| (w[0] / ratio).max(w[1] / (1. - ratio));
    let hard = content - shared_gap() - left(mins);
    if hard < preview_min() {
        return None;
    }
    let room = (content - shared_gap() - left(wants))
        .max(preview_min())
        .min(hard);
    // A width the user dragged to is kept while the panes' bare lists fit, their columns
    // scrolling; the automatic one gives way to the columns. The drag range is the former
    // either way (#1684).
    let kept = if user.is_some() { hard } else { room };
    Some(SharedPreview {
        width: preview_width(window, user).min(kept),
        room: hard.min(preview_drag_max()),
        content,
    })
}

/// Shared workspace preview for an N-pane docked layout (`shares.len() >= 2`).
///
/// Uses a single monotonic width calculation across all pane counts and split ratios: narrows
/// column-aware against `wants` down to [`preview_min()`], then shrinks panes smoothly toward
/// `min_dock` per horizontal column share, hiding only when even that cannot fit beside
/// [`preview_min()`].
pub(crate) fn dock_shared_preview(
    window: Pixels,
    content: Pixels,
    shares: &[f32],
    wants: &[Pixels],
    min_dock: Pixels,
    user: Option<Pixels>,
    user_room: Option<Pixels>,
) -> Option<SharedPreview> {
    let user = user_width(user, user_room, content);
    // Scale the minimum dock reserve by the narrowest horizontal leaf share so multi-column
    // layouts never get squeezed below `min_dock` per horizontal column.
    let scaled_min_dock = shares
        .iter()
        .map(|&s| min_dock / s.clamp(0.1, 1.0))
        .fold(min_dock, Pixels::max);
    let hard = content - shared_gap() - scaled_min_dock;
    if hard < preview_min() {
        return None;
    }
    let want_dock = wants
        .iter()
        .zip(shares)
        .map(|(&w, &s)| w / s.clamp(0.1, 1.0))
        .fold(scaled_min_dock, Pixels::max);
    let room = (content - shared_gap() - want_dock)
        .max(preview_min())
        .min(hard);
    let kept = if user.is_some() { hard } else { room };
    Some(SharedPreview {
        width: preview_width(window, user).min(kept),
        room: hard.min(preview_drag_max()),
        content,
    })
}

/// A pane's narrowest list: what [`fit`] leaves it before the preview pane hides.
#[cfg(test)]
pub(super) fn bare_list(input: &FitInput) -> Pixels {
    list_min(input)
}

/// A pane's list at the width that shows all its columns (see [`list_want`]).
pub(super) fn comfy_list(input: &FitInput) -> Pixels {
    list_want(input)
}

/// What a shown preview needs while a column view column is sized: its minimum.
fn preview_keep(input: &FitInput) -> Pixels {
    if input.wants_preview && fit(input).preview {
        preview_min()
    } else {
        px(0.)
    }
}

/// Column view: how wide the current folder's column stays before a level above the parent gets
/// room beside it: the narrowest a list may be ([`list_min`]), and no narrower than the levels.
pub(super) fn current_column_want(input: &FitInput) -> Pixels {
    let list = list_min(&FitInput {
        parent_w: px(0.),
        current_w: None,
        ..*input
    });
    (list - paper_margin()).max(input.parent_w)
}

/// Column view: how many of the `above` levels before the parent's fit whole beside it in a list
/// `list` wide, every level `step` wide, the current folder's column keeping `current`.
pub(super) fn levels_beside(list: Pixels, step: Pixels, current: Pixels, above: usize) -> usize {
    let room = list - step - current;
    if step <= px(0.) || room <= px(0.) {
        return 0;
    }
    ((room / step).floor() as usize).min(above)
}

/// Column view: widest the parent column may be dragged, so the current folder's column keeps
/// its minimum (see [`list_min`]) and a shown preview keeps [`preview_min()`].
pub(super) fn parent_room(input: &FitInput) -> Pixels {
    let others = list_min(&FitInput {
        parent_w: px(0.),
        ..*input
    });
    (input.bar - others - preview_keep(input)).max(view_column_min())
}

/// Column view: widest the current folder's column may be made, leaving a shown preview its
/// minimum.
pub(super) fn current_room(input: &FitInput) -> Pixels {
    (input.bar - paper_margin() - input.parent_w - preview_keep(input)).max(view_column_min())
}

/// Breadcrumb segments to hide behind "…" so the path fits in `avail`.
///
/// `widths` are the segments' drawn widths (each with its leading ›), `more` the width of the
/// "…" piece. All fit: `None`, every level shows. Otherwise levels are hidden from the middle
/// outwards, keeping the drive (first) and the current folder (last) and preferring to keep the
/// levels nearest the current folder: the returned range is never empty and never includes the
/// last segment. If even hiding everything between first and last doesn't fit, the drive goes too
/// ("… › current folder") and the current folder truncates. With nothing between them the drive
/// is all there is to hide.
pub(super) fn collapse_crumbs(
    widths: &[Pixels],
    avail: Pixels,
    more: Pixels,
) -> Option<Range<usize>> {
    let total: Pixels = widths.iter().fold(px(0.), |sum, w| sum + *w);
    let n = widths.len();
    if total <= avail || n < 2 {
        return None;
    }
    if n == 2 {
        // Only hide segment 0 behind bare "…" when doing so actually saves width; on Linux,
        // "/" is narrower than "…", so replacing it would both hide the root and shrink room.
        let bare_more = (more - super::path_bar::crumb_chevron_w()).max(px(0.));
        return (widths[0] > bare_more).then_some(0..1);
    }
    let shown = |hidden: &Range<usize>| {
        let hidden_w = widths[hidden.clone()]
            .iter()
            .fold(px(0.), |sum, w| sum + *w);
        total - hidden_w + more
    };
    // Start with the middle level (rounding towards the drive, so deeper levels survive longer).
    let mid = (n - 1) / 2;
    let mut hidden = mid.max(1)..(mid.max(1) + 1);
    let mut left_turn = true;
    while shown(&hidden) > avail {
        let left = match (hidden.start > 1, hidden.end < n - 1) {
            (false, false) => break,
            (true, false) => true,
            (false, true) => false,
            // Alternate, starting towards the drive: ancestors far from here go first.
            (true, true) => left_turn,
        };
        if left {
            hidden.start -= 1;
        } else {
            hidden.end += 1;
        }
        left_turn = !left_turn;
    }
    if shown(&hidden) > avail {
        hidden.start = 0;
    }
    Some(hidden)
}

/// Planned breadcrumb visibility and per-segment width caps (File Pilot-style truncation, #366).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct CrumbPlan {
    /// Segment range collapsed behind `"…"`, if segments still don't fit at minimum widths.
    pub(super) hidden: Option<Range<usize>>,
    /// Per-segment max width caps (indexed `0..full.len()`). `None` means untruncated full width.
    pub(super) caps: Vec<Option<Pixels>>,
}

/// Water-fills `extra` pixels evenly across shown ancestor segments (`i < last`) up to `target[i]`,
/// returning whatever budget remains after every ancestor reaches its target.
fn water_fill_ancestors(
    shown: &[usize],
    last: usize,
    alloc: &mut [Pixels],
    target: &[Pixels],
    mut extra: Pixels,
) -> Pixels {
    while extra > px(0.01) {
        let unsatisfied: Vec<usize> = shown
            .iter()
            .copied()
            .filter(|&i| i < last && alloc[i] < target[i] - px(0.01))
            .collect();
        if unsatisfied.is_empty() {
            break;
        }
        let share = extra / (unsatisfied.len() as f32);
        let mut spent = px(0.);
        for i in unsatisfied {
            let give = share.min((target[i] - alloc[i]).max(px(0.)));
            alloc[i] += give;
            spent += give;
        }
        if spent <= px(0.001) {
            break;
        }
        extra -= spent;
    }
    extra
}

/// Plans which breadcrumb segments collapse behind `"…"` and how remaining segments truncate to
/// fit `avail` (#366):
///
/// - If all segments fit at `full` widths, nothing truncates or collapses.
/// - Otherwise, every segment starts at its `min` width (compact truncated buttons for ancestors,
///   and up to 16 chars for the current folder) so the full hierarchy stays clickable before
///   anything collapses into `"…"`.
/// - Only when even `min` widths exceed `avail` does [`collapse_crumbs`] hide middle ancestors.
/// - Remaining room above `min` is distributed in strict priority order:
///   1. Current folder expands up to `full[last]`.
///   2. Shown ancestors water-fill evenly up to `cap16[i]` (16-char cap).
///   3. Any leftover room water-fills shown ancestors from `cap16[i]` up to `full[i]`.
pub(super) fn plan_crumbs(
    full: &[Pixels],
    cap16: &[Pixels],
    min: &[Pixels],
    avail: Pixels,
    more: Pixels,
) -> CrumbPlan {
    let n = full.len();
    debug_assert_eq!(n, cap16.len());
    debug_assert_eq!(n, min.len());
    if n == 0 {
        return CrumbPlan {
            hidden: None,
            caps: Vec::new(),
        };
    }
    let total_full = full.iter().fold(px(0.), |sum, w| sum + *w);
    if total_full <= avail {
        return CrumbPlan {
            hidden: None,
            caps: vec![None; n],
        };
    }
    let hidden = collapse_crumbs(min, avail, more);
    let more_w = match &hidden {
        None => px(0.),
        // When segment 0 is collapsed, "…" sits at pos 0 and has no leading › chevron.
        Some(h) if h.start == 0 => (more - super::path_bar::crumb_chevron_w()).max(px(0.)),
        Some(_) => more,
    };
    let budget = (avail - more_w).max(px(0.));
    let shown: Vec<usize> = (0..n)
        .filter(|i| !hidden.as_ref().is_some_and(|h| h.contains(i)))
        .collect();
    let min_sum = shown.iter().map(|&i| min[i]).fold(px(0.), |sum, w| sum + w);
    let last = n - 1;
    let mut alloc = vec![px(0.); n];
    for &i in &shown {
        alloc[i] = min[i];
    }
    let mut caps = vec![None; n];
    if budget < min_sum {
        // Extremely narrow bar (or a bar sharing space with a shrinkable search/filter tag):
        // leave the current folder uncapped so GPUI flexbox shares remaining pixels smoothly
        // instead of hard-clamping the current folder down to 0 px (#366).
        for &i in &shown {
            if i < last && alloc[i] < full[i] - px(0.05) {
                caps[i] = Some(alloc[i].floor());
            }
        }
        return CrumbPlan { hidden, caps };
    }
    let mut extra = budget - min_sum;
    // Priority 1: current folder expands up to its full width before ancestors grow above min.
    let current_need = (full[last] - alloc[last]).max(px(0.));
    let current_give = extra.min(current_need);
    alloc[last] += current_give;
    extra -= current_give;
    // Priority 2: water-fill shown ancestors up to 16 chars (`cap16`).
    extra = water_fill_ancestors(&shown, last, &mut alloc, cap16, extra);
    // Priority 3: use any remaining room to expand >16-char ancestors toward full width.
    let _ = water_fill_ancestors(&shown, last, &mut alloc, full, extra);
    for &i in &shown {
        if alloc[i] < full[i] - px(0.05) {
            caps[i] = Some(alloc[i].floor());
        }
    }
    CrumbPlan { hidden, caps }
}

/// [`plan_crumbs`] in a bar whose blank end can give up `spare`, and whether it does: whenever
/// the full untruncated path would overflow `avail`, the blank end shrinks to its tight margin so
/// breadcrumbs can use the full bar width aggressively (#366).
pub(super) fn fit_crumbs(
    full: &[Pixels],
    cap16: &[Pixels],
    min: &[Pixels],
    avail: Pixels,
    more: Pixels,
    spare: Pixels,
) -> (CrumbPlan, bool) {
    let total_full = full.iter().fold(px(0.), |sum, w| sum + *w);
    if full.is_empty() || total_full <= avail {
        return (
            CrumbPlan {
                hidden: None,
                caps: vec![None; full.len()],
            },
            false,
        );
    }
    (plan_crumbs(full, cap16, min, avail + spare, more), true)
}

/// What the search popup is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchBox {
    /// Closed; `text`: it holds a query (or a search runs).
    Idle { text: bool },
    /// Open and active.
    Typing,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(bar: f32) -> FitInput {
        FitInput {
            bar: px(bar),
            window: px(bar) + theme::sidebar_width(),
            details: true,
            checkboxes: false,
            columns_view: false,
            search: false,
            wants_preview: false,
            preview_user: None,
            preview_room: None,
            parent_w: crate::theme::scaled_px(220.),
            current_w: None,
            location_w: theme::col_location(),
            col_w: widths(&[
                (Col::Modified, theme::col_modified()),
                (Col::Type, theme::col_type()),
                (Col::Size, theme::col_size()),
            ]),
            name_w: None,
        }
    }

    /// The list that shows every column of [`input`] in full: Name at its minimum and the
    /// Modified, Type and Size columns.
    fn comfy() -> Pixels {
        list_chrome()
            + row_pad_l()
            + row_pad_r()
            + theme::col_name()
            + others().iter().fold(px(0.), |s, w| s + col_gap() + *w)
    }

    fn widths(cols: &[(Col, Pixels)]) -> [Option<Pixels>; Col::ALL.len()] {
        let mut out = [None; Col::ALL.len()];
        for &(col, w) in cols {
            out[col as usize] = Some(w);
        }
        out
    }

    /// The narrowest list: chrome, the name's minimum and the Size column.
    fn bare() -> Pixels {
        row_chrome() + name_min() + col_gap() + theme::col_size()
    }

    fn others() -> [Pixels; 3] {
        [theme::col_modified(), theme::col_type(), theme::col_size()]
    }

    /// The preview pane scales with the window between its bounds.
    #[test]
    fn preview_width_is_a_clamped_share_of_the_window() {
        assert_eq!(
            preview_width(crate::theme::scaled_px(1000.), None),
            preview_w_min()
        );
        assert_eq!(
            preview_width(crate::theme::scaled_px(1500.), None),
            crate::theme::scaled_px(330.)
        );
        assert_eq!(
            preview_width(crate::theme::scaled_px(1936.), None),
            preview_w_max()
        );
    }

    /// A dragged width wins over the window share, within the drag bounds.
    #[test]
    fn dragged_preview_width_is_kept_within_bounds() {
        assert_eq!(
            preview_width(
                crate::theme::scaled_px(1000.),
                Some(crate::theme::scaled_px(520.))
            ),
            crate::theme::scaled_px(520.)
        );
        assert_eq!(
            preview_width(
                crate::theme::scaled_px(1000.),
                Some(crate::theme::scaled_px(50.))
            ),
            preview_min()
        );
        assert_eq!(
            preview_width(
                crate::theme::scaled_px(4000.),
                Some(crate::theme::scaled_px(5000.))
            ),
            preview_drag_max()
        );
    }

    /// A dragged pane keeps its width as far as the bare list allows, the columns scrolling
    /// (#1684); it is squeezed only beyond that, down to its minimum, and hides when not even the
    /// bare list fits beside the minimum.
    #[test]
    fn dragged_preview_keeps_its_width_down_to_the_bare_list() {
        let mut i = input(1200.);
        i.wants_preview = true;
        i.preview_user = Some(crate::theme::scaled_px(700.));
        i.bar = comfy() + crate::theme::scaled_px(700.);
        let f = fit(&i);
        assert!(
            f.preview && f.preview_w == crate::theme::scaled_px(700.),
            "{f:?}"
        );
        // Not every column fits beside it any more: it stays as dragged.
        i.bar = bare() + crate::theme::scaled_px(700.) + px(10.);
        let f = fit(&i);
        assert!(
            f.preview && f.preview_w == crate::theme::scaled_px(700.),
            "{f:?}"
        );
        // Only the bare list is left: the pane gives up the rest.
        i.bar = bare() + crate::theme::scaled_px(500.);
        let f = fit(&i);
        assert!(
            f.preview && f.preview_w == crate::theme::scaled_px(500.),
            "{f:?}"
        );
        i.bar = bare() + preview_min();
        let f = fit(&i);
        assert!(f.preview && f.preview_w == preview_min(), "{f:?}");
        i.bar = bare() + preview_min() - px(1.);
        assert!(!fit(&i).preview);
        // The stored width stays: widening the pane brings it back.
        i.bar = comfy() + crate::theme::scaled_px(700.);
        assert_eq!(fit(&i).preview_w, crate::theme::scaled_px(700.));
    }

    /// A Name column the user made wider, or an extra column, is part of what the list keeps
    /// before the automatic preview width.
    #[test]
    fn the_list_keeps_a_wide_name_before_the_preview() {
        let mut i = input(0.);
        i.wants_preview = true;
        i.window = crate::theme::scaled_px(1500.);
        i.name_w = Some(theme::col_name() + crate::theme::scaled_px(200.));
        i.bar = comfy() + crate::theme::scaled_px(200.) + crate::theme::scaled_px(330.);
        assert_eq!(fit(&i).preview_w, crate::theme::scaled_px(330.));
        i.bar = comfy() + crate::theme::scaled_px(200.) + crate::theme::scaled_px(250.);
        assert_eq!(fit(&i).preview_w, crate::theme::scaled_px(250.));
        // Search results and the grid have their own wants; the grid wants only its minimum.
        i.details = false;
        i.bar = bare() + crate::theme::scaled_px(330.);
        assert_eq!(fit(&i).preview_w, crate::theme::scaled_px(330.));
    }

    /// #1684: a folder whose columns are wide (a wide Name, extra columns) leaves the pane room to
    /// be dragged wider all the same, and keeps the width: the columns scroll.
    #[test]
    fn wide_columns_do_not_stop_the_preview_being_dragged() {
        let mut i = input(0.);
        i.wants_preview = true;
        i.name_w = Some(theme::col_name() + crate::theme::scaled_px(900.));
        i.bar = bare() + crate::theme::scaled_px(600.);
        assert_eq!(preview_room(&i), crate::theme::scaled_px(600.));
        i.preview_user = Some(crate::theme::scaled_px(600.));
        let f = fit(&i);
        assert!(
            f.preview && f.preview_w == crate::theme::scaled_px(600.),
            "{f:?}"
        );
    }

    /// The drag range leaves the list its bare minimum while the preview stays above its
    /// minimum, and stays valid in a cramped pane.
    #[test]
    fn preview_room_leaves_the_list_its_minimum() {
        let mut i = input(0.);
        i.bar = bare() + crate::theme::scaled_px(600.);
        assert_eq!(preview_room(&i), crate::theme::scaled_px(600.));
        i.bar = crate::theme::scaled_px(300.);
        assert_eq!(preview_room(&i), preview_min());
        i.bar = crate::theme::scaled_px(4000.);
        assert_eq!(preview_room(&i), preview_drag_max());
    }

    /// A split tab's preview keeps its width while both panes keep their full columns, then
    /// narrows (to its minimum) before the panes shrink, and hides only when the panes' bare
    /// lists don't fit beside it; the panes share what it leaves by the divider.
    #[test]
    fn shared_preview_narrows_then_hides() {
        let mins = [bare(), bare()];
        let wants = [comfy(), comfy()];
        let window = crate::theme::scaled_px(1600.);
        let want = preview_width(window, None);
        let roomy = comfy() * 2. + shared_gap() + crate::theme::scaled_px(500.);
        let wide = shared_preview(window, roomy, 0.5, mins, wants, None, None).expect("fits");
        assert_eq!(wide.width, want);
        assert_eq!(wide.reserve(), want + shared_gap());
        // Both panes' columns are cramped: the preview is at its minimum, the panes still full.
        let cramped = comfy() * 2. + shared_gap() + preview_min() - px(1.);
        let f = shared_preview(window, cramped, 0.5, mins, wants, None, None).expect("fits");
        assert_eq!(f.width, preview_min());
        // Exactly two bare lists, the gap and the minimum preview.
        let tight = bare() * 2. + shared_gap() + preview_min();
        let f = shared_preview(window, tight, 0.5, mins, wants, None, None)
            .expect("fits at its minimum");
        assert_eq!(f.width, preview_min());
        assert!(shared_preview(window, tight - px(1.), 0.5, mins, wants, None, None).is_none());
        // An uneven divider: the narrower side decides.
        let uneven = comfy() * 3. + shared_gap();
        let left = shared_preview(window, uneven, 0.4, mins, wants, None, None).expect("fits");
        assert_eq!(
            left.room,
            (uneven - shared_gap() - bare() / 0.4).min(preview_drag_max())
        );
        // A dragged width is kept within what the bare lists leave, the columns scrolling.
        let content = bare() * 2. + shared_gap() + crate::theme::scaled_px(700.);
        let dragged = shared_preview(
            window,
            content,
            0.5,
            mins,
            wants,
            Some(crate::theme::scaled_px(900.)),
            None,
        )
        .expect("fits");
        assert_eq!(dragged.width, content - shared_gap() - bare() * 2.);
        assert_eq!(dragged.width, dragged.room);
        // With the room it was dragged in, the same width back in that room, and in a narrower
        // one a share of it (the panes keep their bare lists).
        let user = Some(crate::theme::scaled_px(300.));
        let big = comfy() * 2. + shared_gap() + crate::theme::scaled_px(900.);
        let back = shared_preview(window, big, 0.5, mins, wants, user, Some(big)).expect("fits");
        assert_eq!(back.width, crate::theme::scaled_px(300.));
        let small = big * 0.9;
        let less = shared_preview(window, small, 0.5, mins, wants, user, Some(big)).expect("fits");
        assert!(less.width < back.width && less.width >= preview_min());
    }

    /// `dock_shared_preview` width and drag room must be strictly monotonic (never jumping wider
    /// when shrinking the window or dragging the split divider more uneven).
    #[test]
    fn dock_shared_preview_is_monotonic_across_widths_and_ratios() {
        let wants = [comfy(), comfy()];
        let min_dock = crate::theme::scaled_px(180.);
        let user = Some(crate::theme::scaled_px(350.));
        let mut prev_width = px(0.);
        let mut prev_room = px(0.);
        for w in (500..=1800).step_by(5) {
            let content = crate::theme::scaled_px(w as f32);
            let window = content + crate::theme::scaled_px(230.);
            if let Some(p) =
                dock_shared_preview(window, content, &[0.5, 0.5], &wants, min_dock, user, None)
            {
                assert!(
                    p.width >= prev_width,
                    "width dropped at content={w}: {:?} < {:?}",
                    p.width,
                    prev_width
                );
                assert!(
                    p.room >= prev_room,
                    "room dropped at content={w}: {:?} < {:?}",
                    p.room,
                    prev_room
                );
                prev_width = p.width;
                prev_room = p.room;
            }
        }
        assert!(prev_width > preview_min(), "wide window reached > min");

        // Sweeping split ratio from symmetric (0.50/0.50) to uneven (0.30/0.70): preview width
        // and drag room must never jump wider as the narrower pane shrinks.
        let content = crate::theme::scaled_px(980.);
        let window = content + crate::theme::scaled_px(230.);
        let mut last =
            dock_shared_preview(window, content, &[0.50, 0.50], &wants, min_dock, user, None)
                .expect("fits at 0.50");
        for step in (30..50).rev() {
            let left = step as f32 / 100.;
            if let Some(p) = dock_shared_preview(
                window,
                content,
                &[left, 1. - left],
                &wants,
                min_dock,
                user,
                None,
            ) {
                assert!(p.width <= last.width, "width jumped at ratio={left}");
                assert!(p.room <= last.room, "room jumped at ratio={left}");
                last = p;
            }
        }
    }

    /// #1684, as File Explorer behaves: a dragged width is kept as a share of the room it was
    /// dragged in. Walking the window narrower and back, the list and the preview shrink together,
    /// the list never goes below its minimum, the preview hides once it can't keep its own
    /// minimum, and in the room it was dragged in the width is exactly the one dragged.
    #[test]
    fn a_dragged_preview_shrinks_with_the_window_and_comes_back() {
        let dragged = crate::theme::scaled_px(500.);
        let room = bare() + crate::theme::scaled_px(700.);
        let mut i = input(0.);
        i.wants_preview = true;
        i.preview_user = Some(dragged);
        i.preview_room = Some(room);
        let mut hidden = false;
        let mut shrunk = false;
        for share in [1., 0.8, 0.6, 0.3, 0.8, 1.] {
            i.bar = room * share;
            let f = fit(&i);
            if i.bar - preview_min() < bare() {
                assert!(!f.preview, "{share}: no room for the preview");
                hidden = true;
                continue;
            }
            assert!(f.preview, "{share}");
            assert!(
                i.bar - f.preview_w >= bare() - px(0.01),
                "{share}: the list's minimum"
            );
            if share < 1. {
                assert!(f.preview_w < dragged, "{share}: smaller with the window");
                shrunk = true;
            } else {
                assert_eq!(f.preview_w, dragged, "back in the room it was dragged in");
            }
        }
        assert!(hidden && shrunk);
        // The same width, a share of the room: the list and the preview keep their proportion
        // while the list is above its minimum.
        i.bar = room * 0.9;
        let f = fit(&i);
        let expected = dragged * 0.9;
        assert!(
            f.preview && (f.preview_w - expected).abs() <= px(0.01),
            "{f:?}"
        );
    }

    /// Columns are laid out left to right: the row is its padding, Name and each other column
    /// with the gap before it, so it ends where the last column does, whatever the pane's width.
    #[test]
    fn the_row_spans_exactly_the_columns() {
        let rest = others().iter().fold(px(0.), |s, w| s + col_gap() + *w);
        for room in [
            crate::theme::scaled_px(400.),
            crate::theme::scaled_px(900.),
            crate::theme::scaled_px(2400.),
        ] {
            let c = columns(room, Some(crate::theme::scaled_px(300.)), &others());
            assert_eq!(
                c.name,
                crate::theme::scaled_px(300.),
                "the user's width wins at {room:?}"
            );
            assert_eq!(
                c.row,
                row_pad_l() + crate::theme::scaled_px(300.) + rest + row_pad_r()
            );
        }
        // Each column's right edge (where its divider is) moves with the columns before it only.
        let narrow = columns(
            crate::theme::scaled_px(900.),
            Some(crate::theme::scaled_px(300.)),
            &others(),
        );
        let wide = columns(
            crate::theme::scaled_px(900.),
            Some(crate::theme::scaled_px(360.)),
            &others(),
        );
        assert_eq!(wide.row - narrow.row, crate::theme::scaled_px(60.));
    }

    /// Until the user sizes it, Name takes what the other columns leave, between its bounds: a
    /// wide window gets a roomy name and blank space after the columns, a narrow one the minimum
    /// (and scrolls sideways). A wider or an extra column takes its room from Name.
    #[test]
    fn the_default_name_width_follows_the_room() {
        let rest =
            others().iter().fold(px(0.), |s, w| s + col_gap() + *w) + row_pad_l() + row_pad_r();
        let mid = columns(rest + crate::theme::scaled_px(380.), None, &others());
        assert_eq!(mid.name, crate::theme::scaled_px(380.));
        assert_eq!(
            mid.row,
            rest + crate::theme::scaled_px(380.),
            "fills the room exactly"
        );
        let wide = columns(crate::theme::scaled_px(2400.), None, &others());
        assert_eq!(wide.name, theme::col_name_max());
        assert!(
            wide.row < crate::theme::scaled_px(2400.),
            "blank background after the columns"
        );
        let wider = [
            theme::col_modified(),
            theme::col_type(),
            crate::theme::scaled_px(200.),
        ];
        let c = columns(rest + crate::theme::scaled_px(380.), None, &wider);
        assert_eq!(
            c.name,
            crate::theme::scaled_px(380.) - (crate::theme::scaled_px(200.) - theme::col_size())
        );
        assert_eq!(
            c.row,
            rest + crate::theme::scaled_px(380.),
            "a wider Size still fits"
        );
        let more = [
            theme::col_modified(),
            theme::col_modified(),
            theme::col_type(),
            theme::col_size(),
        ];
        let c = columns(rest + crate::theme::scaled_px(420.), None, &more);
        assert_eq!(
            c.name,
            crate::theme::scaled_px(420.) - col_gap() - theme::col_modified()
        );
        assert_eq!(
            c.row,
            rest + crate::theme::scaled_px(420.),
            "so does an extra column"
        );
        let narrow = columns(crate::theme::scaled_px(300.), None, &others());
        assert_eq!(narrow.name, theme::col_name());
        assert!(
            narrow.row > crate::theme::scaled_px(300.),
            "wider than the pane: the list scrolls"
        );
    }

    /// Narrow panes keep every column in view as long as they can: the preview pane gives way
    /// first, narrowing to its minimum; then the list shrinks (its columns scroll) until its bare
    /// minimum, where the preview hides. It comes back at full width when there's room (#1006).
    #[test]
    fn narrow_panes_keep_their_columns_and_squeeze_the_preview() {
        let with_preview = |bar: Pixels| {
            let mut i = input(0.);
            i.bar = bar;
            i.window = bar + theme::sidebar_width();
            i.wants_preview = true;
            fit(&i)
        };
        let wide = with_preview(crate::theme::scaled_px(1400.));
        assert!(
            wide.preview && wide.preview_w == preview_width(crate::theme::scaled_px(1648.), None)
        );
        let at = comfy() + preview_w_min();
        let f = with_preview(at);
        assert!(f.preview && f.preview_w == preview_w_min(), "{f:?}");
        let f = with_preview(at - crate::theme::scaled_px(10.));
        assert!(
            f.preview && f.preview_w == preview_w_min() - crate::theme::scaled_px(10.),
            "{f:?}"
        );
        let f = with_preview(comfy() + preview_min());
        assert!(f.preview && f.preview_w == preview_min(), "{f:?}");
        // Past that the list shrinks while the preview stays at its minimum.
        let f = with_preview(comfy() + preview_min() - crate::theme::scaled_px(30.));
        assert!(f.preview && f.preview_w == preview_min(), "{f:?}");
        let f = with_preview(bare() + preview_min());
        assert!(f.preview && f.preview_w == preview_min(), "{f:?}");
        let f = with_preview(bare() + preview_min() - px(1.));
        assert!(!f.preview, "{f:?}");
        assert!(!fit(&input(1400.)).preview, "only when switched on");
    }

    /// Levels above the parent get room beside it one whole column at a time, once the current
    /// column has what it wants, and never more than there are.
    #[test]
    fn levels_fit_beside_the_parent_whole() {
        let beside = |list: f32, above| levels_beside(px(list), px(240.), px(300.), above);
        assert_eq!(beside(0., 4), 0, "before the first layout");
        assert_eq!(beside(779., 4), 0);
        assert_eq!(beside(780., 4), 1);
        assert_eq!(beside(1100., 4), 2);
        assert_eq!(beside(4000., 4), 4);
        assert_eq!(beside(4000., 0), 0);
        assert_eq!(levels_beside(px(900.), px(0.), px(300.), 4), 0);
    }

    /// Column view with a sized current column: the preview takes what the two columns leave,
    /// down to its minimum (the current column gives way after that), then hides. Unsized, the
    /// preview keeps its own width as before.
    #[test]
    fn column_view_preview_takes_what_the_columns_leave() {
        let columns = |bar: f32, current: Option<f32>| {
            let mut i = input(bar);
            i.details = false;
            i.columns_view = true;
            i.wants_preview = true;
            i.parent_w = crate::theme::scaled_px(240.);
            i.current_w = current.map(px);
            i
        };
        let f = fit(&columns(1400., Some(300.)));
        assert!(
            f.preview && f.preview_w == px(1400. - 4. - 240. - 300.),
            "{f:?}"
        );
        let f = fit(&columns(1400., None));
        assert_eq!(
            f.preview_w,
            preview_width(
                crate::theme::scaled_px(1400.) + theme::sidebar_width(),
                None
            )
        );
        // No room left for the preview's minimum: it stays at that while the list keeps its own.
        let f = fit(&columns(800., Some(400.)));
        assert!(f.preview && f.preview_w == preview_min(), "{f:?}");
        assert!(!fit(&columns(500., Some(400.))).preview);
        // A narrow current column is its own minimum, so a small pane keeps the preview.
        let f = fit(&columns(4. + 240. + 160. + 300., Some(160.)));
        assert!(
            f.preview && f.preview_w == crate::theme::scaled_px(300.),
            "{f:?}"
        );
        // Dragging stops where the preview would go below its minimum.
        let i = columns(1400., Some(260.));
        assert_eq!(current_room(&i), px(1400. - 4. - 240.) - preview_min());
        // The parent may take room until the current column is down to its own width.
        assert_eq!(
            parent_room(&i),
            crate::theme::scaled_px(1400.)
                - paper_margin()
                - crate::theme::scaled_px(260.)
                - preview_min()
        );
        assert_eq!(
            parent_room(&columns(1400., None)),
            crate::theme::scaled_px(1400.) - row_chrome() - name_min() - preview_min()
        );
        assert_eq!(parent_room(&columns(300., None)), view_column_min());
    }

    fn crumbs(widths: &[f32]) -> Vec<Pixels> {
        widths.iter().map(|w| px(*w)).collect()
    }

    /// Wide enough: the whole path shows, nothing collapses.
    #[test]
    fn crumbs_show_in_full_when_they_fit() {
        let w = crumbs(&[40., 80., 80., 80., 120.]);
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(400.),
                crate::theme::scaled_px(30.)
            ),
            None
        );
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(1000.),
                crate::theme::scaled_px(30.)
            ),
            None
        );
        // A drive alone has nothing to hide.
        assert_eq!(
            collapse_crumbs(
                &crumbs(&[900.]),
                crate::theme::scaled_px(100.),
                crate::theme::scaled_px(30.)
            ),
            None
        );
    }

    /// A folder right under a drive: the drive goes when the two don't fit (D#620).
    #[test]
    fn two_crumbs_give_up_the_drive() {
        let fit = |avail| {
            collapse_crumbs(
                &crumbs(&[90., 80.]),
                crate::theme::scaled_px(avail),
                crate::theme::scaled_px(30.),
            )
        };
        assert_eq!(fit(170.), None);
        assert_eq!(fit(169.), Some(0..1));
        assert_eq!(fit(20.), Some(0..1));
    }

    /// The blank end gives up its spare width whenever the full path would otherwise truncate or
    /// collapse, and stays full width when the path already fits untruncated (#366).
    #[test]
    fn the_blank_end_gives_way_to_a_short_name() {
        let fit = |full: &[f32], cap16: &[f32], min: &[f32], avail| {
            let (plan, tight) = fit_crumbs(
                &crumbs(full),
                &crumbs(cap16),
                &crumbs(min),
                crate::theme::scaled_px(avail),
                crate::theme::scaled_px(36.),
                crate::theme::scaled_px(32.),
            );
            (plan.hidden, tight)
        };
        // C: › Game (short current folder, min == cap16 == full)
        assert_eq!(
            fit(&[29., 72.], &[29., 72.], &[29., 72.], 101.),
            (None, false)
        );
        assert_eq!(
            fit(&[29., 72.], &[29., 72.], &[29., 72.], 76.),
            (None, true),
            "both fit once the blank end gives up its spare"
        );
        assert_eq!(
            fit(&[29., 72.], &[29., 72.], &[29., 72.], 60.),
            (Some(0..1), true)
        );
        // A path that overflows `avail` always reclaims the blank end so parents get full room.
        assert_eq!(
            fit(
                &[29., 90., 90., 72.],
                &[29., 90., 90., 72.],
                &[29., 46., 46., 72.],
                180.,
            ),
            (None, true),
            "parents stay visible instead of collapsing once spare is reclaimed"
        );
        // A long current folder that truncates reclaims the blank end too.
        assert_eq!(
            fit(&[29., 900.], &[29., 160.], &[29., 160.], 400.),
            (None, true)
        );
    }

    /// Parents truncate cleanly before collapsing into "…"; short parents stay untruncated while
    /// long ones share truncation up to their 16-char cap before expanding past 16 chars, and the
    /// current folder always expands to full width ahead of ancestors (#366).
    #[test]
    fn parents_truncate_before_collapsing_and_protect_current_floor() {
        // C: (24), very_long_parent_a (210, cap16=140, min=46), dev (44, cap16=44, min=44),
        // medium_parent_b (110, cap16=110, min=46), current_long_folder (220, cap16=150, min=150)
        let full = crumbs(&[24., 210., 44., 110., 220.]);
        let cap16 = crumbs(&[24., 140., 44., 110., 150.]);
        let min = crumbs(&[24., 46., 44., 46., 150.]);
        let more = px(36.);

        // Total full = 608: fits completely -> no hidden, no caps.
        let p = plan_crumbs(&full, &cap16, &min, px(608.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps, vec![None; 5]);

        // Avail = 560: Priority 1 gives full current (220), Priority 2 reaches cap16 on every
        // parent (24+140+44+110=318, total 538), Priority 3 gives leftover 22px to >16-char
        // very_long_parent_a (140 -> 162) while medium_parent_b stays full (110).
        let p = plan_crumbs(&full, &cap16, &min, px(560.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps[0], None);
        assert_eq!(p.caps[1], Some(px(162.)));
        assert_eq!(p.caps[2], None);
        assert_eq!(p.caps[3], None, "110px parent fits in full within cap16");
        assert_eq!(p.caps[4], None, "current folder stays full");

        // Avail = 460: Priority 1 gives full current (220), C: (24) & dev (44) stay full;
        // remaining 172 splits evenly between very_long_parent_a and medium_parent_b (86 each).
        let p = plan_crumbs(&full, &cap16, &min, px(460.), more);
        assert_eq!(p.hidden, None, "full hierarchy visible without ellipsis");
        assert_eq!(p.caps[0], None, "drive untruncated");
        assert_eq!(p.caps[2], None, "short ancestor dev stays untruncated");
        assert_eq!(
            p.caps[4], None,
            "current folder stays full while ancestors shrink"
        );
        assert_eq!(p.caps[1], Some(px(86.)));
        assert_eq!(p.caps[3], Some(px(86.)));

        // Avail = 340 (between sum(min)=310 and sum(min_ancestors)+full_last=380):
        // all ancestors at min, current folder expands to 180 (> 16-char floor 150), zero "…" collapse.
        let p = plan_crumbs(&full, &cap16, &min, px(340.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps[1], Some(px(46.)));
        assert_eq!(p.caps[2], None);
        assert_eq!(p.caps[3], Some(px(46.)));
        assert_eq!(p.caps[4], Some(px(180.)));

        // Avail = 290 (< sum(min)=310): only now collapses a middle parent into "…", keeping
        // the current folder >= its 16-char floor (150).
        let p = plan_crumbs(&full, &cap16, &min, px(290.), more);
        assert!(
            p.hidden.is_some(),
            "collapses only when min widths overflow"
        );
        assert!(
            p.caps[4].unwrap_or(full[4]) >= px(150.),
            "current folder respects 16-char floor: {:?}",
            p.caps[4]
        );
    }

    /// Priority 2 water-fills every `>16`-char parent up to `cap16` before Priority 3 expands any
    /// parent past 16 chars (#366).
    #[test]
    fn priority_two_caps_all_long_parents_at_16_before_expanding_past() {
        // C: (24), long_a (220, cap16=140, min=46), long_b (260, cap16=140, min=46), cur (80)
        let full = crumbs(&[24., 220., 260., 80.]);
        let cap16 = crumbs(&[24., 140., 140., 80.]);
        let min = crumbs(&[24., 46., 46., 80.]);
        let more = px(36.);

        // Avail = 384: C:(24) + cur(80) = 104, remaining 280 splits 140/140 (exact cap16).
        let p = plan_crumbs(&full, &cap16, &min, px(384.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps[1], Some(px(140.)));
        assert_eq!(p.caps[2], Some(px(140.)));
        assert_eq!(p.caps[3], None);

        // Avail = 424: Priority 2 fills both to 140 first, then Priority 3 splits the extra 40
        // evenly (160/160).
        let p = plan_crumbs(&full, &cap16, &min, px(424.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps[1], Some(px(160.)));
        assert_eq!(p.caps[2], Some(px(160.)));
        assert_eq!(p.caps[3], None);
    }

    /// Edge cases: ultra-narrow/negative budget leaves the current folder uncapped for flexbox,
    /// `hidden.start == 0` deducts the omitted leading chevron from `"…"`, and a 2-segment path
    /// with a root narrower than bare `"…"` (e.g. Linux `"/"`) keeps the root visible (#366).
    #[test]
    fn crumb_plan_handles_narrow_budgets_root_collapse_and_short_root() {
        let chev = super::super::path_bar::crumb_chevron_w();
        let more = chev + px(22.);

        // Single segment overflowing avail: left uncapped for flexbox instead of clamping to 0.
        let p = plan_crumbs(
            &crumbs(&[200.]),
            &crumbs(&[140.]),
            &crumbs(&[140.]),
            px(0.),
            more,
        );
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps, vec![None]);

        // Deep path with negative avail (e.g. narrow bar with search tag): collapses ancestors
        // and leaves current folder uncapped so flexbox shares space with the tag.
        let full = crumbs(&[24., 90., 90., 120.]);
        let min = crumbs(&[24., 46., 46., 120.]);
        let p = plan_crumbs(&full, &full, &min, px(-40.), more);
        assert_eq!(p.hidden, Some(0..3));
        assert_eq!(p.caps[3], None);

        // `hidden.start == 0`: bare "…" takes `more - chev` (= 22 px), so avail = 162 leaves
        // 140 px for the current folder (between min 120 and full 200).
        let full = crumbs(&[24., 90., 90., 200.]);
        let cap16 = crumbs(&[24., 90., 90., 120.]);
        let min = crumbs(&[24., 46., 46., 120.]);
        let p = plan_crumbs(&full, &cap16, &min, px(162.), more);
        assert_eq!(p.hidden, Some(0..3));
        assert_eq!(p.caps[3], Some(px(140.)));

        // 2-segment path where root (13 px, like "/") is narrower than bare "…" (22 px):
        // do not replace "/" with wider "…".
        let full = crumbs(&[13., 200.]);
        let min = crumbs(&[13., 140.]);
        assert_eq!(collapse_crumbs(&min, px(120.), more), None);
        let p = plan_crumbs(&full, &min, &min, px(120.), more);
        assert_eq!(p.hidden, None);
        assert_eq!(p.caps, vec![None, None]);
    }

    /// Too narrow: levels collapse from the middle, keeping the drive and the current folder.
    #[test]
    fn crumbs_collapse_from_the_middle() {
        let w = crumbs(&[40., 80., 80., 80., 80., 120.]);
        // Hiding one middle level is enough.
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(450.),
                crate::theme::scaled_px(30.)
            ),
            Some(2..3)
        );
        // Then it grows outwards, alternating, towards the drive first.
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(370.),
                crate::theme::scaled_px(30.)
            ),
            Some(1..3)
        );
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(300.),
                crate::theme::scaled_px(30.)
            ),
            Some(1..4)
        );
        // Only the drive, "…" and the current folder fit.
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(190.),
                crate::theme::scaled_px(30.)
            ),
            Some(1..5)
        );
        // Not even that: the drive goes too, leaving "… › current folder".
        assert_eq!(
            collapse_crumbs(
                &w,
                crate::theme::scaled_px(50.),
                crate::theme::scaled_px(30.)
            ),
            Some(0..5)
        );
    }
}

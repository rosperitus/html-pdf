//! Flex rows (CSS Flexbox §9: one line, or several with `flex-wrap`) and
//! grids with explicit columns (CSS Grid §7.2, rows placed automatically).
//!
//! Every item lays out in a flow of its own that starts at the top of its
//! line, so a tall item breaks across pages line by line, like the rest of
//! the document. The line ends below its tallest item.

use super::table::distribute;
use super::{Ctx, EPS, Flow, Item};
use crate::css::{Align, Display, FlexDirection, Justify, Length, Track, TrackSize};
use crate::html::NodeData;
use crate::style::Size;

/// Grid columns beyond this are dropped.
const MAX_COLUMNS: usize = 1000;

/// A flex or grid item: an element, or a run of text nodes in an anonymous box.
enum Child {
    Node(usize),
    Text(Vec<usize>),
}

/// An item's place on its line.
struct Cell {
    child: usize,
    x: f32,
    w: f32,
    align: Align,
}

/// Main-axis sizes of one item, in points of its margin box.
#[derive(Clone, Copy)]
struct Sizes {
    basis: f32,
    min: f32,
    /// `max-width`, or infinity; never below `min`.
    max: f32,
    grow: f32,
    shrink: f32,
    /// `margin-left: auto`, `margin-right: auto`.
    auto: (bool, bool),
}

fn length(l: Length, w: f32) -> f32 {
    match l {
        Length::Pt(v) => v,
        Length::Percent(p) => p * w / 100.0,
        _ => 0.0,
    }
}

fn size(v: Size, w: f32) -> f32 {
    match v {
        Size::Pt(p) => p,
        Size::Percent(p) => p * w / 100.0,
        Size::Auto => 0.0,
    }
}

/// Final margin-box main sizes for `avail` points (CSS Flexbox §9.7).
fn resolve_flexible(items: &[Sizes], avail: f32) -> Vec<f32> {
    let n = items.len();
    let hyp: Vec<f32> = items
        .iter()
        .map(|i| i.basis.min(i.max).max(i.min))
        .collect();
    let growing = hyp.iter().sum::<f32>() < avail;
    let mut size = hyp.clone();
    let mut frozen: Vec<bool> = items
        .iter()
        .map(|i| {
            if growing {
                i.grow == 0.0
            } else {
                i.shrink == 0.0
            }
        })
        .collect();
    // Each round freezes at least one item, or ends.
    for _ in 0..=n {
        let used: f32 = (0..n)
            .map(|i| if frozen[i] { size[i] } else { items[i].basis })
            .sum();
        let free = avail - used;
        let open: Vec<usize> = (0..n).filter(|&i| !frozen[i]).collect();
        if open.is_empty() {
            break;
        }
        let weight = |i: usize| {
            if growing {
                items[i].grow
            } else {
                items[i].shrink * items[i].basis
            }
        };
        let total: f32 = open.iter().map(|&i| weight(i)).sum();
        // Sum of clamped minus unclamped sizes: positive means min
        // violations win and only those freeze, negative the max ones.
        let mut violation = 0.0;
        let mut clamped = Vec::new();
        for &i in &open {
            let share = if total > 0.0 {
                free * weight(i) / total
            } else {
                0.0
            };
            let target = items[i].basis + share;
            size[i] = target.min(items[i].max).max(items[i].min);
            if size[i] != target {
                violation += size[i] - target;
                clamped.push((i, size[i] > target));
            }
        }
        if clamped.is_empty() {
            break;
        }
        for (i, is_min) in clamped {
            if violation == 0.0 || (violation > 0.0) == is_min {
                frozen[i] = true;
            }
        }
    }
    size
}

/// Left edges for items of `sizes` on a line `avail` wide starting at `x`:
/// auto margins take the free space first, then `justify-content` does.
fn positions(
    sizes: &[f32],
    auto: &[(bool, bool)],
    gap: f32,
    avail: f32,
    justify: Justify,
) -> Vec<f32> {
    let n = sizes.len();
    let used = sizes.iter().sum::<f32>() + gap * n.saturating_sub(1) as f32;
    let free = (avail - used).max(0.0);
    let autos = auto
        .iter()
        .map(|(l, r)| usize::from(*l) + usize::from(*r))
        .sum::<usize>();
    let (mut start, mut between) = (0.0, 0.0);
    let mut per_auto = 0.0;
    if autos > 0 {
        per_auto = free / autos as f32;
    } else {
        let k = n as f32;
        match justify {
            Justify::Start => {}
            Justify::End => start = free,
            Justify::Center => start = free / 2.0,
            Justify::SpaceBetween if n > 1 => between = free / (k - 1.0),
            Justify::SpaceBetween => {}
            Justify::SpaceAround => {
                between = free / k;
                start = between / 2.0;
            }
            Justify::SpaceEvenly => {
                between = free / (k + 1.0);
                start = between;
            }
        }
    }
    let mut out = Vec::with_capacity(n);
    let mut pen = start;
    for (i, w) in sizes.iter().enumerate() {
        let (l, r) = auto.get(i).copied().unwrap_or_default();
        if l {
            pen += per_auto;
        }
        out.push(pen);
        pen += w + gap + between;
        if r {
            pen += per_auto;
        }
    }
    out
}

impl Ctx<'_> {
    /// Items of a flex or grid container in `order`, then document order.
    fn flex_children(&self, id: usize) -> Vec<Child> {
        let dom = self.dom;
        let mut out = Vec::new();
        let mut run = Vec::new();
        let flush = |run: &mut Vec<usize>, out: &mut Vec<Child>| {
            let visible = run.iter().any(|&t| {
                matches!(dom.nodes.get(t).map(|n| &n.data),
                    Some(NodeData::Text(s)) if !s.chars().all(char::is_whitespace))
            });
            if visible {
                out.push(Child::Text(std::mem::take(run)));
            }
            run.clear();
        };
        for &c in dom.nodes.get(id).map_or(&[][..], |n| &n.children) {
            match dom.nodes.get(c).map(|n| &n.data) {
                Some(NodeData::Element(_)) if self.style(c).display != Display::None => {
                    flush(&mut run, &mut out);
                    out.push(Child::Node(c));
                }
                Some(NodeData::Text(_)) => run.push(c),
                _ => {}
            }
        }
        flush(&mut run, &mut out);
        out.sort_by_key(|c| match c {
            Child::Node(n) => self.style(*n).flex.order,
            Child::Text(_) => 0,
        });
        out
    }

    /// Margin-box min- and max-content widths of an item.
    fn child_widths(&mut self, child: &Child) -> (f32, f32) {
        match child {
            Child::Node(c) => self.block_widths(*c),
            Child::Text(run) => self.inline_widths(run),
        }
    }

    /// Min- and max-content widths of a flex or grid container's content.
    pub(super) fn flex_widths(&mut self, id: usize) -> (f32, f32) {
        let s = self.style(id);
        let children = self.flex_children(id);
        let widths: Vec<(f32, f32)> = children.iter().map(|c| self.child_widths(c)).collect();
        let gap = size(s.flex.column_gap, 0.0);
        let gaps = |n: usize| gap * n.saturating_sub(1) as f32;
        if s.display == Display::Grid {
            let tracks = &s.flex.columns.tracks;
            let n = tracks.len().max(1);
            let mut cols = vec![(0.0f32, 0.0f32); n];
            for (i, (a, b)) in widths.iter().enumerate() {
                if let Some(c) = cols.get_mut(i % n) {
                    *c = (c.0.max(*a), c.1.max(*b));
                }
            }
            for (c, t) in cols.iter_mut().zip(tracks) {
                if let TrackSize::Len(Length::Pt(v)) = t.max {
                    *c = (v, v);
                }
            }
            let (a, b): (f32, f32) = cols.iter().fold((0.0, 0.0), |(a, b), c| (a + c.0, b + c.1));
            return (a + gaps(n), b + gaps(n));
        }
        if s.flex.direction.is_column() {
            let col = |f: fn(&(f32, f32)) -> f32| widths.iter().map(f).fold(0.0, f32::max);
            return (col(|w| w.0), col(|w| w.1));
        }
        let n = widths.len();
        let max = widths.iter().map(|w| w.1).sum::<f32>() + gaps(n);
        let min = if s.flex.wrap {
            widths.iter().map(|w| w.0).fold(0.0, f32::max)
        } else {
            widths.iter().map(|w| w.0).sum::<f32>() + gaps(n)
        };
        (min, max.max(min))
    }

    fn flex_sizes(&mut self, child: &Child, w: f32) -> Sizes {
        let (bmin, bmax) = self.child_widths(child);
        let Child::Node(c) = *child else {
            return Sizes {
                basis: bmax,
                min: bmin,
                max: f32::INFINITY,
                grow: 0.0,
                shrink: 1.0,
                auto: (false, false),
            };
        };
        let s = self.style(c);
        let edges =
            s.border_width[1] + s.border_width[3] + size(s.padding[1], w) + size(s.padding[3], w);
        let margins = size(s.margin[1], w) + size(s.margin[3], w);
        let outer = |v: f32| if s.border_box { v.max(edges) } else { v + edges } + margins;
        let basis = match (s.flex.basis, s.width) {
            (Size::Auto, Size::Auto) => bmax,
            (Size::Auto, v) | (v, _) => outer(size(v, w)),
        };
        // The automatic minimum: no narrower than the content, or than the
        // specified width when that is smaller (CSS Flexbox §4.5).
        let replaced = self
            .dom
            .element(c)
            .is_some_and(|e| e.tag == "img" || e.tag == "svg");
        let max = match s.max_width {
            Size::Auto => f32::INFINITY,
            v => outer(size(v, w)),
        };
        let min = if s.min_width != Size::Auto {
            outer(size(s.min_width, w))
        } else if s.width == Size::Auto || replaced {
            bmin.min(max)
        } else {
            let content = self.content_widths(c).0 + edges + margins;
            content.min(bmin).min(max)
        };
        Sizes {
            basis,
            min,
            max: max.max(min),
            grow: s.flex.grow,
            shrink: s.flex.shrink,
            auto: (s.margin[3] == Size::Auto, s.margin[1] == Size::Auto),
        }
    }

    /// Lays out a flex row container's items in a content box at `x`, `w`
    /// wide; `height` is its definite content height, if any.
    pub(super) fn flex(&mut self, id: usize, x: f32, w: f32, height: Option<f32>, flow: &mut Flow) {
        let s = self.style(id);
        let children = self.flex_children(id);
        if children.is_empty() {
            return;
        }
        let gap = size(s.flex.column_gap, w);
        let row_gap = size(s.flex.row_gap, w);
        let sizes: Vec<Sizes> = children.iter().map(|c| self.flex_sizes(c, w)).collect();

        // Break into lines by hypothetical sizes.
        let mut lines: Vec<Vec<usize>> = vec![Vec::new()];
        let mut used = 0.0;
        for (i, sz) in sizes.iter().enumerate() {
            let hyp = sz.basis.min(sz.max).max(sz.min);
            if let Some(line) = lines.last_mut() {
                if s.flex.wrap && !line.is_empty() && used + gap + hyp > w + EPS {
                    lines.push(vec![i]);
                    used = hyp;
                } else {
                    used += if line.is_empty() { hyp } else { gap + hyp };
                    line.push(i);
                }
            }
        }

        flow.resolve();
        let single = lines.len() == 1;
        let mut top = flow.y;
        for (n, line) in lines.iter().enumerate() {
            let line_sizes: Vec<Sizes> =
                line.iter().filter_map(|&i| sizes.get(i)).copied().collect();
            let avail = w - gap * line.len().saturating_sub(1) as f32;
            let main = resolve_flexible(&line_sizes, avail);
            let autos: Vec<(bool, bool)> = line_sizes.iter().map(|s| s.auto).collect();
            let lefts = positions(&main, &autos, gap, w, s.flex.justify);
            let reverse = s.flex.direction == FlexDirection::RowReverse;
            let cells: Vec<Cell> = line
                .iter()
                .zip(main.iter().zip(&lefts))
                .map(|(&i, (&mw, &left))| {
                    let align = match children.get(i) {
                        Some(Child::Node(c)) => self.style(*c).flex.align_self,
                        _ => None,
                    }
                    .unwrap_or(s.flex.align_items);
                    // Row-reverse mirrors the line: main-start is on the right.
                    let left = if reverse { w - left - mw } else { left };
                    Cell {
                        child: i,
                        x: x + left,
                        w: mw.max(0.0),
                        align,
                    }
                })
                .collect();
            let min_h = if single { height.unwrap_or(0.0) } else { 0.0 };
            let bottom = self.place_line(id, &children, &cells, top, min_h, flow);
            top = if n + 1 < lines.len() {
                bottom + row_gap
            } else {
                bottom
            };
        }
        flow.y = top;
    }

    /// Lays out a column flex container's items in a content box at `x`,
    /// `w` wide. Items stack in the page flow, so they break across pages
    /// like blocks, but their margins do not collapse; `align-items` places
    /// them across.
    // ponytail: no flex-grow/shrink or justify-content along the column; add when a definite height needs filling
    pub(super) fn flex_column(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) {
        let s = self.style(id);
        let mut children = self.flex_children(id);
        if s.flex.direction == FlexDirection::ColumnReverse {
            children.reverse();
        }
        let gap = size(s.flex.row_gap, w);
        flow.resolve();
        for (n, child) in children.iter().enumerate() {
            if n > 0 {
                flow.y += gap;
            }
            let align = match child {
                Child::Node(c) => self.style(*c).flex.align_self,
                Child::Text(_) => None,
            }
            .unwrap_or(s.flex.align_items);
            let percent =
                matches!(child, Child::Node(c) if matches!(self.style(*c).width, Size::Percent(_)));
            // Anything but stretch shrinks the item to fit its content.
            let (left, cw) = if align == Align::Stretch || percent {
                (0.0, w)
            } else {
                let cw = self.child_widths(child).1.min(w);
                let free = w - cw;
                match align {
                    Align::Center => (free / 2.0, cw),
                    Align::End => (free, cw),
                    _ => (0.0, cw),
                }
            };
            match child {
                Child::Node(c) => {
                    self.block(*c, x + left, cw, flow);
                }
                Child::Text(run) => {
                    self.inline(id, run, x + left, cw, flow);
                }
            }
            flow.resolve();
        }
    }

    /// Lays out the cells of one flex line or grid row from `top`, aligns
    /// them in its height, and returns its bottom.
    fn place_line(
        &mut self,
        container: usize,
        children: &[Child],
        cells: &[Cell],
        top: f32,
        min_h: f32,
        flow: &mut Flow,
    ) -> f32 {
        struct Done {
            items: (usize, usize),
            slots: Option<super::BoxSlots>,
            bottom: f32,
            fixed_height: bool,
        }
        let mut done = Vec::with_capacity(cells.len());
        let mut lines = Vec::new();
        for cell in cells {
            let mut sub = Flow {
                y: top,
                page_h: flow.page_h,
                first_top: flow.first_top,
                ..Flow::default()
            };
            let start = self.items.len();
            let (slots, fixed_height) = match children.get(cell.child) {
                Some(Child::Node(c)) => {
                    let outer = self.flex_item.replace(*c);
                    self.block(*c, cell.x, cell.w, &mut sub);
                    self.flex_item = outer;
                    (Some(self.last_box), self.style(*c).height != Size::Auto)
                }
                Some(Child::Text(run)) => {
                    self.inline(container, run, cell.x, cell.w, &mut sub);
                    (None, false)
                }
                None => (None, false),
            };
            let bottom = sub.y + sub.collapsed().max(0.0);
            lines.append(&mut sub.line_tops);
            done.push(Done {
                items: (start, self.items.len()),
                slots,
                bottom,
                fixed_height,
            });
        }
        let line_bottom = done.iter().map(|d| d.bottom).fold(top + min_h, f32::max);
        for (cell, d) in cells.iter().zip(&done) {
            let free = line_bottom - d.bottom;
            if free <= EPS {
                continue;
            }
            match cell.align {
                Align::Stretch => {
                    if let Some(b) = d.slots.filter(|_| !d.fixed_height) {
                        self.stretch(b, free);
                    }
                }
                Align::Start => {}
                // ponytail: shifting ignores page breaks inside the item
                Align::Center => self.shift(d.items, free / 2.0),
                Align::End => self.shift(d.items, free),
            }
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        flow.line_tops.extend(lines);
        line_bottom
    }

    /// Makes a box's background and side borders `by` taller and moves its
    /// bottom border down.
    fn stretch(&mut self, b: super::BoxSlots, by: f32) {
        let Some(rects) = self.items.get_mut(b.deco..b.deco + b.count) else {
            return;
        };
        for item in rects {
            if let Item::Rect { y, h, .. } | Item::Round { y, h, .. } | Item::Dashed { y, h, .. } =
                item
                && (*y + *h - b.bottom).abs() < EPS
            {
                if (*y - b.top).abs() < EPS {
                    *h += by;
                } else {
                    *y += by;
                }
            }
        }
    }

    fn shift(&mut self, (start, end): (usize, usize), dy: f32) {
        if let Some(items) = self.items.get_mut(start..end) {
            for item in items {
                item.shift(0.0, dy);
            }
        }
    }

    /// Lays out a grid container's items row by row in a content box at
    /// `x`, `w` wide.
    pub(super) fn css_grid(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) {
        let s = self.style(id);
        let children = self.flex_children(id);
        if children.is_empty() {
            return;
        }
        let gap = size(s.flex.column_gap, w);
        let row_gap = size(s.flex.row_gap, w);
        let template = s.flex.columns.clone();
        let mut tracks: Vec<Track> = template.tracks.clone();
        if let Some((at, list)) = &template.auto_repeat {
            // As many repetitions as fit at their fixed or minimum sizes.
            let fixed = |t: &Track| match (t.min, t.max) {
                (Some(l), _) | (None, TrackSize::Len(l)) => length(l, w),
                _ => 0.0,
            };
            let others: f32 = tracks.iter().map(|t| fixed(t) + gap).sum();
            let one: f32 = list.iter().map(|t| fixed(t) + gap).sum();
            let room = w + gap - others;
            let count = if one > 0.0 {
                ((room / one).floor() as usize).max(1)
            } else {
                1
            };
            let count = count.min(MAX_COLUMNS / list.len().max(1));
            let at = (*at).min(tracks.len());
            let repeated: Vec<Track> = (0..count).flat_map(|_| list.iter().copied()).collect();
            tracks.splice(at..at, repeated);
        }
        if tracks.is_empty() {
            tracks.push(Track {
                min: None,
                max: TrackSize::Auto,
            });
        }
        // Named areas wider than the template add auto columns.
        let areas = s.flex.areas.clone();
        let area_cols = areas.as_ref().and_then(|a| a.first()).map_or(0, Vec::len);
        while tracks.len() < area_cols.min(MAX_COLUMNS) {
            tracks.push(Track {
                min: None,
                max: TrackSize::Auto,
            });
        }
        let n = tracks.len();
        let explicit = areas
            .as_ref()
            .map_or(0, |a| a.len())
            .max(s.flex.rows.tracks.len());
        let rows = self.grid_place(&children, (n, explicit), areas.as_deref());
        // Column widths: fixed, then auto from content, then fr from the rest.
        let mut content = vec![(0.0f32, 0.0f32); n];
        for &(i, c, span) in rows.iter().flatten() {
            if span == 1
                && let Some(child) = children.get(i)
            {
                let (a, b) = self.child_widths(child);
                if let Some(slot) = content.get_mut(c) {
                    *slot = (slot.0.max(a), slot.1.max(b));
                }
            }
        }
        let avail = (w - gap * (n - 1) as f32).max(0.0);
        let floor = |t: &Track, c: f32| t.min.map_or(c, |l| length(l, w));
        let mut widths = vec![0.0f32; n];
        let mut auto = Vec::new();
        let mut fr = Vec::new();
        for (i, t) in tracks.iter().enumerate() {
            let (cmin, cmax) = content.get(i).copied().unwrap_or_default();
            match t.max {
                TrackSize::Len(l) => {
                    widths[i] = length(l, w).max(t.min.map_or(0.0, |m| length(m, w)))
                }
                TrackSize::Auto => auto.push((i, floor(t, cmin), cmax.max(floor(t, cmin)))),
                TrackSize::Fr(f) => fr.push((i, f, floor(t, cmin))),
            }
        }
        let fixed: f32 = widths.iter().sum();
        let fr_min: f32 = fr.iter().map(|f| f.2).sum();
        let mins: Vec<f32> = auto.iter().map(|a| a.1).collect();
        let maxes: Vec<f32> = auto.iter().map(|a| a.2).collect();
        let room = (avail - fixed - fr_min).max(0.0);
        // Without fr tracks, auto ones take the leftover; with them, fr do.
        let auto_room = if fr.is_empty() {
            room
        } else {
            room.min(maxes.iter().sum())
        };
        for (a, wd) in auto.iter().zip(distribute(&mins, &maxes, auto_room)) {
            widths[a.0] = wd;
        }
        let total_fr: f32 = fr.iter().map(|f| f.1).sum();
        let left = (avail - widths.iter().sum::<f32>()).max(0.0);
        for &(i, f, min) in &fr {
            let share = if total_fr > 0.0 {
                left * f / total_fr
            } else {
                0.0
            };
            widths[i] = share.max(min);
        }
        let mut col_x = Vec::with_capacity(n + 1);
        let mut pen = x;
        for wd in &widths {
            col_x.push(pen);
            pen += wd + gap;
        }
        col_x.push(pen);

        // Row heights from grid-template-rows: lengths are minimums.
        // ponytail: fr rows are auto, and an item spanning rows sits in its first one
        let row_min = |r: usize| match s.flex.rows.tracks.get(r) {
            Some(Track {
                max: TrackSize::Len(l),
                ..
            }) => length(*l, 0.0),
            Some(Track { min: Some(l), .. }) => length(*l, 0.0),
            _ => 0.0,
        };
        flow.resolve();
        let mut top = flow.y;
        for (r, row) in rows.iter().enumerate() {
            let cells: Vec<Cell> = row
                .iter()
                .map(|&(i, c, span)| {
                    let start = col_x.get(c).copied().unwrap_or(pen);
                    let end = col_x.get(c + span).copied().unwrap_or(pen) - gap;
                    let align = match children.get(i) {
                        Some(Child::Node(n)) => self.style(*n).flex.align_self,
                        _ => None,
                    }
                    .unwrap_or(s.flex.align_items);
                    Cell {
                        child: i,
                        x: start,
                        w: (end - start).max(0.0),
                        align,
                    }
                })
                .collect();
            let bottom = if cells.is_empty() {
                top + row_min(r)
            } else {
                self.place_line(id, &children, &cells, top, row_min(r), flow)
            };
            top = if r + 1 < rows.len() {
                bottom + row_gap
            } else {
                bottom
            };
        }
        flow.y = top;
    }
}

impl Ctx<'_> {
    /// Places grid items: in named areas, on the lines they give, else in the
    /// next free cells row by row (CSS Grid §8.5, sparse). Each row lists its
    /// items as (child, column, column span).
    fn grid_place(
        &self,
        children: &[Child],
        (n, explicit_rows): (usize, usize),
        areas: Option<&[Vec<String>]>,
    ) -> Vec<Vec<(usize, usize, usize)>> {
        // Rows past this many are folded back.
        let max_rows = children
            .len()
            .saturating_add(explicit_rows)
            .saturating_add(100);
        let area = |name: &str| -> Option<(usize, usize, usize, usize)> {
            let areas = areas?;
            let cells = areas.iter().enumerate().flat_map(|(r, row)| {
                row.iter()
                    .enumerate()
                    .filter(|(_, c)| *c == name)
                    .map(move |(c, _)| (r, c))
            });
            let (mut r0, mut c0, mut r1, mut c1) = (usize::MAX, usize::MAX, 0, 0);
            for (r, c) in cells {
                (r0, c0, r1, c1) = (r0.min(r), c0.min(c), r1.max(r + 1), c1.max(c + 1));
            }
            (r1 > 0).then(|| (r0, r1 - r0, c0, c1 - c0))
        };
        // Lines are 1-based; negative ones count from the end line.
        let span_of = |p: crate::css::GridPlacement, count: usize, limit: usize| {
            let line = |l: i32| -> usize {
                let l = if l < 0 { count as i32 + 2 + l } else { l };
                (l.max(1) as usize - 1).min(limit)
            };
            let start = p.start.map(line);
            let span = match (start, p.end.map(line)) {
                (Some(a), Some(b)) if b > a => b - a,
                _ => p.span as usize,
            }
            .clamp(1, limit.max(1));
            (start.map(|a| a.min(limit.saturating_sub(span))), span)
        };
        let mut taken: Vec<Vec<bool>> = Vec::new();
        let mut rows: Vec<Vec<(usize, usize, usize)>> = Vec::new();
        let mut cursor = (0usize, 0usize);
        let free = |taken: &Vec<Vec<bool>>, r: usize, c: usize, rs: usize, cs: usize| {
            (r..r + rs).all(|r| {
                (c..c + cs).all(|c| {
                    !taken
                        .get(r)
                        .and_then(|row| row.get(c))
                        .copied()
                        .unwrap_or(false)
                })
            })
        };
        for (i, child) in children.iter().enumerate() {
            let fs = match child {
                Child::Node(c) => Some(&self.style(*c).flex),
                Child::Text(_) => None,
            };
            let named = fs.and_then(|f| f.area.as_deref()).and_then(area);
            let (row, rspan, col, cspan) = match (named, fs) {
                (Some((r, rs, c, cs)), _) => (Some(r), rs, Some(c), cs),
                (None, Some(f)) => {
                    let (c, cs) = span_of(f.column, n, n);
                    let (r, rs) = span_of(f.row, explicit_rows, max_rows);
                    (r, rs, c, cs)
                }
                (None, None) => (None, 1, None, 1),
            };
            let cspan = cspan.min(n);
            let (r, c) = match (row, col) {
                (Some(r), Some(c)) => (r, c),
                (Some(r), None) => {
                    let c = (0..=n - cspan)
                        .find(|&c| free(&taken, r, c, rspan, cspan))
                        .unwrap_or(0);
                    (r, c)
                }
                (None, fixed) => {
                    let (mut r, mut c) = cursor;
                    loop {
                        let at = fixed.unwrap_or(c);
                        let fits =
                            at + cspan <= n && (fixed.is_none() || r > cursor.0 || at >= cursor.1);
                        if fits && free(&taken, r, at, rspan, cspan) {
                            break (r, at);
                        }
                        if fixed.is_none() && c + cspan < n {
                            c += 1;
                        } else {
                            r += 1;
                            c = 0;
                        }
                        if r > max_rows {
                            break (r, at.min(n - cspan));
                        }
                    }
                }
            };
            let r = r.min(max_rows);
            if row.is_none() {
                cursor = (r, c + cspan);
            }
            while taken.len() < r + rspan {
                taken.push(vec![false; n]);
            }
            for row in taken.iter_mut().skip(r).take(rspan) {
                for cell in row.iter_mut().skip(c).take(cspan) {
                    *cell = true;
                }
            }
            while rows.len() <= r {
                rows.push(Vec::new());
            }
            if let Some(list) = rows.get_mut(r) {
                list.push((i, c, cspan));
            }
        }
        // Rows the areas name but no item fills still count.
        while rows.len() < explicit_rows {
            rows.push(Vec::new());
        }
        for row in &mut rows {
            row.sort_by_key(|&(_, c, _)| c);
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(basis: f32, min: f32, grow: f32, shrink: f32) -> Sizes {
        Sizes {
            basis,
            min,
            max: f32::INFINITY,
            grow,
            shrink,
            auto: (false, false),
        }
    }

    #[test]
    fn flexible_lengths() {
        // Growing splits the free space by flex-grow.
        let r = resolve_flexible(&[item(0.0, 0.0, 1.0, 1.0), item(0.0, 0.0, 3.0, 1.0)], 100.0);
        assert_eq!(r, [25.0, 75.0]);
        // Shrinking weighs flex-shrink by the basis and stops at the minimum.
        let r = resolve_flexible(
            &[item(100.0, 0.0, 0.0, 1.0), item(100.0, 90.0, 0.0, 1.0)],
            150.0,
        );
        assert_eq!(r, [60.0, 90.0]);
        // Inflexible items keep their size; everything stays at least its minimum.
        let r = resolve_flexible(
            &[item(50.0, 0.0, 0.0, 0.0), item(0.0, 40.0, 1.0, 1.0)],
            60.0,
        );
        assert_eq!(r, [50.0, 40.0]);
        // A max size freezes its item and the rest takes the remainder.
        let capped = Sizes {
            max: 30.0,
            ..item(0.0, 0.0, 1.0, 1.0)
        };
        let r = resolve_flexible(&[capped, item(0.0, 0.0, 1.0, 1.0)], 100.0);
        assert_eq!(r, [30.0, 70.0]);
    }

    #[test]
    fn justify_and_auto_margins() {
        let p = |j| positions(&[10.0, 20.0], &[(false, false); 2], 5.0, 100.0, j);
        assert_eq!(p(Justify::Start), [0.0, 15.0]);
        assert_eq!(p(Justify::End), [65.0, 80.0]);
        assert_eq!(p(Justify::Center), [32.5, 47.5]);
        assert_eq!(p(Justify::SpaceBetween), [0.0, 80.0]);
        let even = p(Justify::SpaceEvenly);
        assert!((even[0] - 65.0 / 3.0).abs() < 1e-4 && (even[1] - 175.0 / 3.0).abs() < 1e-4);
        // margin-left: auto on the second item pushes it to the end.
        let p = positions(
            &[10.0, 20.0],
            &[(false, false), (true, false)],
            0.0,
            100.0,
            Justify::Center,
        );
        assert_eq!(p, [0.0, 80.0]);
    }
}

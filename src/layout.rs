//! Block and inline layout (CSS 2.1 §9–10) into a flat display list.
//!
//! Coordinates are points from the top-left of the content area, y downward.

mod flex;
mod table;

use std::collections::HashMap;
use std::rc::Rc;

use crate::css::{
    BorderStyle, Break, Color, DecorationStyle, Display, Hyphens, Length, LineHeight, ListStyle,
    Position, Side, TextAlign, TextTransform, WhiteSpace,
};
use crate::font::{Font, KernCache};
use crate::html::{Dom, NodeData};
use crate::hyphen;
use crate::image::{self, Image};
use crate::style::{Size, Style};

/// Loads the bytes behind an `<img src>` that is not a `data:` URI, or a stylesheet `href`.
pub type Resolve<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

/// Horizontal and vertical radius of each corner, clockwise from the top left.
pub type Radii = [[f32; 2]; 4];

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
    },
    /// `y` is the baseline.
    Text {
        x: f32,
        y: f32,
        font: usize,
        size: f32,
        color: Color,
        word_spacing: f32,
        /// Points after each character.
        letter_spacing: f32,
        text: String,
        /// The DOM node the text belongs to; `None` for decoration such as shadows.
        node: Option<usize>,
    },
    /// Index into [`Layout::images`]; `y` is the top edge.
    Image {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        image: usize,
        /// Corner radii it is clipped to.
        radii: Radii,
        /// Opacity, 255 opaque.
        alpha: u8,
        /// The element drawn: `img`, `svg` or one with `content: url()`.
        node: Option<usize>,
    },
    /// A rectangle with rounded corners: top-left, top-right, bottom-right,
    /// bottom-left radii. With `ring` (border widths top, right, bottom,
    /// left) only the band between it and the inner edge is filled.
    Round {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: Radii,
        color: Color,
        ring: Option<[f32; 4]>,
        /// A box-shadow layer: ink that never adds a page of its own.
        shadow: bool,
    },
    /// A dashed or dotted border side drawn along the rectangle's long axis.
    Dashed {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        color: Color,
        dotted: bool,
    },
    /// Clickable area of an `<a href>`; `y` is the top edge.
    Link {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        href: String,
        /// The `<a>` element.
        node: usize,
    },
    /// Top of an element with an `id`, a target for `#id` links.
    Anchor {
        y: f32,
        id: String,
    },
    /// Top of an element with `string-set`: `name` takes `value` from here on.
    Mark {
        y: f32,
        name: String,
        value: String,
    },
    /// Top of an `h1`–`h6`, an entry in the document outline.
    Heading {
        y: f32,
        level: u8,
        text: String,
    },
    /// A `background-image` painted inside a rounded rectangle.
    Background {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: Radii,
        fill: Fill,
        alpha: u8,
    },
    /// Items up to the matching [`Item::Unclip`] show only inside this
    /// rounded rectangle: the padding box of an `overflow: hidden` block.
    Clip {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: Radii,
    },
    Unclip,
    /// Where the call of footnote `note` is; the note goes to the bottom
    /// of this page. Draws nothing.
    Note {
        y: f32,
        note: usize,
    },
}

/// What a [`Item::Background`] is painted with; coordinates are absolute.
#[derive(Clone, Debug, PartialEq)]
pub enum Fill {
    /// Image tiles of this rectangle, repeated across and down where set.
    Image {
        image: usize,
        tile: [f32; 4],
        repeat: [bool; 2],
    },
    /// A gradient from the line's start to its end; stop positions from 0 to 1.
    Linear {
        line: [f32; 4],
        stops: Rc<[(f32, Color)]>,
    },
}

impl Fill {
    fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Fill::Image { tile, .. } => {
                tile[0] += dx;
                tile[1] += dy;
            }
            Fill::Linear { line, .. } => {
                line[0] += dx;
                line[1] += dy;
                line[2] += dx;
                line[3] += dy;
            }
        }
    }
}

impl Item {
    pub fn shifted(mut self, dx: f32, dy: f32) -> Item {
        self.shift(dx, dy);
        self
    }

    pub fn shift(&mut self, dx: f32, dy: f32) {
        match self {
            Item::Rect { x, y, .. }
            | Item::Round { x, y, .. }
            | Item::Text { x, y, .. }
            | Item::Image { x, y, .. }
            | Item::Dashed { x, y, .. }
            | Item::Link { x, y, .. }
            | Item::Clip { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            Item::Background { x, y, fill, .. } => {
                *x += dx;
                *y += dy;
                fill.shift(dx, dy);
            }
            Item::Anchor { y, .. }
            | Item::Heading { y, .. }
            | Item::Mark { y, .. }
            | Item::Note { y, .. } => *y += dy,
            Item::Unclip => {}
        }
    }

    /// Multiplies the item's opacity by `k`.
    /// ponytail: per item, so overlapping parts of a faded box show through
    /// each other where CSS fades the box as one group
    fn fade(&mut self, k: f32) {
        let scale = |a: &mut u8| *a = (f32::from(*a) * k).round().clamp(0.0, 255.0) as u8;
        match self {
            Item::Rect { color, .. }
            | Item::Round { color, .. }
            | Item::Text { color, .. }
            | Item::Dashed { color, .. } => scale(&mut color.a),
            Item::Image { alpha, .. } | Item::Background { alpha, .. } => scale(alpha),
            Item::Link { .. }
            | Item::Anchor { .. }
            | Item::Heading { .. }
            | Item::Mark { .. }
            | Item::Note { .. }
            | Item::Clip { .. }
            | Item::Unclip => {}
        }
    }
}

pub struct Layout {
    pub items: Vec<Item>,
    pub images: Vec<Image>,
    /// `position: fixed` content, in page-area coordinates, for every page.
    pub fixed: Vec<Item>,
}

/// Lays out the document `width` wide on pages `page_height` tall; pages
/// follow each other at multiples of `page_height`. Pass `f32::INFINITY` for
/// one endless page.
#[cfg(test)]
pub fn layout(
    dom: &Dom,
    styles: &[Style],
    fonts: &[Font],
    width: f32,
    page_height: f32,
    resolve: Resolve,
) -> Layout {
    layout_from(dom, styles, fonts, width, page_height, 0.0, resolve)
}

/// [`layout`] with content starting `first_top` down the first page, for a
/// first page shorter than the others by that much.
pub fn layout_from(
    dom: &Dom,
    styles: &[Style],
    fonts: &[Font],
    width: f32,
    page_height: f32,
    first_top: f32,
    resolve: Resolve,
) -> Layout {
    let first_top = if page_height.is_finite() {
        first_top.clamp(0.0, page_height * 0.9)
    } else {
        0.0
    };
    let faces: Vec<_> = fonts
        .iter()
        .map(|f| (f.family.as_str(), f.weight, f.italic))
        .collect();
    let mut cx = Ctx {
        dom,
        styles,
        fonts,
        faces,
        items: Vec::new(),
        retrying: false,
        resolve,
        images: Vec::new(),
        image_ids: HashMap::new(),
        ordinal: 0,
        inside_marker: None,
        notes: Vec::new(),
        atomic_depth: 0,
        page_h: page_height,
        first_top,
        width,
        link: None,
        flex_item: None,
        last_box: BoxSlots::default(),
        kerns: KernCache::new(),
        floats: Vec::new(),
        pending: Vec::new(),
        positioned: Vec::new(),
        static_pos: (0.0, 0.0),
        fixed: Vec::new(),
        measuring: false,
    };
    let mut flow = Flow {
        y: first_top,
        page_h: page_height,
        first_top,
        ..Flow::default()
    };
    cx.children(0, 0.0, width, &mut flow);
    // Boxes without a positioned ancestor, and those inside them.
    let page = (0.0, first_top, width, page_height - first_top);
    let mut guard = 0;
    while let Some(p) = cx.pending.pop() {
        guard += 1;
        if guard > 100_000 {
            break;
        }
        cx.absolute(p, page);
    }
    cx.place_notes(flow.y + flow.collapsed());
    if cx.floats.is_empty() && cx.positioned.is_empty() {
        return Layout {
            items: cx.items,
            images: cx.images,
            fixed: cx.fixed,
        };
    }
    Layout {
        items: paint_order(cx.items, &cx.floats, &cx.positioned),
        images: cx.images,
        fixed: cx.fixed,
    }
}

/// `items` in painting order: floats over the backgrounds of the blocks
/// they overlap, and positioned boxes over everything.
fn paint_order(
    items: Vec<Item>,
    floats: &[FloatBox],
    positioned: &[(usize, usize, Option<i32>)],
) -> Vec<Item> {
    if floats.is_empty() && positioned.is_empty() {
        return items;
    }
    // Layer, then z-index within it: in-flow 0, floats 1, positioned 2;
    // a negative z-index goes under the in-flow content.
    let mut layer = vec![(0u8, 0i32); items.len()];
    for f in floats {
        if let Some(slice) = layer.get_mut(f.items.0..f.items.1) {
            slice.iter_mut().for_each(|v| *v = (*v).max((1, 0)));
        }
    }
    // Inner boxes come first in the list: outer ones set their range, then
    // inner ones with a z-index of their own override it.
    for &(a, b, z) in positioned.iter().rev() {
        if let Some(slice) = layer.get_mut(a..b) {
            for v in slice {
                *v = match z {
                    Some(z) => (if z < 0 { 0 } else { 2 }, z),
                    None if v.0 == 2 || v.1 < 0 => *v,
                    None => (2, 0),
                };
            }
        }
    }
    let mut items: Vec<((u8, i32), Item)> = layer.into_iter().zip(items).collect();
    items.sort_by_key(|(l, _)| *l);
    items.into_iter().map(|(_, item)| item).collect()
}

/// Tolerance for float comparisons against page boundaries.
const EPS: f32 = 0.01;

/// Space between the content and the footnote rule, and the rule and the notes.
const NOTE_GAP: f32 = 6.0;

/// Inline blocks nested deeper than this flow as inline content, which
/// bounds the recursion of laying each one out on its own.
const MAX_ATOMIC_DEPTH: u32 = 32;

/// Vertical position plus the adjoining margins not yet resolved (CSS 2.1 §8.3.1).
#[derive(Default)]
struct Flow {
    y: f32,
    pos: f32,
    neg: f32,
    /// Top edge of each block, filled in when its margins resolve.
    tops: Vec<f32>,
    /// Blocks whose top edge waits for the pending margins.
    waiting: Vec<usize>,
    page_h: f32,
    /// Where content starts on the first page.
    first_top: f32,
    /// Top and baseline of every line placed so far, in order.
    line_tops: Vec<(f32, f32)>,
    /// Room kept at the bottom of each page for its footnotes.
    reserve: Vec<f32>,
}

/// Flow and output state to roll back to when content moves to the next page.
struct Mark {
    y: f32,
    pos: f32,
    neg: f32,
    tops: usize,
    waiting: Vec<usize>,
    lines: usize,
    items: usize,
    floats: usize,
    pending: usize,
    positioned: usize,
    reserve: Vec<f32>,
}

impl Flow {
    fn page_index(&self, y: f32) -> usize {
        if self.paged() {
            ((y + EPS) / self.page_h).floor().max(0.0) as usize
        } else {
            0
        }
    }

    /// Room kept for footnotes on the page holding `y`.
    fn reserved(&self, y: f32) -> f32 {
        self.reserve.get(self.page_index(y)).copied().unwrap_or(0.0)
    }

    /// Room footnotes `h` tall take on the page holding `y`, the rule
    /// above the first ones included.
    fn note_room(&self, y: f32, h: f32) -> f32 {
        if h <= 0.0 {
            0.0
        } else if self.reserved(y) > 0.0 {
            h
        } else {
            h + 2.0 * NOTE_GAP
        }
    }

    /// Keeps room for footnotes `h` tall on the page holding `y`.
    fn keep(&mut self, y: f32, h: f32) {
        if !self.paged() || h <= 0.0 {
            return;
        }
        let room = self.note_room(y, h);
        let p = self.page_index(y);
        if self.reserve.len() <= p {
            self.reserve.resize(p + 1, 0.0);
        }
        if let Some(r) = self.reserve.get_mut(p) {
            *r += room;
        }
    }

    fn paged(&self) -> bool {
        self.page_h.is_finite() && self.page_h > 0.0
    }

    fn page_top(&self, y: f32) -> f32 {
        if !self.paged() {
            return 0.0;
        }
        let top = ((y + EPS) / self.page_h).floor() * self.page_h;
        if top == 0.0 { self.first_top } else { top }
    }

    fn next_page(&self, y: f32) -> f32 {
        // The first page's own top does not move where the second starts.
        ((y + EPS) / self.page_h).floor() * self.page_h + self.page_h
    }

    /// Top of the page holding the last point of a box whose bottom is `y`.
    /// `page_top` adds `EPS` back, so a box ending exactly at a page
    /// boundary needs twice that to stay on its page.
    fn end_page_top(&self, y: f32) -> f32 {
        self.page_top(y - 2.0 * EPS)
    }

    fn at_page_top(&self, y: f32) -> bool {
        y - self.page_top(y) < EPS
    }

    /// Whether a box of height `h` at `top` runs past the end of its page.
    /// A box already at the top of a page never does: moving it gains nothing.
    fn crosses(&self, top: f32, h: f32) -> bool {
        self.paged()
            && !self.at_page_top(top)
            && top + h > self.next_page(top) - self.reserved(top) + EPS
    }

    /// Forced break: continue on the next page, dropping margins before it.
    fn force_break(&mut self) {
        if self.paged() && !self.at_page_top(self.y) {
            self.y = self.next_page(self.y);
            self.pos = 0.0;
            self.neg = 0.0;
        }
    }

    /// Unforced break before content that was at `top`: margins are truncated.
    fn move_to_next_page(&mut self, top: f32) {
        self.y = self.next_page(top);
        self.pos = 0.0;
        self.neg = 0.0;
    }

    fn margin(&mut self, m: f32) {
        if m > 0.0 {
            self.pos = self.pos.max(m);
        } else {
            self.neg = self.neg.min(m);
        }
    }

    fn collapsed(&self) -> f32 {
        self.pos + self.neg
    }

    /// Something solid (border, padding, a line) is placed: margins stop collapsing.
    fn resolve(&mut self) {
        self.y += self.collapsed();
        self.pos = 0.0;
        self.neg = 0.0;
        for slot in self.waiting.drain(..) {
            if let Some(t) = self.tops.get_mut(slot) {
                *t = self.y;
            }
        }
    }

    fn open(&mut self) -> usize {
        self.tops.push(self.y);
        self.waiting.push(self.tops.len() - 1);
        self.tops.len() - 1
    }

    /// Top edge of a block; an empty block's margins collapse through it.
    fn top(&mut self, slot: usize) -> f32 {
        if let Some(i) = self.waiting.iter().position(|&s| s == slot) {
            self.waiting.remove(i);
            let y = self.y + self.collapsed();
            if let Some(t) = self.tops.get_mut(slot) {
                *t = y;
            }
        }
        self.tops.get(slot).copied().unwrap_or(self.y)
    }
}

struct Ctx<'a> {
    dom: &'a Dom,
    styles: &'a [Style],
    fonts: &'a [Font<'a>],
    faces: Vec<(&'a str, u16, bool)>,
    items: Vec<Item>,
    /// Inside a re-layout that moved content to the next page. Nested moves
    /// are skipped so that nested `avoid` boxes cannot cost exponential time.
    retrying: bool,
    resolve: Resolve<'a>,
    images: Vec<Image>,
    /// `src` to image index, or `None` for images that failed to load.
    image_ids: HashMap<String, Option<usize>>,
    /// Number of the list item being laid out.
    ordinal: i64,
    /// An `inside` list marker waiting for the item's first line: the node
    /// styling it and its text.
    inside_marker: Option<(usize, String)>,
    /// Footnote bodies laid out from their top-left corner, with their height.
    notes: Vec<(Vec<Item>, f32)>,
    /// Inline blocks being laid out inside one another.
    atomic_depth: u32,
    page_h: f32,
    /// Where content starts on the first page.
    first_top: f32,
    /// Width of the page area.
    width: f32,
    /// The `<a href>` laid out as a block that encloses the current content.
    link: Option<usize>,
    /// The flex or grid item being laid out: it fills the width it is given.
    flex_item: Option<usize>,
    /// Decoration slots and border-box top and bottom of the last block box.
    last_box: BoxSlots,
    kerns: KernCache,
    /// Floats placed so far, in document order.
    floats: Vec<FloatBox>,
    /// Absolutely positioned boxes waiting for their containing block.
    pending: Vec<Pending>,
    /// Item ranges of positioned boxes, painted last, with their `z-index`.
    positioned: Vec<(usize, usize, Option<i32>)>,
    /// Where the inline content being collected starts: the static
    /// position of absolute boxes inside it.
    static_pos: (f32, f32),
    fixed: Vec<Item>,
    /// Collecting inline content only to measure it: positioned boxes are
    /// skipped, not queued.
    measuring: bool,
}

/// An absolutely positioned box, laid out when its containing block is done.
#[derive(Clone, Copy)]
struct Pending {
    id: usize,
    /// The nearest positioned ancestor; `None` is the first page.
    cb: Option<usize>,
    static_pos: (f32, f32),
    /// The inline piece it came before, to refine `static_pos` once the
    /// lines are placed.
    piece: Option<usize>,
}

/// A placed float: lines beside it are shortened until its bottom.
#[derive(Clone, Copy)]
struct FloatBox {
    left: bool,
    x0: f32,
    x1: f32,
    top: f32,
    bottom: f32,
    /// Its items, painted after the in-flow content.
    items: (usize, usize),
}

/// Where a block box put its background and border rects, so a flex line
/// can stretch them to its height.
#[derive(Clone, Copy, Default)]
struct BoxSlots {
    deco: usize,
    count: usize,
    top: f32,
    bottom: f32,
}

/// Inline content after white-space processing: a text run or a forced break.
struct Piece {
    node: usize,
    text: String,
    font: usize,
    /// Background inherited from enclosing inline elements.
    bg: Option<Color>,
    brk: bool,
    /// Image index, width and height for an `<img>`.
    image: Option<(usize, f32, f32)>,
    /// The enclosing `<a href>`.
    link: Option<usize>,
    /// The start (true) or end of inline box `node` with margin, border
    /// and padding that wide on that side.
    edge: Option<(bool, f32)>,
    /// How far `vertical-align` raises the baseline.
    rise: f32,
    /// `text` is a `leader()` pattern, repeated over the line's free room.
    leader: bool,
    /// An `inline-block` laid out on its own.
    atomic: Option<Box<Atomic>>,
}

/// An `inline-block`: its items from its top-left corner, width, height
/// and baseline below its top.
struct Atomic {
    items: Vec<Item>,
    w: f32,
    h: f32,
    baseline: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Word,
    Space,
    Break,
    Image,
}

/// Unit of line breaking: a slice of one piece.
#[derive(Clone, Copy)]
struct Atom {
    piece: usize,
    start: usize,
    end: usize,
    width: f32,
    kind: Kind,
    /// Ends a line inside a word: a hyphen follows, counted in `width`.
    suffix: Option<&'static str>,
}

struct Line {
    atoms: Vec<Atom>,
    width: f32,
    /// Ends the paragraph or a forced break: never justified.
    last: bool,
}

impl<'a> Ctx<'a> {
    fn style(&self, id: usize) -> &'a Style {
        let styles = self.styles;
        &styles[id]
    }

    fn mark(&self, flow: &Flow) -> Mark {
        Mark {
            y: flow.y,
            pos: flow.pos,
            neg: flow.neg,
            tops: flow.tops.len(),
            waiting: flow.waiting.clone(),
            lines: flow.line_tops.len(),
            items: self.items.len(),
            floats: self.floats.len(),
            pending: self.pending.len(),
            positioned: self.positioned.len(),
            reserve: flow.reserve.clone(),
        }
    }

    fn restore(&mut self, flow: &mut Flow, m: &Mark) {
        flow.y = m.y;
        flow.pos = m.pos;
        flow.neg = m.neg;
        flow.tops.truncate(m.tops);
        flow.waiting.clone_from(&m.waiting);
        flow.line_tops.truncate(m.lines);
        self.items.truncate(m.items);
        self.floats.truncate(m.floats);
        self.pending.truncate(m.pending);
        self.positioned.truncate(m.positioned);
        flow.reserve.clone_from(&m.reserve);
    }

    /// The nearest positioned ancestor of `id`.
    fn containing_block(&self, id: usize) -> Option<usize> {
        let dom = self.dom;
        std::iter::successors(dom.nodes.get(id).and_then(|n| n.parent), |&n| {
            dom.nodes.get(n)?.parent
        })
        .take(10_000)
        .find(|&n| dom.element(n).is_some() && self.style(n).position != Position::Static)
    }

    /// Lays out the absolutely positioned box `p` in the padding box
    /// `(x, y, w, h)` of its containing block; fixed boxes go to `fixed`.
    // ponytail: top and bottom together do not stretch an auto height; z-index orders only absolute boxes
    fn absolute(&mut self, p: Pending, cb: (f32, f32, f32, f32)) {
        let s = self.style(p.id);
        let fixed = s.position == Position::Fixed;
        let (cx, cy, cw, ch) = if fixed {
            (0.0, 0.0, self.width, self.page_h)
        } else {
            cb
        };
        let inset = |i: usize, base: f32| match s.inset.get(i) {
            Some(Size::Pt(v)) => Some(*v),
            Some(Size::Percent(v)) if base.is_finite() => Some(v * base / 100.0),
            _ => None,
        };
        let (t, r, b, l) = (inset(0, ch), inset(1, cw), inset(2, ch), inset(3, cw));
        let room = (cw - l.unwrap_or(0.0) - r.unwrap_or(0.0)).max(0.0);
        let fixed_len = |v: Size| match v {
            Size::Pt(p) => p,
            Size::Percent(p) => p * cw / 100.0,
            Size::Auto => 0.0,
        };
        // Margin-box width: shrink to fit, or stretched between left and right.
        let mw = match s.width {
            Size::Auto if l.is_some() && r.is_some() => room,
            Size::Percent(pc) => {
                let [_, br, _, bl] = s.border_width;
                let edges = if s.border_box {
                    0.0
                } else {
                    br + bl + fixed_len(s.padding[1]) + fixed_len(s.padding[3])
                };
                pc * cw / 100.0 + edges + fixed_len(s.margin[1]) + fixed_len(s.margin[3])
            }
            _ => self.block_widths(p.id).1.min(room),
        }
        .max(0.0);
        let x = match (l, r) {
            (Some(l), _) => cx + l,
            (None, Some(r)) => cx + cw - r - mw,
            (None, None) => p.static_pos.0,
        };
        let y = match (t, b) {
            (Some(t), _) => cy + t,
            (None, Some(_)) => cy,
            (None, None) => p.static_pos.1,
        };
        let mut sub = Flow {
            y,
            page_h: if fixed { f32::INFINITY } else { self.page_h },
            first_top: if fixed { 0.0 } else { self.first_top },
            ..Flow::default()
        };
        let start = self.items.len();
        let outer = self.flex_item.take();
        // A percentage width resolves against the containing block.
        let bw = if matches!(s.width, Size::Percent(_)) {
            cw
        } else {
            mw
        };
        self.block(p.id, x, bw, &mut sub);
        self.flex_item = outer;
        if let (None, Some(b)) = (t, b) {
            let bottom = sub.y + sub.collapsed().max(0.0);
            let dy = cy + ch - b - bottom;
            if dy.is_finite() {
                for item in self.items.get_mut(start..).into_iter().flatten() {
                    item.shift(0.0, dy);
                }
            }
        }
        if fixed {
            let drained: Vec<Item> = self.items.drain(start..).collect();
            self.fixed.extend(drained);
            // Ranges inside it now point past the end or at other items.
            self.positioned.retain(|r| r.0 < start);
            self.floats.retain(|f| f.items.0 < start);
        } else {
            self.positioned.push((start, self.items.len(), s.z_index));
        }
    }

    /// Left and right edges of the space beside the floats in the content
    /// box at `x`, `w` wide, over the band `y0..y1`.
    fn band(floats: &[FloatBox], x: f32, w: f32, y0: f32, y1: f32) -> (f32, f32) {
        let (mut l, mut r) = (x, x + w);
        for f in floats {
            if f.top < y1 - EPS && f.bottom > y0 + EPS && f.x0 < x + w && f.x1 > x {
                if f.left {
                    l = l.max(f.x1);
                } else {
                    r = r.min(f.x0);
                }
            }
        }
        (l, r.max(l))
    }

    /// Where block `id` goes in the content box at `x`, `w` wide. Boxes that
    /// start their own formatting context, tables and images do not overlap
    /// floats (CSS 2.1 §9.5): they narrow to the room beside them, or move
    /// below the floats that leave too little.
    fn beside_floats(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) -> (f32, f32) {
        let s = self.style(id);
        let avoids = s.new_context.contains(&true)
            || matches!(s.display, Display::Table | Display::Flex | Display::Grid)
            || self
                .dom
                .element(id)
                .is_some_and(|e| e.tag == "img" || e.tag == "svg");
        if self.floats.is_empty() || !avoids || s.position == Position::Absolute {
            return (x, w);
        }
        let mt = match s.margin[0] {
            Size::Pt(p) => p,
            Size::Percent(p) => p * w / 100.0,
            Size::Auto => 0.0,
        };
        let start = flow.y + flow.collapsed().max(mt);
        let active: Vec<FloatBox> = self
            .floats
            .iter()
            .filter(|f| f.bottom > start + EPS && f.x0 < x + w && f.x1 > x)
            .copied()
            .collect();
        if active.is_empty() {
            return (x, w);
        }
        // An auto width shrinks down to the content's narrowest; a set one does not.
        let (min, max) = self.block_widths(id);
        let need = if s.width == Size::Auto { min } else { max }.min(w);
        let mut y = start;
        for _ in 0..=active.len().min(64) {
            let (l, r) = Self::band(&active, x, w, y, y + 1.0);
            if r - l + EPS >= need {
                break;
            }
            let next = active
                .iter()
                .filter(|f| f.top < y + 1.0 && f.bottom > y + EPS)
                .map(|f| f.bottom)
                .fold(f32::INFINITY, f32::min);
            if !next.is_finite() {
                break;
            }
            y = next;
        }
        if y > start {
            flow.resolve();
            flow.y = y;
        }
        let (l, r) = Self::band(&active, x, w, y, y + 1.0);
        (l, r - l)
    }

    /// The lowest bottom of the floats `side` clears.
    fn clear_y(&self, side: Side) -> f32 {
        self.floats
            .iter()
            .filter(|f| match side {
                Side::None => false,
                Side::Left => f.left,
                Side::Right => !f.left,
                Side::Both => true,
            })
            .map(|f| f.bottom)
            .fold(f32::NEG_INFINITY, f32::max)
    }

    /// Places the float `id` in the content box at `x`, `w` wide: as high as
    /// the content so far allows, beside earlier floats if it fits there.
    /// Lays out the children of `id` in balanced columns (CSS Multi-column
    /// 1), in a content box at `x`, `w` wide; false when one column it is.
    /// Content too long for the rest of the page fills columns as tall as
    /// that room, then sets of them as tall on the next pages.
    /// ponytail: those later sets leave the rest of their page empty, the last
    /// set is not balanced, and a box split between columns draws its
    /// background in the first one only
    fn multicol(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) -> bool {
        let s = self.style(id);
        let gap = match s.flex.column_gap {
            Size::Pt(v) => v,
            Size::Percent(p) => p * w / 100.0,
            Size::Auto => s.font_size,
        }
        .max(0.0);
        // CSS Multi-column 1 §3.4: as many columns as fit the width, at most the count.
        let n = match s.columns {
            (count, Some(cw)) if cw > 0.0 => {
                let fit = ((w + gap) / (cw + gap)).floor().max(1.0) as u32;
                count.map_or(fit, |c| c.min(fit))
            }
            (Some(c), _) => c,
            _ => 1,
        };
        let cw = (w - gap * (n.saturating_sub(1)) as f32) / n.max(1) as f32;
        if n < 2 || cw < 1.0 || !cw.is_finite() {
            return false;
        }
        flow.resolve();
        let mut top = flow.y;
        let (items0, positioned0, pending0) =
            (self.items.len(), self.positioned.len(), self.pending.len());
        // Lays the content out in columns `colh` tall, as pages: its items and height.
        let lay = |cx: &mut Self, colh: f32| {
            let mut sub = Flow {
                page_h: colh,
                ..Flow::default()
            };
            // Outer floats sit at page coordinates; the columns start at 0.
            let outer = std::mem::take(&mut cx.floats);
            cx.children(id, 0.0, cw, &mut sub);
            sub.resolve();
            let items = cx.items.split_off(items0.min(cx.items.len()));
            cx.floats = outer;
            cx.positioned.truncate(positioned0);
            cx.pending.truncate(pending0);
            (items, sub.y)
        };
        let (_, total) = lay(self, f32::INFINITY);
        if total <= 0.0 {
            return true;
        }
        // The shortest column height that fits the content in `n` columns.
        let fits =
            |h: f32, end: f32| end <= h * n as f32 + EPS && ((end - EPS) / h).floor() < n as f32;
        let (mut lo, mut hi) = (total / n as f32, total);
        for _ in 0..12 {
            let mid = (lo + hi) / 2.0;
            let (_, end) = lay(self, mid);
            if fits(mid, end) {
                hi = mid;
            } else {
                lo = mid;
            }
            if hi - lo < 0.5 {
                break;
            }
        }
        // Too tall for the room left on the page: columns as tall as the room.
        let mut colh = hi;
        if flow.paged() {
            let mut room = flow.next_page(top) - top;
            if colh > room + EPS {
                if room < flow.page_h / 3.0 {
                    top = flow.next_page(top);
                    room = flow.next_page(top) - top;
                }
                colh = room.min(colh).max(1.0);
            }
        }
        let (items, end) = lay(self, colh);
        // Column `j` of the content: its set, top and column within the set.
        let set_top = |k: usize| {
            if k == 0 {
                top
            } else {
                flow.next_page(top) + (k - 1) as f32 * flow.page_h
            }
        };
        let columns = ((end - EPS) / colh).floor().max(0.0) as usize + 1;
        let sets = columns.div_ceil(n as usize);
        for mut item in items {
            let y = match &item {
                Item::Rect { y, .. }
                | Item::Round { y, .. }
                | Item::Text { y, .. }
                | Item::Image { y, .. }
                | Item::Dashed { y, .. }
                | Item::Link { y, .. }
                | Item::Anchor { y, .. }
                | Item::Mark { y, .. }
                | Item::Note { y, .. }
                | Item::Heading { y, .. }
                | Item::Background { y, .. }
                | Item::Clip { y, .. } => *y,
                Item::Unclip => 0.0,
            };
            let j = ((y + EPS) / colh).floor().max(0.0) as usize;
            let (set, col) = (j / n as usize, j % n as usize);
            let bottom = (j + 1) as f32 * colh;
            // Boxes running into the next column end at this one's bottom.
            if let Item::Rect { y, h, .. }
            | Item::Round { y, h, .. }
            | Item::Background { y, h, .. } = &mut item
            {
                *h = h.min(bottom - *y).max(0.0);
            }
            item.shift(x + col as f32 * (cw + gap), set_top(set) - j as f32 * colh);
            self.items.push(item);
        }
        let (rw, rstyle, rcolor) = s.column_rule;
        // Height of each set: full, but the last as tall as its tallest column.
        let set_h = |k: usize| {
            if k + 1 < sets {
                colh
            } else {
                (end - (k * n as usize) as f32 * colh).clamp(0.0, colh)
            }
        };
        if rstyle != BorderStyle::None && rw > 0.0 {
            let color = rcolor.unwrap_or(s.color);
            for k in 0..sets {
                let in_set = (columns - k * n as usize).min(n as usize);
                for c in 1..in_set {
                    let rx = x + c as f32 * (cw + gap) - (gap + rw) / 2.0;
                    border(
                        &mut self.items,
                        rstyle,
                        3,
                        (rx, set_top(k), rw, set_h(k)),
                        color,
                    );
                }
            }
        }
        let last = sets.saturating_sub(1);
        flow.y = set_top(last) + set_h(last);
        true
    }

    /// Shrink-to-fit margin-box width of `id` in a containing block `w`
    /// wide, or its specified width.
    fn shrink_width(&mut self, id: usize, w: f32) -> f32 {
        let s = self.style(id);
        let fixed = |v: Size| match v {
            Size::Pt(p) => p,
            Size::Percent(p) => p * w / 100.0,
            Size::Auto => 0.0,
        };
        let margins = fixed(s.margin[1]) + fixed(s.margin[3]);
        match s.width {
            Size::Percent(p) if w.is_finite() => {
                let [_, br, _, bl] = s.border_width;
                let edges = if s.border_box {
                    0.0
                } else {
                    br + bl + fixed(s.padding[1]) + fixed(s.padding[3])
                };
                p * w / 100.0 + edges + margins
            }
            _ => self.block_widths(id).1,
        }
        .min(w)
        .max(0.0)
    }

    /// Lays out `inline-block` `id` on its own, at the origin, for a line
    /// `avail` wide: its items, width, height and baseline.
    fn atomic_box(&mut self, id: usize, avail: f32) -> Atomic {
        let w = self.shrink_width(id, avail);
        if self.measuring {
            return Atomic {
                items: Vec::new(),
                w,
                h: 0.0,
                baseline: 0.0,
            };
        }
        let mut sub = Flow {
            page_h: f32::INFINITY,
            ..Flow::default()
        };
        let (start, floats, positioned) =
            (self.items.len(), self.floats.len(), self.positioned.len());
        let (static_pos, link, outer) = (self.static_pos, self.link, self.flex_item.take());
        self.atomic_depth += 1;
        let cw = if matches!(self.style(id).width, Size::Percent(_)) && avail.is_finite() {
            avail
        } else {
            w
        };
        self.block(id, 0.0, cw, &mut sub);
        (self.static_pos, self.link, self.flex_item) = (static_pos, link, outer);
        self.atomic_depth -= 1;
        // Its floats and positioned boxes paint with it, in place.
        self.floats.truncate(floats);
        self.positioned.truncate(positioned);
        let h = (sub.y + sub.collapsed()).max(0.0);
        // The baseline of its last line, else its bottom margin edge.
        let baseline = sub.line_tops.last().map_or(h, |l| l.1);
        let items = self.items.split_off(start.min(self.items.len()));
        Atomic {
            items,
            w,
            h,
            baseline,
        }
    }

    /// Lays out footnote `id` as a block as wide as the page: its items and height.
    /// ponytail: notes called from table cells, columns, flex or grid items and
    /// inline blocks reserve no room, so their page's content may run over them
    fn note_box(&mut self, id: usize) -> (Vec<Item>, f32) {
        let mut sub = Flow {
            page_h: f32::INFINITY,
            ..Flow::default()
        };
        let (start, floats, positioned) =
            (self.items.len(), self.floats.len(), self.positioned.len());
        let (static_pos, link, outer) = (self.static_pos, self.link, self.flex_item.take());
        self.atomic_depth += 1;
        self.block(id, 0.0, self.width, &mut sub);
        (self.static_pos, self.link, self.flex_item) = (static_pos, link, outer);
        self.atomic_depth -= 1;
        self.floats.truncate(floats);
        self.positioned.truncate(positioned);
        let h = (sub.y + sub.collapsed()).max(0.0);
        (self.items.split_off(start.min(self.items.len())), h)
    }

    /// Puts footnote bodies at the bottom of the pages of their calls, in
    /// call order, under a short rule; unpaged, below the content ending at `end`.
    fn place_notes(&mut self, end: f32) {
        const GAP: f32 = NOTE_GAP;
        let calls: Vec<(f32, usize)> = self
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Note { y, note } => Some((*y, *note)),
                _ => None,
            })
            .collect();
        if calls.is_empty() {
            return;
        }
        let paged = self.page_h.is_finite() && self.page_h > 0.0;
        let page = |y: f32| {
            if paged {
                ((y + EPS) / self.page_h).floor().max(0.0)
            } else {
                0.0
            }
        };
        let mut by_page: Vec<(f32, Vec<usize>)> = Vec::new();
        for (y, note) in calls {
            let p = page(y);
            match by_page.last_mut() {
                Some((q, notes)) if *q == p => notes.push(note),
                _ => by_page.push((p, vec![note])),
            }
        }
        for (p, notes) in by_page {
            let total: f32 = notes
                .iter()
                .filter_map(|&n| self.notes.get(n))
                .map(|n| n.1)
                .sum();
            // ponytail: notes taller than their page run onto the next one, over its content
            let mut y = if paged {
                ((p + 1.0) * self.page_h - total).max(p * self.page_h + 2.0 * GAP)
            } else {
                end + 2.0 * GAP
            };
            self.items.push(Item::Rect {
                x: 0.0,
                y: y - GAP,
                w: (self.width / 3.0).max(0.0),
                h: 0.5,
                color: Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 255,
                },
            });
            for n in notes {
                let Some((items, h)) = self
                    .notes
                    .get_mut(n)
                    .map(|n| (std::mem::take(&mut n.0), n.1))
                else {
                    continue;
                };
                self.items
                    .extend(items.into_iter().map(|i| i.shifted(0.0, y)));
                y += h;
            }
        }
    }

    fn float_box(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) {
        let s = self.style(id);
        let left = s.float == Side::Left;
        let mw = self.shrink_width(id, w);
        let mut y = (flow.y + flow.collapsed()).max(self.clear_y(s.clear));
        if let Some(f) = self.floats.last() {
            y = y.max(f.top);
        }
        // Only floats reaching below `y` can be beside this one; `y` only grows.
        let active: Vec<FloatBox> = self
            .floats
            .iter()
            .filter(|f| f.bottom > y + EPS)
            .copied()
            .collect();
        // Below the floats that leave too little room beside them; the step
        // limit bounds the cost when thousands of floats pile up.
        for _ in 0..=active.len().min(64) {
            let (l, r) = Self::band(&active, x, w, y, y + 1.0);
            if r - l + EPS >= mw {
                break;
            }
            let next = active
                .iter()
                .filter(|f| f.top < y + 1.0 && f.bottom > y + EPS && f.x0 < x + w && f.x1 > x)
                .map(|f| f.bottom)
                .fold(f32::INFINITY, f32::min);
            if !next.is_finite() {
                break;
            }
            y = next;
        }
        let (l, r) = Self::band(&active, x, w, y, y + 1.0);
        let fx = if left { l } else { r - mw };
        let mut sub = Flow {
            y,
            page_h: flow.page_h,
            first_top: flow.first_top,
            ..Flow::default()
        };
        let start = self.items.len();
        let outer = self.flex_item.take();
        // A percentage width resolves against the real containing block.
        let cw = if matches!(s.width, Size::Percent(_)) {
            w
        } else {
            mw
        };
        self.block(id, fx, cw, &mut sub);
        self.flex_item = outer;
        let bottom = sub.y + sub.collapsed().max(0.0);
        // An image pushed to the next page starts there.
        let top = self.last_box.top.min(bottom).max(y);
        self.floats.push(FloatBox {
            left,
            x0: fx,
            x1: fx + mw,
            top,
            bottom,
            items: (start, self.items.len()),
        });
    }

    /// Kerning of a pair in font `font`, in 1/1000 em, cached.
    fn kern(&self, font: usize, a: char, ga: u16, b: char, gb: u16) -> f32 {
        let Some(f) = self.fonts.get(font) else {
            return 0.0;
        };
        if a == ' ' || b == ' ' {
            return 0.0;
        }
        self.kerns.get(font, ga, gb, || f.pair_kern(a, ga, b, gb))
    }

    /// Width of `text` in font `font` with the size and letter spacing of `s`.
    fn measure(&self, font: usize, text: &str, s: &Style) -> f32 {
        self.fonts.get(font).map_or(0.0, |f| {
            let glyphs = f.measure_by(text, s.font_size, |a, ga, b, gb| {
                self.kern(font, a, ga, b, gb)
            });
            let words = if s.word_spacing == 0.0 {
                0.0
            } else {
                s.word_spacing * text.matches(' ').count() as f32
            };
            if s.letter_spacing == 0.0 {
                return glyphs + words;
            }
            let chars = text.chars().filter(|&c| c != hyphen::SHY).count();
            glyphs + words + s.letter_spacing * chars as f32
        })
    }

    fn font_for(&self, s: &Style) -> usize {
        pick(&self.faces, &s.font_family, s.font_weight, s.italic)
    }

    /// `primary` if it has a glyph for `c`, else the font that does with the
    /// closest style and weight; `primary` again when none has it.
    fn font_for_char(&self, primary: usize, c: char) -> usize {
        let fonts = self.fonts;
        let has = |f: &Font| f.glyph(c) != 0;
        let Some(p) = fonts.get(primary) else {
            return primary;
        };
        if has(p) || c.is_control() {
            return primary;
        }
        fonts
            .iter()
            .enumerate()
            .filter(|(_, f)| has(f))
            // A monospace font's wide advances leave gaps around its glyphs
            // in proportional text, which looks worse than a weight mismatch.
            .min_by_key(|(_, f)| {
                (
                    f.italic != p.italic,
                    f.monospace != p.monospace,
                    f.weight.abs_diff(p.weight),
                )
            })
            .map_or(primary, |(i, _)| i)
    }

    fn is_block(&self, id: usize) -> bool {
        match self.dom.nodes.get(id).map(|n| &n.data) {
            Some(NodeData::Element(_)) => match self.style(id).display {
                Display::None => false,
                _ if matches!(
                    self.style(id).position,
                    Position::Absolute | Position::Fixed
                ) =>
                {
                    false
                }
                _ if self.style(id).footnote => false,
                _ if self.style(id).float != Side::None => true,
                // ponytail: an inline containing blocks becomes a block; its inline decorations are lost
                Display::Inline => self.contains_block(id),
                Display::InlineBlock => false,
                _ => true,
            },
            _ => false,
        }
    }

    fn contains_block(&self, id: usize) -> bool {
        self.dom
            .nodes
            .get(id)
            .is_some_and(|n| n.children.iter().any(|&c| self.is_block(c)))
    }

    /// Lays out the children of `id` in a content box at `x` of width `w`.
    fn children(&mut self, id: usize, x: f32, w: f32, flow: &mut Flow) {
        let dom = self.dom;
        let Some(node) = dom.nodes.get(id) else {
            return;
        };
        let mut run = Vec::new();
        // The previous block sibling when it has `break-after: avoid`, with the state before it.
        let mut keep: Option<(Mark, usize, i64)> = None;
        let number = |id: usize, attr: &str| {
            dom.element(id)
                .and_then(|e| e.attr(attr))
                .and_then(|v| v.trim().parse::<i64>().ok())
        };
        let ol = dom.element(id).filter(|e| e.tag == "ol");
        // `reversed` counts down, from the number of items unless `start` says otherwise.
        let step: i64 = if ol.is_some_and(|e| e.attr("reversed").is_some()) {
            -1
        } else {
            1
        };
        let items = || {
            let n = node
                .children
                .iter()
                .filter(|&&c| {
                    dom.element(c).is_some() && self.style(c).display == Display::ListItem
                })
                .count();
            i64::try_from(n).unwrap_or(i64::MAX)
        };
        let mut ordinal = ol
            .and_then(|_| number(id, "start"))
            .unwrap_or_else(|| if step < 0 { items() } else { 1 })
            .saturating_sub(step);
        for &c in &node.children {
            let cs = self.style(c);
            // Text nodes share their parent's style, float included.
            if cs.float != Side::None && cs.display != Display::None && dom.element(c).is_some() {
                if !run.is_empty() {
                    if self.inline(id, &run, x, w, flow) {
                        keep = None;
                    }
                    run.clear();
                }
                self.float_box(c, x, w, flow);
                continue;
            }
            if self.is_block(c) {
                let clear = self.clear_y(cs.clear);
                if clear > flow.y + flow.collapsed() {
                    flow.resolve();
                    flow.y = clear;
                }
                if self.style(c).display == Display::ListItem {
                    ordinal = number(c, "value").unwrap_or(ordinal.saturating_add(step));
                }
                if !run.is_empty() {
                    if self.inline(id, &run, x, w, flow) {
                        keep = None;
                    }
                    run.clear();
                }
                let mut mark = self.mark(flow);
                let (lines, prev_end) = (flow.line_tops.len(), flow.y);
                self.ordinal = ordinal;
                let (bx, bw) = self.beside_floats(c, x, w, flow);
                self.block(c, bx, bw, flow);
                if let Some((m, prev, prev_ordinal)) = keep.take()
                    && !self.retrying
                    && self.style(c).break_before != Break::Page
                    && !flow.at_page_top(m.y)
                    && let Some(&(first, _)) = flow.line_tops.get(lines)
                    && flow.page_top(first) > flow.end_page_top(prev_end)
                {
                    // A page break fell between `prev` and `c`: move `prev` along.
                    self.restore(flow, &m);
                    flow.move_to_next_page(m.y);
                    self.retrying = true;
                    self.ordinal = prev_ordinal;
                    self.block(prev, x, w, flow);
                    mark = self.mark(flow);
                    self.ordinal = ordinal;
                    self.block(c, x, w, flow);
                    self.retrying = false;
                }
                keep = (self.style(c).break_after == Break::Avoid).then_some((mark, c, ordinal));
            } else if self.style(c).display != Display::None {
                run.push(c);
            }
        }
        if !run.is_empty() {
            self.inline(id, &run, x, w, flow);
        }
    }

    /// A block with its forced breaks and `break-inside: avoid`.
    fn block(&mut self, id: usize, x: f32, cw: f32, flow: &mut Flow) {
        let s = self.style(id);
        // Items of a flex row sit side by side: no page break between them.
        let in_row = self.flex_item == Some(id);
        let forced = |b: Break| b == Break::Page && !in_row;
        if forced(s.break_before) {
            flow.force_break();
        }
        if s.break_inside == Break::Avoid && flow.paged() && !self.retrying {
            let m = self.mark(flow);
            let (top, bottom) = self.block_box(id, x, cw, flow);
            if bottom - top <= flow.page_h
                && flow.page_top(top) != flow.end_page_top(bottom)
                && !flow.at_page_top(top)
            {
                self.restore(flow, &m);
                flow.move_to_next_page(top);
                self.retrying = true;
                self.block_box(id, x, cw, flow);
                self.retrying = false;
            }
        } else {
            self.block_box(id, x, cw, flow);
        }
        if forced(s.break_after) {
            flow.force_break();
        }
    }

    /// Lays out the block box; returns its border-box top and bottom.
    fn block_box(&mut self, id: usize, x: f32, cw: f32, flow: &mut Flow) -> (f32, f32) {
        let s = self.style(id);
        let ordinal = self.ordinal;
        let pct = |v: Size| match v {
            Size::Pt(p) => p,
            Size::Percent(p) => p * cw / 100.0,
            Size::Auto => 0.0,
        };
        let is_table = s.display == Display::Table;
        let [bt, br, bb, bl] = s.border_width;
        // Tables with collapsed borders have no padding.
        let [pt, pr, pb, pl] = if is_table && s.border_collapse {
            [0.0; 4]
        } else {
            s.padding.map(pct)
        };
        let [mt, mr, mb, mut ml] = s.margin.map(pct);
        let edges = bl + pl + pr + br;
        let avail = (cw - ml - mr - edges).max(0.0);
        let replaced = if self
            .dom
            .element(id)
            .is_some_and(|e| e.tag == "img" || e.tag == "svg")
        {
            self.image_box(id, avail)
        } else {
            None
        };
        let fixed = match (replaced, s.width) {
            (Some((_, w, _)), _) => Some(w),
            (None, _) if self.flex_item == Some(id) => Some(avail),
            (None, Size::Auto) if is_table => Some(self.table_width(id, avail)),
            (None, Size::Auto) => None,
            (None, w) => Some(if s.border_box { pct(w) - edges } else { pct(w) }.max(0.0)),
        };
        // min-width and max-width clamp the content width; a clamped auto
        // width behaves as specified, so auto margins center the box.
        // ponytail: images and flex items are sized elsewhere and not clamped here
        let fixed = if replaced.is_some() || self.flex_item == Some(id) {
            fixed
        } else {
            let content = |v: Size| if s.border_box { pct(v) - edges } else { pct(v) };
            let mut w = fixed.unwrap_or(avail);
            if s.max_width != Size::Auto {
                w = w.min(content(s.max_width));
            }
            w = w.max(content(s.min_width)).max(0.0);
            (fixed.is_some() || (w - avail).abs() > EPS).then_some(w)
        };
        let width = match fixed {
            None => avail,
            Some(content) => {
                let free = (cw - content - edges - ml - mr).max(0.0);
                // Auto margins absorb the free space; only the left one moves the box.
                match (s.margin[3], s.margin[1]) {
                    (Size::Auto, Size::Auto) => ml = free / 2.0,
                    (Size::Auto, _) => ml = free,
                    _ => {}
                }
                content
            }
        };
        // ponytail: percentage heights need a definite containing height; treated as auto
        let content_h = |v: Size| match v {
            Size::Pt(h) if s.border_box => Some((h - bt - pt - pb - bb).max(0.0)),
            Size::Pt(h) => Some(h.max(0.0)),
            _ => None,
        };
        let (min_h, max_h) = (content_h(s.min_height), content_h(s.max_height));
        let clamp_h = |h: f32| max_h.map_or(h, |m| h.min(m)).max(min_h.unwrap_or(0.0));
        let height = match (replaced, content_h(s.height)) {
            (Some((_, _, h)), _) => Some(h),
            (None, h) => h.map(clamp_h),
        };

        let outer_link = self.link;
        if let Some(el) = self.dom.element(id)
            && el.tag == "a"
            && el.attr("href").is_some()
        {
            self.link = Some(id);
        }
        flow.margin(mt);
        let slot = flow.open();
        if let Some((_, _, h)) = replaced {
            // An image is one unit: it moves to the next page whole.
            let start = flow.y + flow.collapsed();
            if flow.crosses(start, bt + pt + h + pb + bb) {
                flow.move_to_next_page(start);
            }
        }
        // A new block formatting context keeps its children's margins in.
        // ponytail: it does not narrow beside outside floats as CSS 2.1 §9.5 wants
        let context =
            s.new_context.contains(&true) || s.float != Side::None || self.flex_item == Some(id);
        if bt > 0.0 || pt > 0.0 || height.is_some() || context {
            flow.resolve();
        }
        flow.y += bt + pt;
        let content_top = flow.y;
        let floats_before = self.floats.len();

        // Reserve slots so backgrounds and borders paint under the content.
        let deco = self.items.len();
        // Geometry does not change how many items the decoration takes.
        let reserved = decor(s, (0.0, 0.0, 0.0, 0.0), [false; 2], None).len();
        for _ in 0..reserved {
            self.items.push(Item::Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
                color: Color::BLACK,
            });
        }
        // ponytail: floats and positioned boxes inside paint later, unclipped
        let clips = s.new_context[1];
        let clip_at = self.items.len();
        if clips {
            self.items.push(Item::Unclip);
        }

        let content_x = x + ml + bl + pl;
        if let Some((image, w, h)) = replaced {
            self.items.push(Item::Image {
                x: content_x,
                y: content_top,
                w,
                h,
                image,
                radii: corner_radii(s.border_radius, w, h),
                alpha: 255,
                node: Some(id),
            });
            flow.line_tops.push((content_top, content_top + h));
        } else if is_table {
            self.table(id, content_x, width, flow);
        } else if s.display == Display::Flex && s.flex.direction.is_column() {
            self.flex_column(id, content_x, width, flow);
        } else if s.display == Display::Flex {
            self.flex(id, content_x, width, height, flow);
        } else if s.display == Display::Grid {
            self.css_grid(id, content_x, width, flow);
        } else if s.columns != (None, None) && self.multicol(id, content_x, width, flow) {
        } else {
            let lines = flow.line_tops.len();
            let inside = s.display == Display::ListItem && s.list_inside;
            if inside {
                self.inside_marker = self.marker_text(id, s, ordinal);
            }
            self.children(id, content_x, width, flow);
            self.inside_marker = None;
            if s.display == Display::ListItem
                && !inside
                && let Some(&(_, baseline)) = flow.line_tops.get(lines)
            {
                self.marker(id, s, ordinal, content_x, baseline);
            }
        }

        if context {
            // Grows to hold the floats inside it.
            flow.resolve();
            let floats = self.floats.get(floats_before..).unwrap_or_default();
            flow.y = floats.iter().map(|f| f.bottom).fold(flow.y, f32::max);
        }
        if let Some(h) = height {
            flow.resolve();
            flow.y = content_top + h;
        } else if min_h.is_some() || max_h.is_some() {
            flow.resolve();
            flow.y = content_top + clamp_h(flow.y - content_top);
        } else if bb > 0.0 || pb > 0.0 {
            flow.resolve();
        }
        flow.y += pb + bb;
        let top = flow.top(slot);
        let bottom = flow.y.max(top);
        self.link = outer_link;
        if let Some(el) = self.dom.element(id) {
            if let Some(anchor) = el.attr("id").filter(|v| !v.is_empty()) {
                self.items.push(Item::Anchor {
                    y: top,
                    id: anchor.to_owned(),
                });
            }
            // ponytail: counter() in string-set shows nothing; a counter in ::before shows through content()
            for (name, parts) in self.style(id).string_set.iter().flat_map(|s| s.iter()) {
                let mut value = String::new();
                for part in parts {
                    match part {
                        crate::css::Content::Text(t) => value.push_str(t),
                        crate::css::Content::Attr(a) => {
                            value.push_str(el.attr(a).unwrap_or_default())
                        }
                        crate::css::Content::Own => self.text_content(id, &mut value),
                        _ => {}
                    }
                }
                self.items.push(Item::Mark {
                    y: top,
                    name: name.clone(),
                    value: value.split_whitespace().collect::<Vec<_>>().join(" "),
                });
            }
            if let Some(level) = heading_level(&el.tag) {
                let mut text = String::new();
                self.text_content(id, &mut text);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    self.items.push(Item::Heading {
                        y: top,
                        level,
                        text,
                    });
                }
            }
        }

        let (bx, bw, bh) = (x + ml, bl + pl + width + pr + br, bottom - top);
        let img = self.background_image(s);
        let rects = decor(s, (bx, top, bw, bh), [false; 2], img);
        for (slot, rect) in self.items[deco..deco + reserved].iter_mut().zip(rects) {
            *slot = rect;
        }
        if clips {
            let [tl, tr, br_, bl_] = if s.rounded() {
                corner_radii(s.border_radius, bw, bh)
            } else {
                [[0.0; 2]; 4]
            };
            // The padding box: radii shrink by the border widths.
            let radii = inner_radii([tl, tr, br_, bl_], [bt, br, bb, bl]);
            if let Some(slot) = self.items.get_mut(clip_at) {
                *slot = Item::Clip {
                    x: bx + bl,
                    y: top + bt,
                    w: (bw - bl - br).max(0.0),
                    h: (bh - bt - bb).max(0.0),
                    radii,
                };
            }
            self.items.push(Item::Unclip);
        }
        if s.position != Position::Static {
            // Boxes positioned against this one, inside its padding box.
            let padding_box = (bx + bl, top + bt, bw - bl - br, (bh - bt - bb).max(0.0));
            let mut guard = 0;
            while let Some(i) = self.pending.iter().rposition(|p| p.cb == Some(id)) {
                guard += 1;
                if guard > 100_000 {
                    break;
                }
                let p = self.pending.remove(i);
                self.absolute(p, padding_box);
            }
        }
        if s.position == Position::Relative {
            let pct = |v: Size| match v {
                Size::Pt(p) => Some(p),
                Size::Percent(p) => Some(p * cw / 100.0),
                Size::Auto => None,
            };
            let [t, r, b, l] = s.inset;
            // ponytail: percentage top and bottom need a definite containing height; treated as 0
            let dy = match (t, b) {
                (Size::Pt(t), _) => t,
                (_, Size::Pt(b)) => -b,
                _ => 0.0,
            };
            let dx = pct(l).or(pct(r).map(|r| -r)).unwrap_or(0.0);
            if dx != 0.0 || dy != 0.0 {
                for item in self.items.get_mut(deco..).into_iter().flatten() {
                    item.shift(dx, dy);
                }
            }
        }
        // ponytail: opacity on inline elements other than images is ignored
        if s.opacity < 1.0 {
            for item in self.items.get_mut(deco..).into_iter().flatten() {
                item.fade(s.opacity);
            }
        }
        self.last_box = BoxSlots {
            deco,
            count: reserved,
            top,
            bottom,
        };
        flow.margin(mb);
        (top, bottom)
    }

    /// Loads an `<img>` and sizes it to fit `avail` width and the page height.
    /// Index of the image at `src`, loaded once.
    fn load_image(&mut self, src: &str) -> Option<usize> {
        if let Some(known) = self.image_ids.get(src) {
            return *known;
        }
        let loaded = image::data_uri(src)
            .or_else(|| (self.resolve)(src))
            .and_then(|bytes| image::decode(&bytes))
            .map(|img| {
                self.images.push(img);
                self.images.len() - 1
            });
        self.image_ids.insert(src.to_owned(), loaded);
        loaded
    }

    /// Inline `<svg>` `id` drawn as an image, once.
    fn svg_image(&mut self, id: usize) -> Option<usize> {
        let key = format!("\0svg{id}");
        if let Some(known) = self.image_ids.get(&key) {
            return *known;
        }
        let loaded = crate::svg::image(self.dom, id).map(|img| {
            self.images.push(img);
            self.images.len() - 1
        });
        self.image_ids.insert(key, loaded);
        loaded
    }

    /// The `background-image` of `s` when it is a loadable URL, with its size in points.
    fn background_image(&mut self, s: &Style) -> Option<(usize, f32, f32)> {
        let crate::css::BgImage::Url(src) = s.background_image.as_deref()? else {
            return None;
        };
        let index = self.load_image(src)?;
        let img = self.images.get(index)?;
        Some((index, img.width as f32 * 0.75, img.height as f32 * 0.75))
    }

    fn image_box(&mut self, id: usize, avail: f32) -> Option<(usize, f32, f32)> {
        let dom = self.dom;
        let el = dom.element(id)?;
        let (index, density) = if el.tag == "svg" {
            (self.svg_image(id)?, 1.0)
        } else {
            image_sources(dom, id)
                .into_iter()
                .find_map(|(src, d)| Some((self.load_image(&src)?, d)))?
        };
        let img = self.images.get(index)?;
        // Pixels are CSS px; a 2x image is half as many px.
        let px = 0.75 / density;
        let (nw, nh) = (img.width as f32 * px, img.height as f32 * px);
        let s = self.style(id);
        let attr = |name: &str| {
            let v: f32 = el.attr(name)?.trim().trim_end_matches("px").parse().ok()?;
            (v.is_finite() && v >= 0.0).then_some(v * 0.75)
        };
        let w = match s.width {
            Size::Pt(v) => Some(v),
            Size::Percent(p) if avail.is_finite() => Some(p * avail / 100.0),
            _ => attr("width"),
        };
        let h = match s.height {
            Size::Pt(v) => Some(v),
            _ => attr("height"),
        };
        let (mut w, mut h) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w * nh / nw),
            (None, Some(h)) => (h * nw / nh, h),
            (None, None) => (nw, nh),
        };
        // Scale down to fit the line and the page.
        if w > avail && w > 0.0 {
            h *= avail / w;
            w = avail;
        }
        if self.page_h.is_finite() && h > self.page_h && h > 0.0 {
            w *= self.page_h / h;
            h = self.page_h;
        }
        Some((index, w.max(0.0), h.max(0.0)))
    }

    /// List marker, ending where the item's content starts (outside position).
    /// The marker of list item `li`: the node whose style draws it (its
    /// `::marker`, else the item) and its text, from `content` or the list style.
    fn marker_text(&self, li: usize, s: &Style, ordinal: i64) -> Option<(usize, String)> {
        let dom = self.dom;
        let marker = dom.nodes.get(li).and_then(|n| {
            n.children
                .iter()
                .copied()
                .find(|&c| dom.element(c).is_some_and(|e| e.tag == "::marker"))
        });
        if let Some(m) = marker {
            let mut text = String::new();
            for &c in dom.nodes.get(m).map_or(&[][..], |n| &n.children) {
                if let Some(NodeData::Text(t)) = dom.nodes.get(c).map(|n| &n.data) {
                    text.push_str(t);
                }
            }
            if !text.is_empty() {
                return Some((m, text));
            }
        }
        let node = marker.unwrap_or(li);
        let f = self.fonts.get(self.font_for(self.style(node)))?;
        let bullet = |options: &[char]| {
            let c = options
                .iter()
                .copied()
                .find(|&c| f.glyph(c) != 0)
                .unwrap_or('-');
            format!("{c} ")
        };
        let text = match s.list_style {
            ListStyle::None => return None,
            ListStyle::Disc => bullet(&['•', '·']),
            ListStyle::Circle => bullet(&['◦', '○', '•']),
            ListStyle::Square => bullet(&['▪', '■', '•']),
            numeric => format!("{}. ", counter_text(ordinal, numeric)),
        };
        Some((node, text))
    }

    /// Draws the `outside` marker of `li`, ending where its content starts.
    fn marker(&mut self, li: usize, s: &Style, ordinal: i64, content_x: f32, baseline: f32) {
        let Some((node, text)) = self.marker_text(li, s, ordinal) else {
            return;
        };
        let s = self.style(node);
        let font = self.font_for(s);
        let width = self.measure(font, &text, s);
        self.items.push(Item::Text {
            x: content_x - width,
            y: baseline,
            font,
            size: s.font_size,
            color: s.color,
            word_spacing: s.word_spacing,
            letter_spacing: s.letter_spacing,
            text,
            node: Some(node),
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn collect(
        &mut self,
        id: usize,
        bg: Option<Color>,
        link: Option<usize>,
        rise: f32,
        avail: f32,
        prev_space: &mut bool,
        out: &mut Vec<Piece>,
    ) {
        let Some(node) = self.dom.nodes.get(id) else {
            return;
        };
        let s = self.style(id);
        match &node.data {
            NodeData::Text(t) => {
                let primary = self.font_for(s);
                let mut font = primary;
                let ws = s.white_space;
                let collapse = matches!(
                    ws,
                    WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine
                );
                let newlines = matches!(
                    ws,
                    WhiteSpace::Pre | WhiteSpace::PreWrap | WhiteSpace::PreLine
                );
                let mut text = String::new();
                let piece = |text: String, font: usize, brk| Piece {
                    node: id,
                    text,
                    font,
                    bg,
                    brk,
                    image: None,
                    link,
                    edge: None,
                    rise,
                    leader: false,
                    atomic: None,
                };
                let t = transform(t, s.text_transform, *prev_space);
                let t = if crate::bidi::has_rtl(&t) {
                    std::borrow::Cow::Owned(crate::bidi::arabic_forms(&t))
                } else {
                    t
                };
                for c in t.chars() {
                    // A character the font lacks starts a run in one that has it.
                    if !c.is_whitespace() {
                        let f = self.font_for_char(primary, c);
                        if f != font {
                            if !text.is_empty() {
                                out.push(piece(std::mem::take(&mut text), font, false));
                            }
                            font = f;
                        }
                    }
                    match c {
                        '\n' if newlines => {
                            out.push(piece(std::mem::take(&mut text), font, false));
                            out.push(piece(String::new(), font, true));
                            *prev_space = true;
                        }
                        '\r' => {}
                        ' ' | '\t' | '\n' | '\x0c' if collapse => {
                            if !*prev_space {
                                text.push(' ');
                                *prev_space = true;
                            }
                        }
                        // ponytail: tabs are 8 spaces, not tab stops
                        '\t' => text.push_str("        "),
                        c => {
                            text.push(c);
                            *prev_space = false;
                        }
                    }
                }
                out.push(piece(text, font, false));
            }
            NodeData::Element(_)
                if s.display != Display::None
                    && matches!(s.position, Position::Absolute | Position::Fixed) =>
            {
                if self.measuring {
                    return;
                }
                let cb = if s.position == Position::Fixed {
                    None
                } else {
                    self.containing_block(id)
                };
                self.pending.push(Pending {
                    id,
                    cb,
                    static_pos: self.static_pos,
                    piece: Some(out.len()),
                });
            }
            NodeData::Element(_) if s.footnote && s.display != Display::None => {
                if self.measuring || self.atomic_depth >= MAX_ATOMIC_DEPTH {
                    return;
                }
                let note = self.note_box(id);
                self.notes.push(note);
                let atomic = Atomic {
                    items: vec![Item::Note {
                        y: 0.0,
                        note: self.notes.len() - 1,
                    }],
                    w: 0.0,
                    h: 0.0,
                    baseline: 0.0,
                };
                out.push(Piece {
                    node: id,
                    text: String::new(),
                    font: 0,
                    bg: None,
                    brk: false,
                    image: None,
                    link: None,
                    edge: None,
                    rise: 0.0,
                    leader: false,
                    atomic: Some(Box::new(atomic)),
                });
            }
            // ponytail: past MAX_ATOMIC_DEPTH nested inline blocks the inner ones flow as inline
            NodeData::Element(el)
                if s.display == Display::InlineBlock
                    && el.tag != "img"
                    && el.tag != "svg"
                    && el.tag != "br"
                    && self.atomic_depth < MAX_ATOMIC_DEPTH =>
            {
                let atomic = self.atomic_box(id, avail);
                out.push(Piece {
                    node: id,
                    text: String::new(),
                    font: 0,
                    bg,
                    brk: false,
                    image: None,
                    link,
                    edge: None,
                    rise: rise + self.baseline_shift(id),
                    leader: false,
                    atomic: Some(Box::new(atomic)),
                });
                *prev_space = false;
            }
            NodeData::Element(el) if el.tag == "::leader" => {
                let mut text = String::new();
                self.text_content(id, &mut text);
                out.push(Piece {
                    node: id,
                    text,
                    font: self.font_for(s),
                    bg,
                    brk: false,
                    image: None,
                    link,
                    edge: None,
                    rise,
                    leader: true,
                    atomic: None,
                });
                *prev_space = false;
            }
            NodeData::Element(el) if s.display != Display::None => {
                let brk = el.tag == "br";
                if brk || el.tag == "img" || el.tag == "svg" {
                    let image = if brk { None } else { self.image_box(id, avail) };
                    if brk || image.is_some() {
                        out.push(Piece {
                            node: id,
                            text: String::new(),
                            font: 0,
                            bg,
                            brk,
                            image,
                            link,
                            edge: None,
                            rise: rise + self.baseline_shift(id),
                            leader: false,
                            atomic: None,
                        });
                        *prev_space = brk;
                    }
                    return;
                }
                let link = if el.tag == "a" && el.attr("href").is_some() {
                    Some(id)
                } else {
                    link
                };
                let rise = rise + self.baseline_shift(id);
                let (ml, left) = inline_edge(s, avail, 3);
                let (mr, right) = inline_edge(s, avail, 1);
                let boxed = s.padding.iter().any(|p| *p != Size::Pt(0.0))
                    || s.border_width.iter().any(|w| *w > 0.0)
                    || ml != 0.0
                    || mr != 0.0
                    || s.box_shadow.is_some()
                    || s.outline.1 != BorderStyle::None
                    || s.background_image.is_some()
                    || (s.background.is_some() && s.rounded());
                // A boxed element draws its own background, under its text.
                let inner_bg = match (boxed, s.background) {
                    (true, Some(_)) => None,
                    (_, own) => own.or(bg),
                };
                let edge = |open, width| Piece {
                    node: id,
                    text: String::new(),
                    font: 0,
                    bg,
                    brk: false,
                    image: None,
                    link,
                    edge: Some((open, width)),
                    rise,
                    leader: false,
                    atomic: None,
                };
                if boxed {
                    out.push(edge(true, ml + left));
                }
                // ponytail: an `id` on an inline element is no link target; only blocks are
                for &c in &node.children {
                    self.collect(c, inner_bg, link, rise, avail, prev_space, out);
                }
                if boxed {
                    out.push(edge(false, right + mr));
                }
            }
            _ => {}
        }
    }

    /// Lays out a run of inline-level siblings as line boxes; false if there were none.
    fn inline(&mut self, container: usize, run: &[usize], x: f32, w: f32, flow: &mut Flow) -> bool {
        let cs = self.style(container);
        let mut pieces = Vec::new();
        let mut prev_space = true;
        self.static_pos = (x, flow.y + flow.collapsed());
        let first_pending = self.pending.len();
        if let Some((node, text)) = self.inside_marker.take() {
            pieces.push(Piece {
                node,
                font: self.font_for(self.style(node)),
                text,
                bg: None,
                brk: false,
                image: None,
                link: None,
                edge: None,
                rise: 0.0,
                leader: false,
                atomic: None,
            });
        }
        for &id in run {
            self.collect(id, None, self.link, 0.0, w, &mut prev_space, &mut pieces);
        }
        let atoms = self.atoms(&pieces);
        let indent = match cs.text_indent {
            Size::Pt(v) => v,
            Size::Percent(p) => p * w / 100.0,
            Size::Auto => 0.0,
        };
        let strut = self.metrics(self.font_for(cs), cs.font_size, cs.line_height);
        let start = flow.y + flow.collapsed();
        // Left offset and width of line `i` beside the floats it meets.
        // ponytail: line i is assumed at start + i * strut height; taller lines or page breaks shift the real bands
        let floats: Vec<FloatBox> = self
            .floats
            .iter()
            .filter(|f| f.bottom > start + EPS && f.x0 < x + w && f.x1 > x)
            .copied()
            .collect();
        let line_h = strut.0 + strut.1;
        let line_box = |i: usize| {
            let first = if i == 0 { indent } else { 0.0 };
            if floats.is_empty() {
                return (first, w - first);
            }
            let y0 = start + i as f32 * line_h;
            let (l, r) = Self::band(&floats, x, w, y0, y0 + line_h);
            (l - x + first, r - l - first)
        };
        let mut lines = self.break_lines(&pieces, atoms, &|i| line_box(i).1);
        if cs.text_overflow_ellipsis && cs.new_context[1] {
            for (i, line) in lines.iter_mut().enumerate() {
                self.ellipsize(&pieces, line, line_box(i).1);
            }
        }
        if lines.is_empty() {
            return false;
        }

        let heights: Vec<(f32, f32)> = lines
            .iter()
            .map(|line| {
                line.atoms
                    .iter()
                    .filter_map(|a| pieces.get(a.piece))
                    .fold(strut, |(ab, be), p| {
                        // Images sit on the baseline.
                        if let Some((_, _, h)) = p.image {
                            return (ab.max(h + p.rise), be.max(-p.rise));
                        }
                        if let Some(a) = &p.atomic {
                            let (h, b) = (a.h, a.baseline);
                            return (ab.max(b + p.rise), be.max(h - b - p.rise));
                        }
                        let s = self.style(p.node);
                        let (a, b) = self.metrics(p.font, s.font_size, s.line_height);
                        (ab.max(a + p.rise), be.max(b - p.rise))
                    })
            })
            .collect();
        // Heights of the footnotes called from each line.
        let notes: Vec<f32> = lines
            .iter()
            .map(|line| {
                line.atoms
                    .iter()
                    .filter_map(|a| pieces.get(a.piece)?.atomic.as_ref())
                    .flat_map(|a| &a.items)
                    .filter_map(|i| match i {
                        Item::Note { note, .. } => self.notes.get(*note).map(|n| n.1),
                        _ => None,
                    })
                    .sum()
            })
            .collect();
        let tops = place_lines(
            flow,
            start,
            &heights,
            &notes,
            cs.orphans as usize,
            cs.widows as usize,
        );
        for (top, h) in tops.iter().zip(&notes) {
            flow.keep(*top, *h);
        }
        // Pushing the first line to the next page moves the enclosing boxes' tops with it.
        if let Some(&first) = tops.first()
            && first != start
        {
            flow.move_to_next_page(start);
        }
        flow.resolve();

        let mut placed: Vec<Option<(f32, f32)>> = vec![None; pieces.len()];
        let mut end = self.static_pos;
        // Inline boxes open on the current line: node, left edge, whether
        // that edge is the box's own, first reserved item.
        let mut open: Vec<(usize, f32, bool, usize, f32)> = Vec::new();
        for (i, line) in lines.iter().enumerate() {
            let (Some(&top), Some(&(above, below))) = (tops.get(i), heights.get(i)) else {
                continue;
            };
            let baseline = top + above;
            flow.line_tops.push((top, baseline));
            let (left, avail) = line_box(i);
            let free = (avail - line.width).max(0.0);
            let spaces: usize = line
                .atoms
                .iter()
                .filter(|a| a.kind == Kind::Space)
                .filter_map(|a| pieces.get(a.piece)?.text.get(a.start..a.end))
                .map(|t| t.matches(' ').count())
                .sum();
            let leaders = line
                .atoms
                .iter()
                .filter(|a| pieces.get(a.piece).is_some_and(|p| p.leader))
                .count();
            let leader_w = free / leaders.max(1) as f32;
            let start_side = if cs.rtl { free } else { 0.0 };
            let (offset, word_spacing) = match cs.text_align {
                _ if leaders > 0 => (0.0, 0.0),
                TextAlign::Start => (start_side, 0.0),
                TextAlign::End => (free - start_side, 0.0),
                TextAlign::Left => (0.0, 0.0),
                TextAlign::Right => (free, 0.0),
                TextAlign::Center => (free / 2.0, 0.0),
                TextAlign::Justify if !line.last && spaces > 0 => (0.0, free / spaces as f32),
                TextAlign::Justify => (start_side, 0.0),
            };
            let mut pen = x + left + offset;
            for o in &mut open {
                *o = (o.0, pen, false, self.reserve_decor(o.0), o.4);
            }
            // Right-to-left text: atoms one by one in visual order, odd levels reversed.
            let visual = self.bidi_line(&pieces, &line.atoms, cs.rtl);
            let atoms: &[Atom] = visual.as_ref().map_or(&line.atoms, |v| &v.0);
            for (g, group) in atoms
                .chunk_by(|a, b| visual.is_none() && a.piece == b.piece)
                .enumerate()
            {
                let reversed = visual.as_ref().is_some_and(|v| v.1.get(g) == Some(&true));
                let (Some(first), Some(last)) = (group.first(), group.last()) else {
                    continue;
                };
                if let Some(slot) = placed.get_mut(first.piece)
                    && slot.is_none()
                {
                    *slot = Some((pen, top));
                }
                let Some(p) = pieces.get(first.piece) else {
                    continue;
                };
                let baseline = baseline - p.rise;
                if let Some((start, width)) = p.edge {
                    let s = self.style(p.node);
                    if start {
                        let ml = inline_edge(s, w, 3).0;
                        let at = self.reserve_decor(p.node);
                        open.push((p.node, pen + ml, true, at, p.rise));
                    } else if let Some(k) = open.iter().rposition(|o| o.0 == p.node) {
                        let o = open.remove(k);
                        let mr = inline_edge(s, w, 1).0;
                        self.place_decor(o, pen + width - mr, true, baseline, w);
                    }
                    pen += width;
                    continue;
                }
                if p.leader {
                    // Whole patterns, ending where the leader does, so the
                    // text after it lines up at the right.
                    let leader_w = first.width + leader_w;
                    let s = self.style(p.node);
                    let pw = self.measure(p.font, &p.text, s);
                    if pw > 0.0 {
                        let n = (leader_w / pw).floor().min(10_000.0) as usize;
                        let text = p.text.repeat(n);
                        let width = pw * n as f32;
                        self.emit_run(p, &text, pen + leader_w - width, baseline, width, 0.0);
                    }
                    pen += leader_w;
                    continue;
                }
                if let Some(a) = &p.atomic {
                    let top = baseline - a.baseline;
                    self.items
                        .extend(a.items.iter().map(|i| i.clone().shifted(pen, top)));
                    pen += a.w;
                    continue;
                }
                if let Some((image, w, h)) = p.image {
                    self.items.push(Item::Image {
                        x: pen,
                        y: baseline - h,
                        w,
                        h,
                        image,
                        radii: corner_radii(self.style(p.node).border_radius, w, h),
                        alpha: 255,
                        node: Some(p.node),
                    });
                    let opacity = self.style(p.node).opacity;
                    if let Some(item) = self.items.last_mut() {
                        item.fade(opacity);
                    }
                    self.link_item(p, pen, baseline - h, w, h);
                    pen += w;
                    continue;
                }
                let Some(text) = p.text.get(first.start..last.end) else {
                    continue;
                };
                let width = group.iter().map(|a| a.width).sum::<f32>()
                    + word_spacing * text.matches(' ').count() as f32;
                if reversed {
                    let text: String = format!("{text}{}", last.suffix.unwrap_or_default())
                        .chars()
                        .rev()
                        .collect();
                    self.emit_run(p, &text, pen, baseline, width, word_spacing);
                } else if let Some(suffix) = last.suffix {
                    let text = format!("{text}{suffix}");
                    self.emit_run(p, &text, pen, baseline, width, word_spacing);
                } else {
                    self.emit_run(p, text, pen, baseline, width, word_spacing);
                }
                pen += width;
            }
            for &o in open.iter().rev() {
                self.place_decor(o, pen, false, baseline - o.4, w);
            }
            end = (pen, top);
            flow.y = baseline + below;
        }
        // Absolute boxes inside the run start where the next content landed.
        for p in self.pending.get_mut(first_pending..).into_iter().flatten() {
            if let Some(k) = p.piece.take() {
                p.static_pos = placed
                    .get(k..)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .next()
                    .copied()
                    .unwrap_or(end);
            }
        }
        true
    }

    /// The atoms of a line in visual order with whether each is at an odd
    /// (right-to-left) level; `None` for a left-to-right line without
    /// right-to-left text, which keeps its order.
    /// ponytail: inline box edges are reordered with the text, so a box
    /// around right-to-left words may lose its padding and borders
    fn bidi_line(
        &self,
        pieces: &[Piece],
        atoms: &[Atom],
        rtl: bool,
    ) -> Option<(Vec<Atom>, Vec<bool>)> {
        use crate::bidi::{Class, has_rtl, levels, visual_order, word_class};
        let text = |a: &Atom| pieces.get(a.piece).and_then(|p| p.text.get(a.start..a.end));
        let overridden = |a: &Atom| {
            pieces.get(a.piece).is_some_and(|p| {
                let s = self.style(p.node);
                s.bidi_override && s.rtl
            })
        };
        if !rtl
            && !atoms
                .iter()
                .any(|a| text(a).is_some_and(has_rtl) || overridden(a))
        {
            return None;
        }
        let classes: Vec<Class> = atoms
            .iter()
            .map(|a| {
                let Some(p) = pieces.get(a.piece) else {
                    return Class::ON;
                };
                let s = self.style(p.node);
                if p.edge.is_some()
                    || p.atomic.is_some()
                    || p.image.is_some()
                    || p.leader
                    || a.kind != Kind::Word
                {
                    Class::ON
                } else if s.bidi_override {
                    Class::from(s.rtl)
                } else {
                    text(a).map_or(Class::ON, word_class)
                }
            })
            .collect();
        let trailing = atoms
            .iter()
            .rev()
            .take_while(|a| a.kind == Kind::Space)
            .count();
        let levels = levels(&classes, rtl, trailing);
        let order = visual_order(&levels);
        let visual = order
            .iter()
            .filter_map(|&i| atoms.get(i).copied())
            .collect();
        let odd = order
            .iter()
            .map(|&i| levels.get(i).is_some_and(|l| l % 2 == 1))
            .collect();
        Some((visual, odd))
    }

    /// How far element `id`'s own `vertical-align` raises its baseline above
    /// its parent's (CSS 2.1 §10.8.1).
    fn baseline_shift(&self, id: usize) -> f32 {
        let parent = || {
            let p = self.dom.nodes.get(id).and_then(|n| n.parent).unwrap_or(id);
            self.style(p).font_size
        };
        match self.style(id).vertical_align {
            // Close to what browsers use, from the parent's font size.
            crate::css::VerticalAlign::Super => parent() / 3.0,
            crate::css::VerticalAlign::Sub => -parent() / 5.0,
            crate::css::VerticalAlign::Shift(Length::Pt(v)) => v,
            _ => 0.0,
        }
    }

    /// Reserves the items an inline box's decoration takes, under what
    /// follows; returns the first.
    fn reserve_decor(&mut self, node: usize) -> usize {
        let at = self.items.len();
        let n = decor(self.style(node), (0.0, 0.0, 0.0, 0.0), [false; 2], None).len();
        let none = Item::Rect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
            color: Color {
                a: 0,
                ..Color::BLACK
            },
        };
        self.items.extend(std::iter::repeat_n(none, n));
        at
    }

    /// Fills the items reserved for inline box `node` on a line at
    /// `baseline`, from `x` to `end`; `closed` when `end` is its own edge.
    /// Padding and borders spread above and below the text without
    /// moving the line, as in CSS.
    fn place_decor(
        &mut self,
        (node, x, own_left, at, _): (usize, f32, bool, usize, f32),
        end: f32,
        closed: bool,
        baseline: f32,
        cw: f32,
    ) {
        let s = self.style(node);
        let (asc, desc, _) = self
            .fonts
            .get(self.font_for(s))
            .map_or((800.0, 200.0, 0.0), Font::vmetrics);
        let em = s.font_size / 1000.0;
        let pad = |i: usize| match s.padding.get(i) {
            Some(Size::Pt(p)) => p.max(0.0),
            Some(Size::Percent(p)) => (p * cw / 100.0).max(0.0),
            _ => 0.0,
        };
        let [bt, _, bb, _] = s.border_width;
        let top = baseline - asc * em - pad(0) - bt;
        let bottom = baseline + desc * em + pad(2) + bb;
        let img = self.background_image(s);
        let items = decor(
            s,
            (x, top, (end - x).max(0.0), bottom - top),
            [!own_left, !closed],
            img,
        );
        // Cutting edges never adds items, but stay inside the reservation.
        let n = items
            .len()
            .min(decor(s, (0.0, 0.0, 0.0, 0.0), [false; 2], None).len());
        if let Some(slots) = self.items.get_mut(at..at + n) {
            for (slot, item) in slots.iter_mut().zip(items) {
                *slot = item;
            }
        }
    }

    fn emit_run(
        &mut self,
        p: &Piece,
        text: &str,
        x: f32,
        baseline: f32,
        width: f32,
        word_spacing: f32,
    ) {
        let s = self.style(p.node);
        let Some(font) = self.fonts.get(p.font) else {
            return;
        };
        let size = s.font_size;
        let em = size / 1000.0;
        let (asc, desc, _) = font.vmetrics();
        if let Some(color) = p.bg {
            self.items.push(Item::Rect {
                x,
                y: baseline - asc * em,
                w: width,
                h: (asc + desc) * em,
                color,
            });
        }
        let text_at = |dx: f32, dy: f32, color: Color, node: Option<usize>| Item::Text {
            x: x + dx,
            y: baseline + dy,
            font: p.font,
            size,
            color,
            word_spacing: word_spacing + s.word_spacing,
            letter_spacing: s.letter_spacing,
            text: text.to_owned(),
            node,
        };
        // The last shadow is the lowest.
        for &(dx, dy, color) in s.text_shadow.iter().flat_map(|t| t.iter()).rev() {
            self.items.push(text_at(dx, dy, color, None));
        }
        self.items.push(text_at(0.0, 0.0, s.color, Some(p.node)));
        self.link_item(p, x, baseline - asc * em, width, (asc + desc) * em);
        let d = s.decoration;
        let color = d.color.unwrap_or(s.color);
        let mut line = |(offset, thickness): (f32, f32), below: bool| {
            let y = if below {
                baseline + offset * em
            } else {
                baseline - offset * em
            };
            let h = thickness * em;
            match d.style {
                DecorationStyle::Solid => self.items.push(Item::Rect {
                    x,
                    y,
                    w: width,
                    h,
                    color,
                }),
                DecorationStyle::Double => {
                    // Two lines a line apart, the second away from the text.
                    let second = if below { y + 2.0 * h } else { y - 2.0 * h };
                    for y in [y, second] {
                        self.items.push(Item::Rect {
                            x,
                            y,
                            w: width,
                            h,
                            color,
                        });
                    }
                }
                DecorationStyle::Dotted | DecorationStyle::Dashed => {
                    self.items.push(Item::Dashed {
                        x,
                        y,
                        w: width,
                        h,
                        color,
                        dotted: d.style == DecorationStyle::Dotted,
                    })
                }
            }
        };
        if d.underline {
            line(font.underline(), true);
        }
        if d.line_through {
            line(font.strikeout(), false);
        }
        if d.overline {
            let (_, thickness) = font.underline();
            line((asc, thickness), false);
        }
    }

    fn link_item(&mut self, p: &Piece, x: f32, y: f32, w: f32, h: f32) {
        let Some(a) = p.link else {
            return;
        };
        if let Some(href) = self.dom.element(a).and_then(|e| e.attr("href")) {
            self.items.push(Item::Link {
                x,
                y,
                w,
                h,
                href: href.to_owned(),
                node: a,
            });
        }
    }

    /// Appends the text under `id`, skipping `display: none`.
    fn text_content(&self, id: usize, out: &mut String) {
        let Some(node) = self.dom.nodes.get(id) else {
            return;
        };
        match &node.data {
            NodeData::Text(t) => out.push_str(t),
            NodeData::Element(_) if self.style(id).display == Display::None => {}
            _ => {
                for &c in &node.children {
                    self.text_content(c, out);
                }
            }
        }
    }

    /// Space above and below the baseline for a font at `size` with `line-height`.
    fn metrics(&self, font: usize, size: f32, lh: LineHeight) -> (f32, f32) {
        let (a, d, gap) = self
            .fonts
            .get(font)
            .map_or((800.0, 200.0, 0.0), Font::vmetrics);
        let (a, d, gap) = (a * size / 1000.0, d * size / 1000.0, gap * size / 1000.0);
        let l = match lh {
            LineHeight::Factor(k) => k * size,
            LineHeight::Len(Length::Pt(v)) => v,
            _ => a + d + gap,
        };
        let half = (l - a - d) / 2.0;
        (a + half, d + half)
    }

    fn atoms(&self, pieces: &[Piece]) -> Vec<Atom> {
        let mut atoms = Vec::new();
        for (i, p) in pieces.iter().enumerate() {
            if p.brk {
                atoms.push(Atom {
                    piece: i,
                    start: 0,
                    end: 0,
                    width: 0.0,
                    kind: Kind::Break,
                    suffix: None,
                });
                continue;
            }
            if p.leader {
                // At least two patterns wide; takes the room left on its line once the line is set.
                let width = 2.0 * self.measure(p.font, &p.text, self.style(p.node));
                atoms.push(Atom {
                    piece: i,
                    start: 0,
                    end: p.text.len(),
                    width,
                    kind: Kind::Word,
                    suffix: None,
                });
                continue;
            }
            if let Some((_, width)) = p.edge {
                // Glued to the words around it, like a letter.
                atoms.push(Atom {
                    piece: i,
                    start: 0,
                    end: 0,
                    width,
                    kind: Kind::Word,
                    suffix: None,
                });
                continue;
            }
            if let Some(width) = p.atomic.as_ref().map(|a| a.w) {
                atoms.push(Atom {
                    piece: i,
                    start: 0,
                    end: 0,
                    width,
                    kind: Kind::Image,
                    suffix: None,
                });
                continue;
            }
            if let Some((_, width, _)) = p.image {
                atoms.push(Atom {
                    piece: i,
                    start: 0,
                    end: 0,
                    width,
                    kind: Kind::Image,
                    suffix: None,
                });
                continue;
            }
            let s = self.style(p.node);
            if self.fonts.get(p.font).is_none() {
                continue;
            }
            let mut start = 0;
            let is_space = |c: char| c == ' ' || c == '\u{200B}';
            while start < p.text.len() {
                let Some(first) = p.text[start..].chars().next() else {
                    break;
                };
                let space = is_space(first);
                let end = p.text[start..]
                    .find(|c| is_space(c) != space)
                    .map_or(p.text.len(), |e| start + e);
                let width = self.measure(p.font, &p.text[start..end], s);
                let kind = if space { Kind::Space } else { Kind::Word };
                atoms.push(Atom {
                    piece: i,
                    start,
                    end,
                    width,
                    kind,
                    suffix: None,
                });
                start = end;
            }
        }
        atoms
    }

    /// Breaks atoms into lines; `room(i)` is the width available to line `i`.
    fn break_lines(
        &self,
        pieces: &[Piece],
        atoms: Vec<Atom>,
        room: &dyn Fn(usize) -> f32,
    ) -> Vec<Line> {
        let ws = |a: &Atom| {
            pieces
                .get(a.piece)
                .map_or(WhiteSpace::Normal, |p| self.style(p.node).white_space)
        };
        let wraps = |a: &Atom| {
            matches!(
                ws(a),
                WhiteSpace::Normal | WhiteSpace::PreWrap | WhiteSpace::PreLine
            )
        };
        let collapsible = |a: &Atom| {
            matches!(
                ws(a),
                WhiteSpace::Normal | WhiteSpace::NoWrap | WhiteSpace::PreLine
            )
        };
        let trimmable =
            |a: &Atom| a.kind == Kind::Space && (collapsible(a) || ws(a) == WhiteSpace::PreWrap);

        let mut lines: Vec<Line> = Vec::new();
        let mut cur: Vec<Atom> = Vec::new();
        let finish = |lines: &mut Vec<Line>, mut atoms: Vec<Atom>, last: bool| {
            while atoms.last().is_some_and(trimmable) {
                atoms.pop();
            }
            let width = atoms.iter().map(|a| a.width).sum();
            lines.push(Line { atoms, width, last });
        };
        // EPS: content measured to exactly the line width must still fit.
        let avail = |lines: &Vec<Line>| room(lines.len()) + EPS;

        for atom in atoms {
            match atom.kind {
                Kind::Break => finish(&mut lines, std::mem::take(&mut cur), true),
                Kind::Space => {
                    if !(cur.is_empty() && collapsible(&atom)) {
                        cur.push(atom);
                    }
                }
                Kind::Word | Kind::Image => {
                    let mut atom = atom;
                    // A word that overflows fills the line up to a hyphen
                    // when it can; the rest goes on as the next atom.
                    while atom.kind == Kind::Word && wraps(&atom) {
                        let width: f32 = cur.iter().map(|a| a.width).sum();
                        let left = avail(&lines) - width;
                        if atom.width <= left {
                            break;
                        }
                        let Some((head, tail)) = self.hyphenate(pieces, atom, left) else {
                            break;
                        };
                        cur.push(head);
                        finish(&mut lines, std::mem::take(&mut cur), false);
                        atom = tail;
                    }
                    let width: f32 = cur.iter().map(|a| a.width).sum();
                    // `word-break: break-all` fills the line with as much of the word as fits.
                    let break_all = pieces
                        .get(atom.piece)
                        .is_some_and(|p| self.style(p.node).word_break == Some(true));
                    if break_all
                        && atom.kind == Kind::Word
                        && wraps(&atom)
                        && !cur.is_empty()
                        && width + atom.width > avail(&lines)
                    {
                        let left = avail(&lines) - width;
                        let parts =
                            self.split_word(pieces, atom, left, room(lines.len() + 1) + EPS);
                        if parts.len() > 1 && parts.first().is_some_and(|p| p.width <= left) {
                            let last = parts.len() - 1;
                            for (k, part) in parts.into_iter().enumerate() {
                                cur.push(part);
                                if k < last {
                                    finish(&mut lines, std::mem::take(&mut cur), false);
                                }
                            }
                            continue;
                        }
                    }
                    // Lines break after spaces and around images.
                    let can_break = |before: &Atom, after: &Atom| {
                        before.kind == Kind::Space
                            || before.kind == Kind::Image
                            || after.kind == Kind::Image
                    };
                    if width + atom.width > avail(&lines)
                        && wraps(&atom)
                        && let Some(at) = (1..=cur.len()).rev().find(|&i| {
                            cur.get(i - 1)
                                .is_some_and(|b| can_break(b, cur.get(i).unwrap_or(&atom)))
                        })
                    {
                        let rest = cur.split_off(at);
                        finish(&mut lines, std::mem::replace(&mut cur, rest), false);
                    }
                    if atom.kind == Kind::Word
                        && cur.is_empty()
                        && atom.width > avail(&lines)
                        && wraps(&atom)
                    {
                        // A word wider than the line: break it between characters.
                        let mut part = atom;
                        let rest = room(lines.len() + 1) + EPS;
                        for piece in self.split_word(pieces, atom, avail(&lines), rest) {
                            if part.start != piece.start {
                                finish(&mut lines, std::mem::take(&mut cur), false);
                            }
                            part = piece;
                            cur.push(piece);
                        }
                    } else {
                        cur.push(atom);
                    }
                }
            }
        }
        if cur.iter().any(|a| a.kind != Kind::Space) {
            finish(&mut lines, cur, true);
        } else if let Some(line) = lines.last_mut() {
            line.last = true;
        }
        lines
    }

    /// Cuts a line wider than `room` so that it ends in an ellipsis and fits
    /// (`text-overflow: ellipsis`).
    fn ellipsize(&self, pieces: &[Piece], line: &mut Line, room: f32) {
        if line.width <= room + EPS {
            return;
        }
        let mut width = 0.0;
        let mut kept = Vec::new();
        for atom in std::mem::take(&mut line.atoms) {
            let Some(p) = pieces.get(atom.piece) else {
                continue;
            };
            let s = self.style(p.node);
            let font = self.fonts.get(p.font);
            let mark = if font.is_some_and(|f| f.glyph('…') != 0) {
                "…"
            } else {
                "..."
            };
            let mark_w = self.measure(p.font, mark, s);
            let atomic = p.image.is_some() || p.atomic.is_some();
            if width + atom.width + mark_w <= room + EPS || atomic && kept.is_empty() {
                width += atom.width;
                kept.push(atom);
                continue;
            }
            // The longest start of this atom that fits with the mark.
            // ponytail: an image there is dropped and gets no mark
            if atomic || p.edge.is_some() {
                break;
            }
            let text = p.text.get(atom.start..atom.end).unwrap_or_default();
            let bounds: Vec<usize> = text.char_indices().map(|(i, _)| i).skip(1).collect();
            let fits = |end: usize| {
                let head = text.get(..end).unwrap_or_default();
                width + self.measure(p.font, head, s) + mark_w <= room + EPS
            };
            let cut = bounds.partition_point(|&end| fits(end));
            let end = if atom.kind == Kind::Word {
                bounds
                    .get(..cut)
                    .and_then(|b| b.last())
                    .copied()
                    .unwrap_or(0)
            } else {
                0
            };
            if end == 0 {
                while kept.last().is_some_and(|a: &Atom| a.kind == Kind::Space) {
                    if let Some(a) = kept.pop() {
                        width -= a.width;
                    }
                }
            }
            let head = text.get(..end).unwrap_or_default();
            let w = self.measure(p.font, head, s) + mark_w;
            // Runs are drawn from their first atom's start to their last's
            // end: an empty head goes right after the last word kept.
            let start = match kept.last() {
                Some(a) if end == 0 && a.piece == atom.piece => a.end,
                _ => atom.start,
            };
            kept.push(Atom {
                start,
                end: start + end,
                width: w,
                kind: Kind::Word,
                suffix: Some(mark),
                ..atom
            });
            width += w;
            break;
        }
        line.atoms = kept;
        line.width = width;
    }

    /// Splits `atom` at its last hyphenation point whose head, hyphen
    /// included, fits `room`.
    fn hyphenate(&self, pieces: &[Piece], atom: Atom, room: f32) -> Option<(Atom, Atom)> {
        let p = pieces.get(atom.piece)?;
        let s = self.style(p.node);
        if s.hyphens == Hyphens::None {
            return None;
        }
        let text = p.text.get(atom.start..atom.end)?;
        let dash = self.measure(p.font, "-", s);
        for at in hyphen::points(text, s.hyphens == Hyphens::Auto)
            .into_iter()
            .rev()
        {
            let (Some(head), Some(tail)) = (text.get(..at), text.get(at..)) else {
                continue;
            };
            let width = self.measure(p.font, head, s) + dash;
            if width <= room {
                let tail_width = self.measure(p.font, tail, s);
                return Some((
                    Atom {
                        end: atom.start + at,
                        width,
                        suffix: Some("-"),
                        ..atom
                    },
                    Atom {
                        start: atom.start + at,
                        width: tail_width,
                        ..atom
                    },
                ));
            }
        }
        None
    }

    /// Splits an overlong word into parts; the first fits `first`, the rest `w`.
    fn split_word(&self, pieces: &[Piece], atom: Atom, first: f32, w: f32) -> Vec<Atom> {
        let Some(p) = pieces.get(atom.piece) else {
            return vec![atom];
        };
        let (Some(font), size) = (self.fonts.get(p.font), self.style(p.node).font_size) else {
            return vec![atom];
        };
        let ls = self.style(p.node).letter_spacing;
        let Some(text) = p.text.get(atom.start..atom.end).filter(|t| !t.is_empty()) else {
            return vec![atom];
        };
        let mut parts = Vec::new();
        let (mut start, mut width, mut limit) = (atom.start, 0.0, first);
        let mut prev: Option<(char, u16)> = None;
        for (i, c) in text.char_indices() {
            let g = font.glyph(c);
            let at = atom.start + i;
            // Kerning counts only between characters of the same part.
            let kern = match prev {
                Some((pc, pg)) if at > start => self.kern(p.font, pc, pg, c, g),
                _ => 0.0,
            };
            let cw = (kern + font.advance(g)) * size / 1000.0 + ls;
            if width + cw > limit && at > start {
                parts.push(Atom {
                    start,
                    end: at,
                    width,
                    ..atom
                });
                (start, width, limit) = (at, 0.0, w);
                width += font.advance(g) * size / 1000.0 + ls;
            } else {
                width += cw;
            }
            prev = Some((c, g));
        }
        parts.push(Atom {
            start,
            end: atom.end,
            width,
            ..atom
        });
        parts
    }
}

/// `n` written in counter style `style`, as `counter()` shows it.
pub(crate) fn counter_text(n: i64, style: ListStyle) -> String {
    match style {
        ListStyle::None => String::new(),
        ListStyle::Disc => "•".into(),
        ListStyle::Circle => "◦".into(),
        ListStyle::Square => "▪".into(),
        ListStyle::Decimal => n.to_string(),
        ListStyle::LowerAlpha => alpha(n).to_lowercase(),
        ListStyle::UpperAlpha => alpha(n),
        ListStyle::LowerRoman => roman(n).to_lowercase(),
        ListStyle::UpperRoman => roman(n),
    }
}

/// Bijective base-26: 1 → A, 26 → Z, 27 → AA. Non-positive numbers stay decimal.
fn alpha(mut n: i64) -> String {
    if n <= 0 {
        return n.to_string();
    }
    let mut out = Vec::new();
    while n > 0 {
        n -= 1;
        out.push(char::from(b'A' + (n % 26) as u8));
        n /= 26;
    }
    out.iter().rev().collect()
}

/// Roman numerals for 1..=3999; anything else stays decimal.
fn roman(n: i64) -> String {
    if !(1..=3999).contains(&n) {
        return n.to_string();
    }
    const DIGITS: [(i64, &str); 13] = [
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut n = n;
    let mut out = String::new();
    for (value, digits) in DIGITS {
        while n >= value {
            out.push_str(digits);
            n -= value;
        }
    }
    out
}

/// Sources to try for `<img>` `id`, best first, with their pixel density:
/// the `<source>`s of an enclosing `<picture>` whose `media` and `type` fit,
/// then the image's own `srcset`, then its `src` (HTML §4.8.4.3).
/// ponytail: the densest candidate wins; `sizes` is ignored and a `w`
/// descriptor counts as 1x
fn image_sources(dom: &Dom, id: usize) -> Vec<(String, f32)> {
    let mut out = Vec::new();
    // Candidates of one srcset, densest first.
    let srcset = |set: &str, out: &mut Vec<(String, f32)>| {
        let mut list: Vec<(String, f32)> = set
            .split(',')
            .filter_map(|c| {
                let mut parts = c.split_whitespace();
                let url = parts.next()?.to_owned();
                let d = match parts.next() {
                    Some(x) if x.ends_with('x') => x.trim_end_matches('x').parse().ok()?,
                    _ => 1.0,
                };
                (d > 0.0 && f32::is_finite(d)).then_some((url, d))
            })
            .collect();
        list.sort_by(|a, b| b.1.total_cmp(&a.1));
        out.extend(list);
    };
    let picture = dom
        .nodes
        .get(id)
        .and_then(|n| n.parent)
        .filter(|&p| dom.element(p).is_some_and(|e| e.tag == "picture"));
    if let Some(p) = picture.and_then(|p| dom.nodes.get(p)) {
        for &c in &p.children {
            let Some(source) = dom.element(c).filter(|e| e.tag == "source") else {
                continue;
            };
            let media = source.attr("media").is_none_or(crate::css::media_matches);
            let kind = source.attr("type").is_none_or(|t| {
                matches!(
                    t.trim().to_ascii_lowercase().as_str(),
                    "image/png" | "image/jpeg" | "image/jpg"
                )
            });
            if media
                && kind
                && let Some(set) = source.attr("srcset")
            {
                srcset(set, &mut out);
            }
        }
    }
    if let Some(el) = dom.element(id) {
        if let Some(set) = el.attr("srcset") {
            srcset(set, &mut out);
        }
        if let Some(src) = el.attr("src").filter(|s| !s.trim().is_empty()) {
            out.push((src.to_owned(), 1.0));
        }
    }
    out
}

/// Tops of lines with `heights` (above, below the baseline) starting at
/// `start`, breaking pages between lines with orphans and widows honored
/// when that is possible (CSS Fragmentation §4.4).
fn place_lines(
    flow: &Flow,
    start: f32,
    heights: &[(f32, f32)],
    notes: &[f32],
    orphans: usize,
    widows: usize,
) -> Vec<f32> {
    let n = heights.len();
    let h = |i: usize| heights.get(i).map_or(0.0, |(a, b)| a + b);
    let note = |i: usize| notes.get(i).copied().unwrap_or(0.0);
    let mut tops = vec![start; n];
    // First line of the paragraph on the current page.
    let mut seg = 0;
    let mut y = start;
    let mut i = 0;
    while i < n {
        // Footnotes of this paragraph's lines on this page, this line's included.
        let called: f32 = (seg..=i).map(note).sum();
        let crossing = flow.crosses(y, h(i) + flow.note_room(y, called));
        // Lines that end exactly at the bottom of a page break there too,
        // without crossing anything.
        let flush = flow.paged() && i > seg && y > tops[seg] + EPS && flow.at_page_top(y);
        if crossing || flush {
            let mut b = i.min(n.saturating_sub(widows)).max(seg);
            if b < seg + orphans {
                b = seg;
            }
            if b == seg && flow.at_page_top(tops[seg]) {
                b = i;
            }
            // A flush break at `i` already has `y` at the top of the next page.
            if b != i || crossing {
                y = flow.next_page(if b == i { y } else { tops[b] });
            }
            i = b;
            seg = b;
        }
        tops[i] = y;
        y += h(i);
        i += 1;
    }
    tops
}

/// Corner radii for a `w` by `h` box, percentages of the smaller side,
/// scaled down together when adjacent ones would overlap (CSS Backgrounds §5.5).
fn corner_radii(r: [[Size; 2]; 4], w: f32, h: f32) -> Radii {
    let len = |v: Size, side: f32| match v {
        Size::Pt(p) => p.max(0.0),
        Size::Percent(p) => (p * side / 100.0).max(0.0),
        Size::Auto => 0.0,
    };
    // A corner with either radius zero is square.
    let r = r.map(|[x, y]| {
        let (x, y) = (len(x, w), len(y, h));
        if x > 0.0 && y > 0.0 { [x, y] } else { [0.0; 2] }
    });
    let [tl, tr, br, bl] = r;
    let fit = |side: f32, sum: f32| if sum > side { side / sum } else { 1.0 };
    let f = fit(w, tl[0] + tr[0])
        .min(fit(w, bl[0] + br[0]))
        .min(fit(h, tl[1] + bl[1]))
        .min(fit(h, tr[1] + br[1]));
    r.map(|[x, y]| [x * f, y * f])
}

/// Radii of the box inside borders `[top, right, bottom, left]` wide
/// (CSS Backgrounds §5.2).
pub fn inner_radii(r: Radii, [t, rw, b, l]: [f32; 4]) -> Radii {
    let shrink = |[x, y]: [f32; 2], dx: f32, dy: f32| {
        let (x, y) = ((x - dx).max(0.0), (y - dy).max(0.0));
        if x > 0.0 && y > 0.0 { [x, y] } else { [0.0; 2] }
    };
    let [tl, tr, br, bl] = r;
    [
        shrink(tl, l, t),
        shrink(tr, rw, t),
        shrink(br, rw, b),
        shrink(bl, l, b),
    ]
}

/// Radii grown by `d` on every side, for outlines and shadows; square
/// corners stay square.
fn grown_radii(r: Radii, d: f32, w: f32, h: f32) -> Radii {
    r.map(|[x, y]| {
        if x > 0.0 && y > 0.0 {
            [(x + d).clamp(0.0, w / 2.0), (y + d).clamp(0.0, h / 2.0)]
        } else {
            [0.0; 2]
        }
    })
}

/// `text` after `text-transform`; `word_start` says whether the text that
/// came before ended a word, for `capitalize`.
fn transform(text: &str, t: TextTransform, word_start: bool) -> std::borrow::Cow<'_, str> {
    match t {
        TextTransform::None => text.into(),
        TextTransform::Uppercase => text.to_uppercase().into(),
        TextTransform::Lowercase => text.to_lowercase().into(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut start = word_start;
            for c in text.chars() {
                if start && c.is_alphanumeric() {
                    out.extend(c.to_uppercase());
                } else {
                    out.push(c);
                }
                start = c.is_whitespace() || (start && !c.is_alphanumeric());
            }
            out.into()
        }
    }
}

/// A border side as a rectangle in `style`.
/// Background and border items of a box styled `s` with border box
/// `(x, y, w, h)`. `cut` drops the left and right edge, border and corners,
/// where an inline box breaks across lines.
/// `img`: the loaded `background-image` with its natural size.
fn decor(
    s: &Style,
    (x, y, w, h): (f32, f32, f32, f32),
    cut: [bool; 2],
    img: Option<(usize, f32, f32)>,
) -> Vec<Item> {
    let mut widths = s.border_width;
    let mut radii = if s.rounded() {
        corner_radii(s.border_radius, w, h)
    } else {
        [[0.0; 2]; 4]
    };
    if cut[0] {
        widths[3] = 0.0;
        radii[0] = [0.0; 2];
        radii[3] = [0.0; 2];
    }
    if cut[1] {
        widths[1] = 0.0;
        radii[1] = [0.0; 2];
        radii[2] = [0.0; 2];
    }
    let rounded = s.rounded();
    let [bt, br, bb, bl] = widths;
    let borders: Vec<usize> = (0..4).filter(|&i| widths[i] > 0.0).collect();
    let color = |side: usize| {
        s.border_color
            .get(side)
            .copied()
            .flatten()
            .unwrap_or(s.color)
    };
    // Rounded borders of one color and solid style draw as one ring;
    // others keep square corners.
    let ring = rounded
        && borders.first().is_some_and(|&f| {
            borders.iter().all(|&i| {
                color(i) == color(f) && s.border_style.get(i) == Some(&BorderStyle::Solid)
            })
        });
    let mut out = Vec::new();
    if let Some(([dx, dy, blur, spread], color)) = s.box_shadow {
        shadow(
            &mut out,
            (x + dx, y + dy, w, h),
            radii,
            blur.max(0.0),
            spread,
            color,
        );
    }
    if let Some(bg) = s.background {
        out.push(if rounded {
            Item::Round {
                x,
                y,
                w,
                h,
                radii,
                color: bg,
                ring: None,
                shadow: false,
            }
        } else {
            Item::Rect {
                x,
                y,
                w,
                h,
                color: bg,
            }
        });
    }
    if let Some(bg) = &s.background_image {
        let [bt, br, bb, bl] = widths;
        let area = (
            x + bl,
            y + bt,
            (w - bl - br).max(0.0),
            (h - bt - bb).max(0.0),
        );
        let fill = background_fill(s, bg, area, img);
        // One item whatever the geometry: decor reserves by style alone.
        out.push(match fill {
            Some((fill, alpha)) => Item::Background {
                x,
                y,
                w,
                h,
                radii,
                fill,
                alpha,
            },
            None => Item::Rect {
                x,
                y,
                w: 0.0,
                h: 0.0,
                color: Color {
                    a: 0,
                    ..Color::BLACK
                },
            },
        });
    }
    if ring {
        out.push(Item::Round {
            x,
            y,
            w,
            h,
            radii,
            color: borders.first().map_or(s.color, |&f| color(f)),
            ring: Some(widths),
            shadow: false,
        });
    }
    for side in borders.into_iter().filter(|_| !ring) {
        let (bx, by, bw, bh) = match side {
            0 => (x, y, w, bt),
            1 => (x + w - br, y, br, h),
            2 => (x, y + h - bb, w, bb),
            _ => (x, y, bl, h),
        };
        let style = s
            .border_style
            .get(side)
            .copied()
            .unwrap_or(BorderStyle::Solid);
        border(&mut out, style, side, (bx, by, bw, bh), color(side));
    }
    outline(&mut out, s, (x, y, w, h), radii, cut);
    out
}

/// The `outline` of the border box `(x, y, w, h)`: outside it by the
/// offset, on no cut side.
/// ponytail: painted with the box's background, under the content, not over it
/// How `bg` paints the padding box `area` of a box styled `s`.
fn background_fill(
    s: &Style,
    bg: &crate::css::BgImage,
    (ax, ay, aw, ah): (f32, f32, f32, f32),
    img: Option<(usize, f32, f32)>,
) -> Option<(Fill, u8)> {
    use crate::css::{BgImage, BgSize, GradientDir};
    let along = |v: Length, total: f32| match v {
        Length::Pt(p) => Some(p),
        Length::Percent(p) => Some(p * total / 100.0),
        Length::Em(e) | Length::Rem(e) => Some(e * s.font_size),
        Length::Auto => None,
    };
    match bg {
        BgImage::Url(_) => {
            let (image, nw, nh) = img?;
            if nw <= 0.0 || nh <= 0.0 {
                return None;
            }
            let (tw, th) = match s.background_size {
                BgSize::Cover | BgSize::Contain => {
                    let (kx, ky) = (aw / nw, ah / nh);
                    let k = if s.background_size == BgSize::Cover {
                        kx.max(ky)
                    } else {
                        kx.min(ky)
                    };
                    (nw * k, nh * k)
                }
                BgSize::Fixed(w, h) => match (along(w, aw), along(h, ah)) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => (w, w * nh / nw),
                    (None, Some(h)) => (h * nw / nh, h),
                    (None, None) => (nw, nh),
                },
            };
            // A repeating tile is at least a hundredth of the area, so a viewer
            // never draws millions of them.
            let tw = if s.background_repeat[0] {
                tw.max(aw / 100.0)
            } else {
                tw
            };
            let th = if s.background_repeat[1] {
                th.max(ah / 100.0)
            } else {
                th
            };
            if !(tw > 0.01 && th > 0.01 && tw.is_finite() && th.is_finite()) {
                return None;
            }
            let pos = |p: Size, free: f32| match p {
                Size::Pt(v) => v,
                Size::Percent(p) => free * p / 100.0,
                Size::Auto => 0.0,
            };
            let [px, py] = s.background_position;
            let tile = [ax + pos(px, aw - tw), ay + pos(py, ah - th), tw, th];
            Some((
                Fill::Image {
                    image,
                    tile,
                    repeat: s.background_repeat,
                },
                255,
            ))
        }
        BgImage::Linear { dir, stops } => {
            // CSS Images 3 §3.1: the line runs through the center, long
            // enough that the corners get the end colors.
            let (dx, dy) = match *dir {
                GradientDir::Angle(a) => (a.to_radians().sin(), -a.to_radians().cos()),
                GradientDir::Corner(sx, sy) => {
                    let n = aw.hypot(ah).max(f32::EPSILON);
                    (sx * ah / n, sy * aw / n)
                }
            };
            let len = (aw * dx).abs() + (ah * dy).abs();
            let (cx, cy) = (ax + aw / 2.0, ay + ah / 2.0);
            let line = [
                cx - dx * len / 2.0,
                cy - dy * len / 2.0,
                cx + dx * len / 2.0,
                cy + dy * len / 2.0,
            ];
            // Missing positions: 0 and 1 at the ends, evenly spaced between.
            let mut at: Vec<Option<f32>> = stops
                .iter()
                .map(|(_, p)| {
                    p.and_then(|p| along(p, len))
                        .map(|v| v / len.max(f32::EPSILON))
                })
                .collect();
            let last = at.len().saturating_sub(1);
            if let Some(first) = at.first_mut() {
                first.get_or_insert(0.0);
            }
            if let Some(end) = at.get_mut(last) {
                end.get_or_insert(1.0);
            }
            let mut out: Vec<(f32, Color)> = Vec::with_capacity(at.len());
            let mut i = 0;
            while i < at.len() {
                let prev = out.last().map_or(0.0, |p| p.0);
                if let Some(Some(t)) = at.get(i) {
                    let c = stops.get(i).map_or(Color::BLACK, |s| s.0);
                    out.push((t.max(prev), c));
                    i += 1;
                    continue;
                }
                // A run of unplaced stops up to the next placed one.
                let j = (i..at.len())
                    .find(|&j| at.get(j).is_some_and(Option::is_some))
                    .unwrap_or(last);
                let next = at.get(j).copied().flatten().unwrap_or(1.0).max(prev);
                let n = (j - i + 1) as f32;
                for k in i..j {
                    let c = stops.get(k).map_or(Color::BLACK, |s| s.0);
                    out.push((prev + (next - prev) * (k - i + 1) as f32 / n, c));
                }
                i = j;
            }
            // ponytail: stops of different alpha draw opaque; one shared alpha applies to the whole
            let alpha = out.first().map_or(255, |s| s.1.a);
            let alpha = if out.iter().all(|s| s.1.a == alpha) {
                alpha
            } else {
                255
            };
            Some((
                Fill::Linear {
                    line,
                    stops: Rc::from(out),
                },
                alpha,
            ))
        }
    }
}

fn outline(
    out: &mut Vec<Item>,
    s: &Style,
    (x, y, w, h): (f32, f32, f32, f32),
    radii: Radii,
    cut: [bool; 2],
) {
    let (ow, style, color, offset) = s.outline;
    if style == BorderStyle::None || ow <= 0.0 || !ow.is_finite() || !offset.is_finite() {
        return;
    }
    let color = color.unwrap_or(s.color);
    let d = offset + ow;
    let left = if cut[0] { x } else { x - d };
    let right = if cut[1] { x + w } else { x + w + d };
    let (oy, ow_, oh) = (y - d, (right - left).max(0.0), (h + 2.0 * d).max(0.0));
    if style == BorderStyle::Solid && radii.iter().flatten().any(|r| *r > 0.0) {
        let widths = [
            ow,
            if cut[1] { 0.0 } else { ow },
            ow,
            if cut[0] { 0.0 } else { ow },
        ];
        out.push(Item::Round {
            x: left,
            y: oy,
            w: ow_,
            h: oh,
            radii: grown_radii(radii, d, ow_, oh),
            color,
            ring: Some(widths),
            shadow: false,
        });
        return;
    }
    border(out, style, 0, (left, oy, ow_, ow), color);
    border(out, style, 2, (left, oy + oh - ow, ow_, ow), color);
    if !cut[0] {
        border(out, style, 3, (left, oy, ow, oh), color);
    }
    if !cut[1] {
        border(out, style, 1, (right - ow, oy, ow, oh), color);
    }
}

/// Layers of a box shadow for the box `(x, y, w, h)` with corner `radii`.
/// The blur is faked with layers stacked from `blur / 2` outside the
/// spread edge to `blur / 2` inside it, so the shadow fades in evenly
/// across the blur and reaches its color inside.
/// ponytail: shows through transparent backgrounds, which CSS clips out
fn shadow(
    out: &mut Vec<Item>,
    (x, y, w, h): (f32, f32, f32, f32),
    radii: Radii,
    blur: f32,
    spread: f32,
    color: Color,
) {
    const LAYERS: u8 = 8;
    let layers = if blur > 0.0 { LAYERS } else { 1 };
    let alpha = f32::from(color.a) / 255.0;
    // Coverage after k layers from the outside is alpha * k / layers.
    let coverage = |k: u8| alpha * f32::from(k) / f32::from(layers);
    for i in 0..layers {
        let below = coverage(i);
        let each = (coverage(i + 1) - below) / (1.0 - below).max(1e-6);
        let color = Color {
            a: (each * 255.0).round().clamp(1.0, 255.0) as u8,
            ..color
        };
        let t = (f32::from(i) + 0.5) / f32::from(layers);
        let grow = spread + blur * (0.5 - t);
        // Always one item per layer: callers reserve by count.
        let (w, h) = ((w + 2.0 * grow).max(0.0), (h + 2.0 * grow).max(0.0));
        out.push(Item::Round {
            x: x - grow,
            y: y - grow,
            w,
            h,
            radii: grown_radii(radii, grow, w, h),
            color,
            ring: None,
            shadow: true,
        });
    }
}

/// Margin and border-plus-padding on `side` (1 right, 3 left) of an inline box.
fn inline_edge(s: &Style, cw: f32, side: usize) -> (f32, f32) {
    let pct = |v: Option<&Size>| match v {
        Some(Size::Pt(p)) => *p,
        Some(Size::Percent(p)) => p * cw / 100.0,
        _ => 0.0,
    };
    let bw = s.border_width.get(side).copied().unwrap_or(0.0);
    (
        pct(s.margin.get(side)),
        bw + pct(s.padding.get(side)).max(0.0),
    )
}

/// Draws border `side` (top, right, bottom, left) filling `x, y, w, h`.
/// The item count depends on the style alone, as decorations reserve by style.
fn border(
    out: &mut Vec<Item>,
    style: BorderStyle,
    side: usize,
    (x, y, w, h): (f32, f32, f32, f32),
    color: Color,
) {
    // Lit from the top left: 3D styles shade with a darker tone (CSS 2.1 §8.5.3).
    let dark = {
        let k = |v: u8| (u16::from(v) * 2 / 3) as u8;
        Color {
            r: k(color.r),
            g: k(color.g),
            b: k(color.b),
            a: color.a,
        }
    };
    let top_left = side == 0 || side == 3;
    // The part of the side from `a` to `b` of its thickness, from the outer edge.
    let part = |a: f32, b: f32, color: Color| {
        let (x, y, w, h) = match side {
            0 => (x, y + a * h, w, (b - a) * h),
            2 => (x, y + h - b * h, w, (b - a) * h),
            3 => (x + a * w, y, (b - a) * w, h),
            _ => (x + w - b * w, y, (b - a) * w, h),
        };
        Item::Rect { x, y, w, h, color }
    };
    let (lit, shade) = if top_left {
        (color, dark)
    } else {
        (dark, color)
    };
    match style {
        BorderStyle::Dashed | BorderStyle::Dotted => out.push(Item::Dashed {
            x,
            y,
            w,
            h,
            color,
            dotted: style == BorderStyle::Dotted,
        }),
        BorderStyle::Solid | BorderStyle::None => out.push(Item::Rect { x, y, w, h, color }),
        BorderStyle::Double => {
            out.push(part(0.0, 1.0 / 3.0, color));
            out.push(part(2.0 / 3.0, 1.0, color));
        }
        BorderStyle::Inset => out.push(part(0.0, 1.0, shade)),
        BorderStyle::Outset => out.push(part(0.0, 1.0, lit)),
        BorderStyle::Groove => {
            out.push(part(0.0, 0.5, shade));
            out.push(part(0.5, 1.0, lit));
        }
        BorderStyle::Ridge => {
            out.push(part(0.0, 0.5, lit));
            out.push(part(0.5, 1.0, shade));
        }
    }
}

fn heading_level(tag: &str) -> Option<u8> {
    match tag.as_bytes() {
        [b'h', d @ b'1'..=b'6'] => Some(d - b'0'),
        _ => None,
    }
}

/// Best face for a family list: first family present (else the first
/// font's family), then matching style, then closest weight.
pub fn pick(faces: &[(&str, u16, bool)], families: &[String], weight: u16, italic: bool) -> usize {
    let default = faces.first().map_or("", |f| f.0);
    let family = families
        .iter()
        .map(String::as_str)
        .find(|fam| faces.iter().any(|f| f.0 == *fam))
        .unwrap_or(default);
    faces
        .iter()
        .enumerate()
        .filter(|(_, f)| f.0 == family)
        .min_by_key(|(_, f)| (f.2 != italic, f.1.abs_diff(weight)))
        .map_or(0, |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{html, style};

    const NOTO: &[u8] = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");

    fn lay(src: &str, width: f32) -> Layout {
        paged(src, width, f32::INFINITY)
    }

    fn paged(src: &str, width: f32, page_h: f32) -> Layout {
        let fonts = [Font::new(NOTO).unwrap()];
        let mut dom = html::parse(src);
        let mut styled = style::cascade(&dom, &|_| None);
        style::insert_pseudos(&mut dom, &mut styled, &Default::default());
        layout(&dom, &styled.styles, &fonts, width, page_h, &|_| None)
    }

    /// Line tops (baseline minus the 12pt line's ascent share) grouped by page.
    fn pages(l: &Layout, page_h: f32) -> Vec<Vec<String>> {
        let mut out: Vec<Vec<String>> = Vec::new();
        for (_, y, text) in texts(l) {
            let p = (y / page_h) as usize;
            out.resize_with(out.len().max(p + 1), Vec::new);
            out[p].push(text.trim().to_string());
        }
        out
    }

    fn para(n: usize) -> String {
        (1..=n)
            .map(|i| format!("l{i}"))
            .collect::<Vec<_>>()
            .join("<br>")
    }

    #[test]
    fn lines_flow_onto_pages() {
        // 12pt lines, 50pt pages: four lines fit on a page.
        let l = paged(
            &format!("{BODY}<p style='orphans: 1; widows: 1'>{}</p>", para(9)),
            100.0,
            50.0,
        );
        assert_eq!(
            pages(&l, 50.0),
            [
                vec!["l1", "l2", "l3", "l4"],
                vec!["l5", "l6", "l7", "l8"],
                vec!["l9"]
            ]
        );
        // The first line on a new page starts right at its top.
        let t = texts(&l);
        assert!(t[4].1 > 50.0 && t[4].1 < 62.0);
    }

    #[test]
    fn widows_and_orphans() {
        let l = paged(&format!("{BODY}<p>{}</p>", para(5)), 100.0, 50.0);
        assert_eq!(pages(&l, 50.0), [vec!["l1", "l2", "l3"], vec!["l4", "l5"]]);
        // Only one line would stay on the first page: the paragraph moves whole.
        let l = paged(
            &format!("{BODY}<div style='height: 30pt'></div><p>{}</p>", para(3)),
            100.0,
            50.0,
        );
        assert_eq!(pages(&l, 50.0), [vec![], vec!["l1", "l2", "l3"]]);
    }

    #[test]
    fn forced_breaks() {
        let l = paged(
            &format!(
                "{BODY}<p style='break-before: page'>a</p><p style='page-break-after: always'>b</p><p>c</p>"
            ),
            100.0,
            50.0,
        );
        // No blank first page for a break before the very first content.
        assert_eq!(pages(&l, 50.0), [vec!["a", "b"], vec!["c"]]);
    }

    #[test]
    fn avoid_inside_and_keep_heading() {
        let src = format!(
            "{BODY}<p>a</p><p>b</p><div style='break-inside: avoid'>{}</div>",
            para(3)
        );
        let l = paged(&src, 100.0, 50.0);
        assert_eq!(pages(&l, 50.0), [vec!["a", "b"], vec!["l1", "l2", "l3"]]);
        // H would be the last line of page 1 with its paragraph on page 2.
        let src = format!(
            "{BODY}<p>a</p><p>b</p><p>c</p><h4 style='margin: 0; line-height: 12pt'>H</h4><p>{}</p>",
            para(3)
        );
        let l = paged(&src, 100.0, 50.0);
        assert_eq!(
            pages(&l, 50.0),
            [vec!["a", "b", "c"], vec!["H", "l1", "l2", "l3"]]
        );
        let src = src.replace("margin: 0;", "margin: 0; break-after: auto;");
        let l = paged(&src, 100.0, 50.0);
        assert_eq!(
            pages(&l, 50.0),
            [vec!["a", "b", "c", "H"], vec!["l1", "l2", "l3"]]
        );
    }

    #[test]
    fn oversized_content_still_progresses() {
        let l = paged(
            &format!("{BODY}<p style='font-size: 100pt; line-height: 120pt'>a b c</p>"),
            50.0,
            50.0,
        );
        assert_eq!(texts(&l).len(), 3);
        paged(
            &format!("{BODY}<div style='break-inside: avoid; height: 500pt'>x</div>"),
            50.0,
            50.0,
        );
    }

    #[test]
    fn border_styles() {
        let l = lay(
            "<div style='border: 1pt dashed; border-left-style: dotted; border-bottom: double 1pt'>x</div>",
            100.0,
        );
        let kinds: Vec<_> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Dashed { dotted, .. } => Some(Some(*dotted)),
                Item::Rect { .. } => Some(None),
                _ => None,
            })
            .collect();
        // top, right, bottom (double: two lines), left
        assert_eq!(kinds, [Some(false), Some(false), None, None, Some(true)]);
        let shaded = lay(
            "<div style='border: 3pt inset rgb(90, 90, 90)'>x</div><div style='border: 2pt groove rgb(90, 90, 90)'>y</div>",
            100.0,
        );
        let tones: Vec<u8> = shaded
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { color, .. } if color.a > 0 => Some(color.r),
                _ => None,
            })
            .collect();
        // Inset: dark top and left; groove: each side dark outside and light inside, or the reverse.
        assert_eq!(tones, [60, 90, 90, 60, 60, 90, 90, 60, 90, 60, 60, 90]);
    }

    #[test]
    fn fallback_font_per_character() {
        // The subset has no cmap, so it maps no character: everything visible
        // falls back to the full font, and spaces stay in the current run.
        let subset = crate::subset::subset(NOTO, [0, 1]).unwrap();
        let fonts = [Font::new(&subset).unwrap(), Font::new(NOTO).unwrap()];
        let dom = html::parse("<p>ab cd</p>");
        let styled = style::cascade(&dom, &|_| None);
        let l = layout(&dom, &styled.styles, &fonts, 300.0, f32::INFINITY, &|_| {
            None
        });
        let runs: Vec<_> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { font, text, .. } => Some((*font, text.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(runs, [(1, "ab cd")]);
        // A character no font has stays in the primary font.
        let fonts = [Font::new(NOTO).unwrap()];
        let dom = html::parse("<p>a\u{1F600}</p>");
        let styled = style::cascade(&dom, &|_| None);
        let l = layout(&dom, &styled.styles, &fonts, 300.0, f32::INFINITY, &|_| {
            None
        });
        assert_eq!(texts(&l).len(), 1);
    }

    #[test]
    fn floats_paint_over_block_backgrounds() {
        let l = lay(
            r#"<div style="float: right; width: 50pt; height: 30pt; background: red"></div>
            <p style="background: blue; margin: 0">text</p>"#,
            200.0,
        );
        let colors: Vec<(u8, f32, f32)> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { x, w, color, .. } => Some((color.r, *x, *w)),
                _ => None,
            })
            .collect();
        // The paragraph spans the body (8px margins) under the float, which comes last.
        assert_eq!(colors, [(0, 6.0, 188.0), (255, 144.0, 50.0)]);
        // Its text is beside the float, not under it.
        assert!(texts(&l).iter().all(|&(x, _, _)| x < 144.0));
    }

    #[test]
    fn hyphenation() {
        let text = "Программирование проектирование информационных систем";
        let runs = |css: &str, body: &str| -> Vec<String> {
            let l = lay(&format!("<p style='margin: 0; {css}'>{body}</p>"), 120.0);
            texts(&l).iter().map(|t| t.2.to_owned()).collect()
        };
        let auto = runs("hyphens: auto", text);
        assert!(auto.iter().any(|t| t.ends_with('-')), "{auto:?}");
        // Taking the hyphens out at line ends gives back the text.
        let joined: String = auto
            .iter()
            .map(|t| t.strip_suffix('-').map_or(format!("{t} "), str::to_owned))
            .collect();
        assert_eq!(joined.trim_end(), text);
        // Lines stay within the width, hyphen included.
        let font = Font::new(NOTO).unwrap();
        assert!(auto.iter().all(|t| font.measure(t, 12.0) <= 120.0 + EPS));
        assert!(!runs("", text).iter().any(|t| t.ends_with('-')));
        // Soft hyphens break even without `auto`, and draw nothing elsewhere.
        let soft = runs("", "Сверх\u{AD}естественный\u{AD}процессорище");
        assert!(soft.iter().any(|t| t.ends_with('-')), "{soft:?}");
        assert_eq!(
            font.measure("при\u{AD}мер", 10.0),
            font.measure("пример", 10.0)
        );
        assert!(
            !runs("hyphens: none", "Сверх\u{AD}естественный\u{AD}процессорище")
                .iter()
                .any(|t| t.ends_with('-'))
        );
    }

    #[test]
    fn text_transform_and_letter_spacing() {
        let words = |css: &str, body: &str| -> Vec<String> {
            let l = lay(&format!("<p style='{css}'>{body}</p>"), 400.0);
            texts(&l).iter().map(|t| t.2.to_owned()).collect()
        };
        assert_eq!(
            words("text-transform: uppercase", "Привет, world"),
            ["ПРИВЕТ, WORLD"]
        );
        assert_eq!(
            words("text-transform: capitalize", "«слово» и кто-то <b>ещё</b>"),
            ["«Слово» И Кто-то ", "Ещё"]
        );
        // Letter spacing widens every character, and the next run starts after it.
        let l = lay("<p style='letter-spacing: 2pt'>abc<b>d</b></p>", 400.0);
        let t = texts(&l);
        let font = Font::new(NOTO).unwrap();
        let gap = t[1].0 - t[0].0;
        assert!(
            (gap - (font.measure("abc", 12.0) + 6.0)).abs() < 0.01,
            "{gap}"
        );
        let Item::Text { letter_spacing, .. } = &l.items[0] else {
            panic!()
        };
        assert_eq!(*letter_spacing, 2.0);
    }

    #[test]
    fn rounded_corners() {
        // Overlapping radii shrink together; percentages are of each side.
        assert_eq!(
            corner_radii([[Size::Pt(30.0); 2]; 4], 40.0, 100.0),
            [[20.0; 2]; 4]
        );
        assert_eq!(
            corner_radii([[Size::Percent(50.0); 2]; 4], 40.0, 100.0),
            [[20.0, 50.0]; 4]
        );
        // A zero radius on either axis squares the corner.
        let r = [
            [Size::Pt(4.0), Size::Pt(0.0)],
            [Size::Pt(4.0); 2],
            [Size::Pt(0.0); 2],
            [Size::Pt(0.0); 2],
        ];
        assert_eq!(corner_radii(r, 40.0, 40.0)[0], [0.0; 2]);
        // Borders shrink the inner radii per axis.
        assert_eq!(
            inner_radii([[10.0, 4.0]; 4], [2.0, 3.0, 5.0, 1.0]),
            [[9.0, 2.0], [7.0, 2.0], [0.0, 0.0], [0.0, 0.0]]
        );
        let l = lay(
            "<div style='border-radius: 10pt 4pt / 5pt; height: 20pt; background: red'></div>",
            200.0,
        );
        let radii = l.items.iter().find_map(|i| match i {
            Item::Round { radii, .. } => Some(*radii),
            _ => None,
        });
        assert_eq!(
            radii,
            Some([[10.0, 5.0], [4.0, 5.0], [10.0, 5.0], [4.0, 5.0]])
        );
        let l = lay(
            "<div style='border: 2pt solid red; border-radius: 6pt; background: blue; height: 20pt'></div>\
             <div style='border: 2pt solid red; border-left-color: green; border-radius: 6pt'></div>",
            200.0,
        );
        let rounds: Vec<(Option<[f32; 4]>, Radii)> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Round { ring, radii, .. } => Some((*ring, *radii)),
                _ => None,
            })
            .collect();
        // Background and one ring for the one-color border.
        assert_eq!(
            rounds,
            [(None, [[6.0; 2]; 4]), (Some([2.0; 4]), [[6.0; 2]; 4])]
        );
        // Two border colors: square sides.
        let rects = l
            .items
            .iter()
            .filter(|i| matches!(i, Item::Rect { .. }))
            .count();
        assert_eq!(rects, 4);
    }

    #[test]
    fn before_and_after() {
        let l = lay(
            r#"<style>
              .sum::after { content: "\00a0₽"; color: red }
              q::before { content: "«" } q::after { content: '»' }
              a[href]::after { content: " (" attr(href) ")" }
              .row::after { content: ""; display: block; clear: both }
              .gone::before { content: none }
              p::first-line { color: red }
            </style>
            <p><span class="sum">1 250</span> <q>Цитата</q> <a href="x.html">ссылка</a></p>
            <div class="row"><div style="float: left; height: 40pt; width: 10pt"></div></div>
            <p class="gone">После</p>"#,
            400.0,
        );
        let t: Vec<&str> = texts(&l).iter().map(|t| t.2).collect();
        assert_eq!(
            t,
            [
                "1 250",
                "\u{a0}₽",
                " ",
                "«",
                "Цитата",
                "»",
                " ",
                "ссылка",
                " (x.html)",
                "После"
            ]
        );
        // The clearing ::after box puts the next paragraph below the float.
        let after = texts(&l)
            .iter()
            .find(|t| t.2 == "После")
            .map(|t| t.1)
            .unwrap();
        assert!(after > 40.0, "{after}");
    }

    #[test]
    fn inline_boxes() {
        let l = lay(
            "<p style='margin: 0'>a<span style='margin: 0 2pt; padding: 0 5pt; border: 1pt solid red; \
             background: blue; border-radius: 3pt'>b</span>c</p>\
             <p style='margin: 0; width: 60pt'><span style='background: blue; padding: 0 4pt'>one two three</span></p>",
            200.0,
        );
        let t = texts(&l);
        let x = |s: &str| t.iter().find(|t| t.2 == s).map(|t| t.0).unwrap();
        let w = |s: &str| {
            let f = Font::new(NOTO).unwrap();
            f.measure(s, 12.0)
        };
        // Margin, border and padding push the text apart on both sides
        // (the body has a 6pt margin).
        assert!((x("b") - (6.0 + w("a") + 8.0)).abs() < 0.01, "{t:?}");
        assert!((x("c") - (x("b") + w("b") + 8.0)).abs() < 0.01, "{t:?}");
        // The background sits under the text, from border edge to border edge.
        let rounds: Vec<(usize, f32, f32)> = l
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| match it {
                Item::Round {
                    x, w, ring: None, ..
                } => Some((i, *x, *w)),
                _ => None,
            })
            .collect();
        let b_index = l
            .items
            .iter()
            .position(|i| matches!(i, Item::Text { text, .. } if text == "b"));
        let &(at, bx, bw) = rounds.first().unwrap();
        assert!(Some(at) < b_index);
        assert!((bx - (6.0 + w("a") + 2.0)).abs() < 0.01 && (bw - (w("b") + 12.0)).abs() < 0.01);
        // A box broken across lines gets one background per line.
        let lines = l
            .items
            .iter()
            .filter(|i| matches!(i, Item::Rect { w, color, .. } if *w > 0.0 && color.a > 0))
            .count();
        assert_eq!(lines, 2, "{t:?}");
    }

    #[test]
    fn subscripts_and_superscripts() {
        let l = lay(
            "<p style='font-size: 15pt'>H<sub>2</sub>O m<sup>3</sup> x<span style='vertical-align: 2pt'>y</span></p>",
            400.0,
        );
        let t = texts(&l);
        let y = |s: &str| t.iter().find(|t| t.2 == s).map(|t| t.1).unwrap();
        let base = y("H");
        // A fifth and a third of the parent's 15pt, at 1/1.2 the size.
        assert!((y("2") - (base + 3.0)).abs() < 0.01, "{t:?}");
        assert!((y("3") - (base - 5.0)).abs() < 0.01, "{t:?}");
        assert!((y("y") - (base - 2.0)).abs() < 0.01, "{t:?}");
        let size = l.items.iter().find_map(|i| match i {
            Item::Text { text, size, .. } if text == "2" => Some(*size),
            _ => None,
        });
        assert_eq!(size, Some(12.5));
    }

    #[test]
    fn contexts_contain_floats() {
        let float = "<div style='float: left; width: 10pt; height: 40pt'></div>";
        for wrap in [
            "<div style='overflow: hidden'>{f}</div>",
            "<div style='display: flow-root'>{f}</div>",
            "<table><tr><td>{f}</td></tr></table>",
            "<div style='display: flex'><div>{f}</div></div>",
        ] {
            let l = lay(
                &format!(
                    "{}<p style='margin: 0'>after</p>",
                    wrap.replace("{f}", float)
                ),
                200.0,
            );
            let y = texts(&l)
                .iter()
                .find(|t| t.2 == "after")
                .map(|t| t.1)
                .unwrap();
            assert!(y > 46.0, "{wrap}: {y}");
        }
        // A plain block lets the float hang out: the text flows beside it.
        let l = lay(
            &format!("<div>{float}</div><p style='margin: 0'>after</p>"),
            200.0,
        );
        let t = texts(&l);
        assert!(
            t.iter().any(|t| t.2 == "after" && t.0 > 15.9 && t.1 < 40.0),
            "{t:?}"
        );
    }

    #[test]
    fn contexts_avoid_floats() {
        let l = lay(
            "<div style='float: left; width: 50pt; height: 30pt'></div>\
             <div style='overflow: hidden; background: red'>beside</div>\
             <table style='width: 180pt'><tr><td>below</td></tr></table>",
            200.0,
        );
        let t = texts(&l);
        let at = |s: &str| t.iter().find(|t| t.2 == s).map(|t| (t.0, t.1)).unwrap();
        // Narrowed beside the float, its background too.
        assert!(at("beside").0 >= 56.0 && at("beside").1 < 30.0, "{t:?}");
        assert!(
            rects(&l)
                .iter()
                .any(|r| (r.0 - 56.0).abs() < 0.01 && (r.2 - 138.0).abs() < 0.01)
        );
        // Too wide to fit beside: below the float.
        assert!(at("below").1 > 36.0, "{t:?}");
    }

    #[test]
    fn box_shadows() {
        let l = lay(
            "<div style='background: white; box-shadow: 2pt 3pt 4pt red; height: 20pt'></div>\
             <div style='box-shadow: 0 0 0 2pt blue'></div>",
            200.0,
        );
        let rounds: Vec<(f32, f32, f32, f32, u8)> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Round {
                    x, y, w, h, color, ..
                } => Some((*x, *y, *w, *h, color.a)),
                _ => None,
            })
            .collect();
        // Eight blurred layers then one hard one; the background comes after.
        assert_eq!(rounds.len(), 9, "{rounds:?}");
        let bg = l.items.iter().position(
            |i| matches!(i, Item::Rect { color, .. } if color.r == 255 && color.g == 255),
        );
        let last_layer = l
            .items
            .iter()
            .rposition(|i| matches!(i, Item::Round { .. }));
        assert!(bg > Some(0) && last_layer > bg);
        // Layers spread from blur / 2 outside the offset box to blur / 2 inside.
        let (x, y, w, _, a) = rounds[0];
        assert!((x - (6.0 + 2.0 - 1.75)).abs() < 0.01 && (y - (6.0 + 3.0 - 1.75)).abs() < 0.01);
        assert!((w - (188.0 + 3.5)).abs() < 0.01 && a < 255);
        // Spread without blur: one solid layer grown by the spread.
        let (x, _, w, h, a) = rounds[8];
        assert!((x - 4.0).abs() < 0.01 && (w - 192.0).abs() < 0.01 && (h - 4.0).abs() < 0.01);
        assert_eq!(a, 255);
    }

    #[test]
    fn opacity_multiplies() {
        let l = lay(
            "<div style='opacity: .5; background: red'>a<div style='opacity: 50%'>b</div></div><p>c</p>",
            200.0,
        );
        let alpha = |s: &str| {
            l.items.iter().find_map(|i| match i {
                Item::Text { text, color, .. } if text == s => Some(color.a),
                _ => None,
            })
        };
        assert_eq!(
            (alpha("a"), alpha("b"), alpha("c")),
            (Some(128), Some(64), Some(255))
        );
        let bg = l.items.iter().find_map(|i| match i {
            Item::Rect { color, .. } if color.r == 255 && color.g == 0 => Some(color.a),
            _ => None,
        });
        assert_eq!(bg, Some(128));
    }

    #[test]
    fn ellipsis() {
        let texts_at = |w: f32| {
            let l = lay(
                &format!(
                    "<div style='overflow: hidden; white-space: nowrap; text-overflow: ellipsis; \
                     width: {w}pt'>Ячейка с очень длинным текстом</div>"
                ),
                300.0,
            );
            texts(&l).iter().map(|t| t.2.to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(texts_at(60.0), ["Ячейка…"]);
        assert_eq!(texts_at(80.0), ["Ячейка с оч…"]);
        assert_eq!(texts_at(300.0), ["Ячейка с очень длинным текстом"]);
    }

    #[test]
    fn link_areas() {
        let l = lay(
            r#"<p>a <a href="u">b <i>c</i></a></p><a href="v"><div>d</div></a><h2 id="h">  T  <span style="display:none">x</span>u </h2>"#,
            300.0,
        );
        let links: Vec<_> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Link { href, w, .. } => Some((href.as_str(), *w > 0.0)),
                _ => None,
            })
            .collect();
        assert_eq!(links, [("u", true), ("u", true), ("v", true)]);
        assert!(
            l.items
                .iter()
                .any(|i| matches!(i, Item::Anchor { id, .. } if id == "h"))
        );
        assert!(
            l.items
                .iter()
                .any(|i| matches!(i, Item::Heading { level: 2, text, .. } if text == "T u"))
        );
    }

    fn texts(l: &Layout) -> Vec<(f32, f32, &str)> {
        l.items
            .iter()
            .filter_map(|i| match i {
                Item::Text { x, y, text, .. } => Some((*x, *y, text.as_str())),
                _ => None,
            })
            .collect()
    }

    fn rects(l: &Layout) -> Vec<(f32, f32, f32, f32)> {
        l.items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .collect()
    }

    const BODY: &str =
        "<style>body { margin: 0; font-size: 10pt; line-height: 12pt } p { margin: 0 }</style>";

    #[test]
    fn whitespace_collapses() {
        let l = lay(&format!("{BODY}<p>  a  \n <b> b </b>  c </p>"), 500.0);
        let t: Vec<_> = texts(&l).into_iter().map(|t| t.2).collect();
        assert_eq!(t.concat(), "a b c");
        let l = lay(&format!("{BODY}<pre>a  b\n c</pre>"), 500.0);
        assert_eq!(
            texts(&l).iter().map(|t| t.2).collect::<Vec<_>>(),
            ["a  b", " c"]
        );
    }

    #[test]
    fn wraps_within_width() {
        let words = "Съешь же ещё этих мягких французских булок да выпей чаю ".repeat(5);
        let l = lay(&format!("{BODY}<p>{words}</p>"), 200.0);
        let t = texts(&l);
        assert!(t.len() > 5);
        let fonts = [Font::new(NOTO).unwrap()];
        for (i, (x, y, text)) in t.iter().enumerate() {
            assert_eq!(*x, 0.0);
            assert!(fonts[0].measure(text, 10.0) <= 200.0, "{text:?}");
            assert!(!text.ends_with(' ') && !text.starts_with(' '));
            if i > 0 {
                assert!((y - t[i - 1].1 - 12.0).abs() < 0.01);
            }
        }
    }

    #[test]
    fn long_word_breaks() {
        let l = lay(&format!("{BODY}<p>{}</p>", "x".repeat(200)), 100.0);
        let t = texts(&l);
        assert!(t.len() > 1);
        assert_eq!(t.iter().map(|t| t.2).collect::<String>(), "x".repeat(200));
        // break-all fills the first line instead of moving the word down.
        let l = lay(
            &format!(
                "{BODY}<p style='word-break: break-all'>a {}</p>",
                "x".repeat(40)
            ),
            100.0,
        );
        let t = texts(&l);
        assert!(t[0].2.starts_with("a x"), "{t:?}");
        assert_eq!(
            t.iter().map(|t| t.2).collect::<String>(),
            format!("a {}", "x".repeat(40))
        );
        // A long URL in a table cell no longer widens the table past the page.
        let url = "https://example.com/".repeat(10);
        let l = lay(
            &format!("{BODY}<table><tr><td>Link</td><td>{url}</td></tr></table>"),
            150.0,
        );
        assert!(texts(&l).iter().all(|t| t.0 < 150.0), "{:?}", texts(&l));
        assert!(texts(&l).iter().any(|t| t.2 == "Link"));
        // word-spacing widens spaces in measuring and drawing alike.
        let spaced = lay(
            &format!("{BODY}<p style='word-spacing: 10pt; text-align: right'>a b c</p>"),
            200.0,
        );
        let Some(Item::Text {
            word_spacing, x, ..
        }) = spaced.items.iter().find(|i| matches!(i, Item::Text { .. }))
        else {
            panic!()
        };
        assert_eq!(*word_spacing, 10.0);
        let fonts = [Font::new(NOTO).unwrap()];
        assert!((x + fonts[0].measure("a b c", 10.0) + 20.0 - 200.0).abs() < 0.01);
    }

    #[test]
    fn alignment() {
        let fonts = [Font::new(NOTO).unwrap()];
        let w = fonts[0].measure("ab", 10.0);
        let l = lay(&format!("{BODY}<p style='text-align: right'>ab</p>"), 100.0);
        assert!((texts(&l)[0].0 - (100.0 - w)).abs() < 0.01);
        let l = lay(
            &format!("{BODY}<p style='text-align: center'>ab</p>"),
            100.0,
        );
        assert!((texts(&l)[0].0 - (100.0 - w) / 2.0).abs() < 0.01);
        let l = lay(
            &format!(
                "{BODY}<p style='text-align: justify'>{}</p>",
                "aa bb cc ".repeat(20)
            ),
            100.0,
        );
        let spacing: Vec<f32> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { word_spacing, .. } => Some(*word_spacing),
                _ => None,
            })
            .collect();
        assert!(spacing[0] > 0.0);
        assert_eq!(*spacing.last().unwrap(), 0.0);
    }

    #[test]
    fn breaks_and_indent() {
        let l = lay(
            &format!("{BODY}<p style='text-indent: 5pt'>a<br>b<br><br>c</p>"),
            100.0,
        );
        let t = texts(&l);
        assert_eq!(t.iter().map(|t| t.2).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(t[0].0, 5.0);
        assert_eq!(t[1].0, 0.0);
        assert!((t[2].1 - t[1].1 - 24.0).abs() < 0.01);
    }

    #[test]
    fn margins_collapse() {
        let l = lay(
            &format!(
                "{BODY}<div style='margin-bottom: 20pt; height: 10pt; background: red'></div>\
                 <div style='margin-top: 30pt; background: red'><p style='margin-top: 15pt'>x</p></div>"
            ),
            100.0,
        );
        let r = rects(&l);
        assert_eq!(r[0], (0.0, 0.0, 100.0, 10.0));
        // Sibling margins take the max; the child's margin collapses into the parent's.
        assert_eq!(r[1].1, 40.0);
        assert!((r[1].3 - 12.0).abs() < 0.01);
    }

    #[test]
    fn box_model() {
        let l = lay(
            &format!(
                "{BODY}<div style='width: 50pt; margin: 0 auto; padding: 5pt; border: 1pt solid; background: red'>x</div>\
                 <div style='width: 50pt; padding: 5pt; box-sizing: border-box; background: red'>x</div>"
            ),
            100.0,
        );
        let r = rects(&l);
        // Centered: 50 content + 2 * (5 padding + 1 border) = 62 wide.
        assert_eq!((r[0].0, r[0].2), (19.0, 62.0));
        assert!((r[0].3 - (12.0 + 12.0)).abs() < 0.01);
        assert_eq!(texts(&l)[0].0, 25.0);
        let second = r.iter().rev().find(|r| r.2 == 50.0).unwrap();
        assert_eq!(second.0, 0.0);
        assert_eq!(texts(&l)[1].0, 5.0);
    }

    #[test]
    fn outlines() {
        let l = lay(
            &format!(
                "{BODY}<div style='margin: 10pt; width: 50pt; height: 20pt; outline: 2pt solid red; outline-offset: 1pt'></div>\
                 <div style='outline: 2pt dashed red'></div><p><span style='outline: 1pt solid red'>a</span></p>"
            ),
            100.0,
        );
        let red: Vec<_> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { x, y, w, h, color } if color.r == 255 && color.a == 255 => {
                    Some((*x, *y, *w, *h))
                }
                _ => None,
            })
            .collect();
        // Outside the box by offset + width, without moving it.
        assert!(red.contains(&(7.0, 7.0, 56.0, 2.0)), "{red:?}");
        assert!(red.contains(&(7.0, 7.0, 2.0, 26.0)), "{red:?}");
        assert!(red.contains(&(61.0, 7.0, 2.0, 26.0)), "{red:?}");
        assert_eq!(red.len(), 8, "the dashed outline is Dashed items");
        assert_eq!(
            l.items
                .iter()
                .filter(|i| matches!(i, Item::Dashed { .. }))
                .count(),
            4
        );
    }

    #[test]
    fn decorations() {
        let l = lay(
            &format!("{BODY}<p>a <u>b</u> <span style='background: yellow'>c</span></p>"),
            100.0,
        );
        let r = rects(&l);
        assert_eq!(r.len(), 2);
        assert!(r[0].1 > texts(&l)[1].1, "underline below baseline");
        assert!(r[1].1 < texts(&l)[2].1, "background above baseline");
        let styled = lay(
            &format!(
                "{BODY}<p><span style='text-decoration: underline double red'>a</span>\
                 <span style='text-decoration: overline dotted'>b</span>\
                 <span style='text-shadow: 1pt 2pt blue, 3pt 3pt 1pt lime'>c</span></p>"
            ),
            100.0,
        );
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let doubles: Vec<f32> = styled
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { y, color, .. } if *color == red => Some(*y),
                _ => None,
            })
            .collect();
        assert_eq!(doubles.len(), 2);
        assert!(doubles[1] > doubles[0]);
        let t = texts(&styled);
        assert!(
            styled
                .items
                .iter()
                .any(|i| matches!(i, Item::Dashed { dotted: true, y, .. } if *y < t[1].1 - 5.0))
        );
        // Shadows first, the last listed lowest, then the text itself.
        let c: Vec<(f32, f32, u8, u8)> = styled
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text {
                    x, y, text, color, ..
                } if text == "c" => Some((*x, *y, color.g, color.b)),
                _ => None,
            })
            .collect();
        assert_eq!(c.len(), 3);
        assert_eq!((c[0].0 - c[2].0, c[0].1 - c[2].1, c[0].2), (3.0, 3.0, 255));
        assert_eq!((c[1].0 - c[2].0, c[1].1 - c[2].1, c[1].3), (1.0, 2.0, 255));
    }

    fn with_images(src: &str, width: f32, page_h: f32) -> Layout {
        // Header-only JPEG, 400x200 px: the decoder reads nothing past the frame header.
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0, 200, 1, 144, 3, 1, 0x11, 0,
        ];
        let fonts = [Font::new(NOTO).unwrap()];
        let dom = html::parse(src);
        let styled = style::cascade(&dom, &|_| None);
        let resolve = |s: &str| (s == "a.jpg").then(|| jpeg.to_vec());
        layout(&dom, &styled.styles, &fonts, width, page_h, &resolve)
    }

    #[test]
    fn right_to_left() {
        let words = |html: &str| {
            let l = lay(&format!("{BODY}{html}"), 400.0);
            let mut t: Vec<(f32, String)> = texts(&l)
                .into_iter()
                .flat_map(|(x, _, s)| {
                    s.split(' ')
                        .filter(|w| !w.is_empty())
                        .map(move |w| (x, w.to_owned()))
                        .take(1)
                })
                .collect();
            t.sort_by(|a, b| a.0.total_cmp(&b.0));
            t.into_iter().map(|(_, w)| w).collect::<Vec<_>>()
        };
        // Hebrew words in a left-to-right line swap places, letters reversed.
        assert_eq!(words("<p>ab אב גד cd</p>"), ["ab", "דג", "בא", "cd"]);
        // A right-to-left paragraph is right-aligned and reads from the right.
        let l = lay(&format!("{BODY}<p dir=rtl>אב x</p>"), 400.0);
        let t = texts(&l);
        assert!(t.iter().all(|t| t.0 > 300.0), "{t:?}");
        assert_eq!(words("<p dir=rtl>אב gh ij</p>"), ["gh", "ij", "בא"]);
        // bdo reverses even Latin text.
        assert_eq!(words("<p><bdo dir=rtl>abc def</bdo></p>"), ["fed", "cba"]);
    }

    #[test]
    fn ruby_annotations() {
        let l = lay(
            &format!("{BODY}a <ruby>base<rp>(</rp><rt>note</rt><rp>)</rp>x<rt>y</rt></ruby> b"),
            300.0,
        );
        let t = texts(&l);
        let at = |s: &str| t.iter().find(|t| t.2 == s).copied().unwrap();
        let (a, base, note, b) = (at("a "), at("base"), at("note"), at(" b"));
        // The base on the line, the note above it, both centered; no parentheses.
        assert!(
            (a.1 - base.1).abs() < 0.01 && (base.1 - b.1).abs() < 0.01,
            "{t:?}"
        );
        assert!(note.1 < base.1 - 5.0, "{t:?}");
        assert!(note.0 > base.0, "{t:?}");
        assert!(!t.iter().any(|t| t.2.contains('(')), "{t:?}");
        assert!(at("y").0 > base.0 && at("x").1 == base.1, "{t:?}");
    }

    #[test]
    fn form_controls() {
        let l = lay(
            &format!(
                "{BODY}<input value=name><input placeholder=hint><input type=password value=abc>\
                 <input type=checkbox checked><input type=radio><input type=submit><input type=hidden value=no>\
                 <select><option>one<option selected>two</select><textarea>t</textarea><input>"
            ),
            1000.0,
        );
        let t: Vec<(&str, u8)> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, color, .. } => Some((text.as_str(), color.r)),
                _ => None,
            })
            .collect();
        assert_eq!(
            t,
            [
                ("name", 0),
                ("hint", 0x75),
                ("•••", 0),
                ("Submit", 0),
                ("two ▾", 0),
                ("t", 0)
            ]
        );
        // The checked box is filled, the radio left empty.
        let filled = l
            .items
            .iter()
            .filter(|i| matches!(i, Item::Rect { color, w, h, .. } if color.r == 0x33 && *w > 1.0 && *h > 1.0))
            .count();
        assert_eq!(filled, 1);
    }

    #[test]
    fn grid_areas_and_rows() {
        let l = lay(
            &format!(
                "{BODY}<div style='display: grid; grid-template-columns: 50pt 1fr; grid-template-rows: 30pt auto 40pt;\
                   grid-template-areas: \"h h\" \"s m\" \"f f\"'>\
                 <div style='grid-area: f'>foot</div><div style='grid-area: m'>main</div>\
                 <div style='grid-area: h'>head</div><div style='grid-area: s'>side</div></div>\
                 <div style='display: grid; grid-template-columns: repeat(3, 1fr)'>\
                 <div style='grid-row: 2; grid-column: 3'>x</div><div>a</div><div style='grid-column: 2 / 4'>b</div><div>c</div></div>\
                 <div style='display: grid; grid-template-areas: \"a b\" \"a c\"; grid-template-rows: 10pt'><div style='grid-area: x'>bad</div></div>"
            ),
            300.0,
        );
        let t = texts(&l);
        let at = |s: &str| t.iter().find(|t| t.2 == s).map(|t| (t.0, t.1)).unwrap();
        let (head, side, main, foot) = (at("head"), at("side"), at("main"), at("foot"));
        assert_eq!(
            (head.0, side.0, main.0, foot.0),
            (0.0, 0.0, 50.0, 0.0),
            "{t:?}"
        );
        // The 30pt first row, then the content row, then the footer.
        assert!(
            (side.1 - head.1 - 30.0).abs() < 0.01 && side.1 == main.1 && foot.1 > side.1,
            "{t:?}"
        );
        // x sits in row 2, column 3; c fills row 2 from the start.
        let (a, b, c, x) = (at("a"), at("b"), at("c"), at("x"));
        assert_eq!((a.0, b.0, c.0, x.0), (0.0, 100.0, 0.0, 200.0), "{t:?}");
        assert!(a.1 == b.1 && c.1 == x.1 && c.1 > a.1, "{t:?}");
        assert!(t.iter().any(|t| t.2 == "bad"));
    }

    #[test]
    fn picture_sources() {
        let size = |html: &str| {
            with_images(&format!("{BODY}{html}"), 1000.0, f32::INFINITY)
                .items
                .iter()
                .find_map(|i| match i {
                    Item::Image { w, h, .. } => Some((*w, *h)),
                    _ => None,
                })
        };
        // 400x200 px at 0.75 pt each.
        assert_eq!(
            size("<img srcset='none.jpg 3x, a.jpg 2x' src=none.jpg>"),
            Some((150.0, 75.0))
        );
        assert_eq!(
            size(
                "<picture><source srcset=none.webp type=image/webp><source media=screen srcset=none.jpg><source srcset='a.jpg 1x'><img src=none.jpg></picture>"
            ),
            Some((300.0, 150.0))
        );
        assert_eq!(
            size("<img srcset='a.jpg 0x, a.jpg bad' src=a.jpg>"),
            Some((300.0, 150.0))
        );
    }

    #[test]
    fn columns() {
        let para = (0..12)
            .map(|i| format!("<p>line {i}</p>"))
            .collect::<String>();
        let l = lay(
            &format!(
                "{BODY}<div style='columns: 3; column-gap: 10pt; column-rule: 1pt solid red'>{para}</div><p>after</p>"
            ),
            320.0,
        );
        let t = texts(&l);
        let xs: Vec<f32> = t.iter().map(|t| t.0).collect();
        // Three columns 100pt wide, four lines each, then the text after them.
        assert_eq!(xs.iter().filter(|x| **x == 0.0).count(), 5, "{t:?}");
        assert_eq!(xs.iter().filter(|x| **x == 110.0).count(), 4, "{t:?}");
        assert_eq!(xs.iter().filter(|x| **x == 220.0).count(), 4, "{t:?}");
        let (first, after) = (t[0], t[t.len() - 1]);
        assert_eq!(after.2, "after");
        assert!((t[4].1 - first.1).abs() < 0.01 && after.1 > t[3].1, "{t:?}");
        let rules = rects(&l).iter().filter(|r| r.2 == 1.0).count();
        assert_eq!(rules, 2);
        // On pages: columns as tall as the room left, then a set on the next page.
        let para = (0..40)
            .map(|i| format!("<p>line {i}</p>"))
            .collect::<String>();
        let l = paged(
            &format!("{BODY}<div style='columns: 2'>{para}</div>"),
            200.0,
            200.0,
        );
        let t = texts(&l);
        assert!(t.iter().all(|t| (t.1 % 200.0) < 200.0 && t.0 < 200.0));
        let second_set = t.iter().filter(|t| t.1 > 200.0).count();
        assert!(
            second_set > 0 && t.iter().any(|t| t.1 < 200.0 && t.0 > 50.0),
            "{t:?}"
        );
        // Every line is drawn once.
        assert_eq!(t.len(), 40);
        // A float above the columns does not narrow their lines.
        let l = lay(
            &format!(
                "{BODY}<div style='float: left; width: 250pt; height: 50pt'></div>\
                 <div style='clear: both; height: 100pt'></div><div style='columns: 2'>one two three</div>"
            ),
            300.0,
        );
        assert_eq!(texts(&l).len(), 1, "{:?}", texts(&l));
    }

    #[test]
    fn z_index() {
        let l = lay(
            &format!(
                "{BODY}<div style='background: rgb(1, 0, 0)'>flow</div>\
                 <div style='position: absolute; top: 0; z-index: 2; background: rgb(2, 0, 0)'>a</div>\
                 <div style='position: absolute; top: 0; background: rgb(3, 0, 0)'>b\
                   <div style='position: absolute; z-index: 5; background: rgb(4, 0, 0)'>c</div></div>\
                 <div style='position: absolute; top: 0; z-index: -1; width: 50%; background: rgb(5, 0, 0)'>d</div>"
            ),
            200.0,
        );
        let order: Vec<u8> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Rect { color, h, .. } if *h > 1.0 => Some(color.r),
                _ => None,
            })
            .collect();
        // Negative under the flow, then auto (0), then 2, then 5.
        assert_eq!(order, [5, 1, 3, 2, 4]);
        // A percentage width of an absolute box is of its containing block.
        let d = l.items.iter().find_map(|i| match i {
            Item::Rect { color, w, .. } if color.r == 5 => Some(*w),
            _ => None,
        });
        assert_eq!(d, Some(100.0));
    }

    #[test]
    fn inline_blocks() {
        let l = lay(
            &format!(
                "{BODY}<p>a <span style='display: inline-block; width: 50pt; height: 20pt; border: 1pt solid'>b</span> c\
                 <span style='display: inline-block; width: 50%'><p>d</p><p>e</p></span></p>\
                 <div style='float: left; width: 50%; border: 1pt solid'>f</div>"
            ),
            200.0,
        );
        let t = texts(&l);
        let (a, b, c) = (t[0], t[1], t[2]);
        // b sits inside its box on the line, c after the box's full width.
        assert!(
            b.0 > a.0 && (c.0 - (b.0 - 1.0) - 52.0).abs() < 0.01,
            "{t:?}"
        );
        assert_eq!(a.1, c.1);
        let r = rects(&l);
        assert!(r.iter().any(|r| (r.2 - 52.0).abs() < 0.01), "{r:?}");
        // The second box is half the line wide, on a line of its own; its
        // baseline is that of its last line, e.
        let (d, e) = (t[3], t[4]);
        assert!(e.1 > d.1 && d.0 == e.0);
        // A float's percentage width is of its containing block.
        assert!(r.iter().any(|r| (r.2 - 102.0).abs() < 0.01), "{r:?}");
    }

    #[test]
    fn background_images() {
        let l = with_images(
            "<body style='margin: 0'><div style='width: 100pt; height: 50pt; border: 2pt solid; \
             background: url(a.jpg) no-repeat right bottom / 50pt'></div>\
             <div style='height: 40pt; background-image: linear-gradient(to right, red, lime 25%, blue)'></div>\
             <div style='height: 10pt; background: url(missing.png), linear-gradient(45deg, red)'></div>",
            200.0,
            f32::INFINITY,
        );
        let bgs: Vec<_> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Background {
                    x, y, w, h, fill, ..
                } => Some(([*x, *y, *w, *h], fill.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(bgs.len(), 2, "{bgs:?}");
        // Painted over the border box, tiled from the padding box's bottom right.
        assert_eq!(bgs[0].0, [0.0, 0.0, 104.0, 54.0]);
        let Fill::Image { tile, repeat, .. } = &bgs[0].1 else {
            panic!("{:?}", bgs[0].1)
        };
        assert_eq!((*tile, *repeat), ([52.0, 27.0, 50.0, 25.0], [false, false]));
        let Fill::Linear { line, stops } = &bgs[1].1 else {
            panic!("{:?}", bgs[1].1)
        };
        let want = [0.0, 74.0, 200.0, 74.0];
        assert!(
            line.iter().zip(want).all(|(a, b)| (a - b).abs() < 0.01),
            "{line:?}"
        );
        let at: Vec<f32> = stops.iter().map(|s| s.0).collect();
        assert_eq!(at, [0.0, 0.25, 1.0]);
    }

    fn images(l: &Layout) -> Vec<(f32, f32, f32, f32)> {
        l.items
            .iter()
            .filter_map(|i| match i {
                Item::Image { x, y, w, h, .. } => Some((*x, *y, *w, *h)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn inline_and_block_images() {
        let l = with_images(
            &format!("{BODY}<p>a <img src=a.jpg> b <img src=missing.png></p>"),
            500.0,
            f32::INFINITY,
        );
        assert_eq!(l.images.len(), 1);
        let img = images(&l);
        assert_eq!(img.len(), 1);
        let (x, y, w, h) = img[0];
        assert_eq!((w, h), (300.0, 150.0));
        // Bottom on the baseline of the line, after "a ".
        let t = texts(&l);
        assert!((y + h - t[0].1).abs() < 0.01 && x > 0.0);
        // Too wide for the line: scaled down; too tall for the page: scaled again.
        let l = with_images(
            &format!(
                "{BODY}<img src=a.jpg width=100>x<img src=a.jpg style='display:block; margin: 0 auto'>"
            ),
            150.0,
            60.0,
        );
        let img = images(&l);
        assert_eq!((img[0].2, img[0].3), (75.0, 37.5));
        assert_eq!((img[1].2, img[1].3), (120.0, 60.0));
        assert_eq!(img[1].0, 15.0);
        assert_eq!(l.images.len(), 1, "loaded once");
    }

    #[test]
    fn footnotes() {
        let para = (0..12)
            .map(|i| format!("<p>line {i}<span style='float: footnote'>note {i}<span style='float: footnote'>inner</span></span></p>"))
            .collect::<String>();
        let l = paged(&format!("{BODY}{para}"), 300.0, 100.0);
        let t = texts(&l);
        for i in 0..12 {
            let at = |s: &str| t.iter().find(|t| t.2 == s).map(|t| t.1);
            let (Some(line), Some(note)) = (at(&format!("line {i}")), at(&format!("note {i}")))
            else {
                panic!("{i}: {t:?}");
            };
            // The note is on the page of its call, below every line of that page.
            assert_eq!((line / 100.0).floor(), (note / 100.0).floor(), "{i}: {t:?}");
            let page = (line / 100.0).floor();
            let last_line = t
                .iter()
                .filter(|t| t.2.starts_with("line") && (t.1 / 100.0).floor() == page)
                .map(|t| t.1)
                .fold(0.0, f32::max);
            assert!(note > last_line + 12.0, "{i}: {t:?}");
        }
        // Calls and markers are numbered in order; a nested note stays in its text.
        assert!(
            t.iter().any(|t| t.2 == "12") && t.iter().any(|t| t.2 == "12. "),
            "{t:?}"
        );
        assert!(!t.iter().any(|t| t.2 == "13"));
        assert_eq!(
            t.iter().filter(|t| t.2.contains("inner")).count(),
            12,
            "{t:?}"
        );
    }

    #[test]
    fn first_letter() {
        let l = lay(
            &format!(
                "{BODY}<style>p::first-letter {{ color: red }} .d::first-letter {{ float: left; font-size: 30pt }}</style>\
                 <p> «Ab» cd</p><p><img src=x>no</p><p class=d><span>Drop</span> cap</p><p></p><p>"
            ),
            200.0,
        );
        let red: Vec<&str> = l
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { text, color, .. } if color.r == 255 => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(red, ["«A", "D"]);
        let t = texts(&l);
        assert!(t.iter().any(|t| t.2 == "b» cd"), "{t:?}");
        // The floated capital sits left of the rest of its line.
        let d = t.iter().find(|t| t.2 == "D").map(|t| t.0);
        let rest = t.iter().find(|t| t.2 == "rop").map(|t| t.0);
        assert!(d == Some(0.0) && rest > Some(15.0), "{t:?}");
    }

    #[test]
    fn list_markers() {
        let l = lay(
            &format!(
                "{BODY}<ol start=3><li>a<li value=10>b<li>c</ol><ul><li>d</ul><ol style='list-style: upper-roman'><li>e<li>f</ol>"
            ),
            200.0,
        );
        let markers: Vec<_> = texts(&l)
            .into_iter()
            .map(|t| t.2)
            .filter(|t| t.ends_with(' '))
            .collect();
        assert_eq!(markers, ["3. ", "10. ", "11. ", "• ", "I. ", "II. "]);
        let typed = lay(
            &format!(
                "{BODY}<ol type=A><li>a<li type=i>b</ol><ol reversed><li>c<li>d<li>e</ol><ol reversed start=2><li>f<li value=7>g<li>h</ol>"
            ),
            200.0,
        );
        let markers: Vec<_> = texts(&typed)
            .into_iter()
            .map(|t| t.2)
            .filter(|t| t.ends_with(' '))
            .collect();
        assert_eq!(
            markers,
            ["A. ", "ii. ", "3. ", "2. ", "1. ", "2. ", "7. ", "6. "]
        );
        // ::marker colors and replaces the marker; inside puts it on the first line.
        let styled = lay(
            &format!(
                "{BODY}<style>li::marker {{ color: red }} .c li::marker {{ content: '#' attr(id) }}</style>\
                 <ol><li>a</ol><ul class=c><li id=x>b</ul><ul style='list-style: square inside'><li>c</ul>"
            ),
            200.0,
        );
        let runs: Vec<(f32, String, u8)> = styled
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { x, text, color, .. } => Some((*x, text.clone(), color.r)),
                _ => None,
            })
            .collect();
        assert_eq!(runs[1].1, "1. ");
        assert_eq!(runs[1].2, 255);
        assert_eq!(runs[0].2, 0);
        assert_eq!(runs[3].1, "#x");
        // Inside: the marker is the line's first run, at the content's left edge; the text follows it.
        let (marker, text) = (&runs[4], &runs[5]);
        assert!(marker.1.starts_with('•') && marker.2 == 255, "{runs:?}");
        assert!(marker.0 < text.0 && text.1 == "c", "{runs:?}");
        let nested = lay(
            &format!("{BODY}<ol><li>a<ul><li>b<ul><li>c</ul></ul></ol>"),
            200.0,
        );
        let mut markers: Vec<_> = texts(&nested)
            .into_iter()
            .filter(|t| t.2.ends_with(' '))
            .collect();
        markers.sort_by(|a, b| a.1.total_cmp(&b.1));
        // Nested lists under an <ol> get bullets, not numbers; Noto Sans has no
        // ◦ or ▪, so both fall back to •.
        assert_eq!(
            markers.iter().map(|t| t.2).collect::<Vec<_>>(),
            ["1. ", "• ", "• "]
        );
        let items = texts(&l);
        // Marker ends where the content starts, on the same baseline.
        let fonts = [Font::new(NOTO).unwrap()];
        assert_eq!(items[1].1, items[0].1);
        assert!((items[1].0 + fonts[0].measure("3. ", 10.0) - items[0].0).abs() < 0.01);
    }

    #[test]
    fn table_columns() {
        let fonts = [Font::new(NOTO).unwrap()];
        let l = lay(
            &format!(
                "{BODY}<table style='border-spacing: 0'><tr><td>aaaa</td><td>b</td></tr><tr><td colspan=2>c</td></tr></table>"
            ),
            300.0,
        );
        let t = texts(&l);
        let (a, b, c) = (t[0], t[1], t[2]);
        // Shrink-to-fit: column 2 starts right after column 1's content plus padding.
        let pad = 0.75;
        assert!((b.0 - (a.0 + fonts[0].measure("aaaa", 10.0) + 2.0 * pad)).abs() < 0.01);
        assert_eq!(a.0, c.0);
        assert!(c.1 > a.1);
    }

    #[test]
    fn content_exactly_as_wide_as_the_cell_fits() {
        let l = lay(
            &format!(
                "{BODY}<table style='width: 100%; border-collapse: collapse'><tr>\
                <td style='padding: 3pt 6pt; border: 1px solid'>10</td><td>{}</td></tr></table>",
                "long words ".repeat(30)
            ),
            300.0,
        );
        assert_eq!(texts(&l)[0].2, "10");
    }

    #[test]
    fn table_width_and_alignment() {
        let l = lay(
            &format!(
                "{BODY}<table style='width: 200pt; border-collapse: collapse'>\
                <tr><td style='background: red'>x</td><td>y<br>y<br>y</td></tr></table>"
            ),
            300.0,
        );
        let r = rects(&l);
        // Equal content: the 200pt split about evenly (extra goes by max width).
        assert!((r[0].2 - 100.0).abs() < 2.0, "{r:?}");
        assert!(r[0].3 > 36.0, "background spans the row: {r:?}");
        let t = texts(&l);
        // Middle alignment: x sits on the second y line.
        assert!((t[0].1 - t[2].1).abs() < 0.01, "{t:?}");
    }

    #[test]
    fn table_rows_and_header_repeat() {
        let rows: String = (1..=8).map(|i| format!("<tr><td>r{i}</td></tr>")).collect();
        let src = format!(
            "{BODY}<table style='border-spacing: 0'><thead><tr><th>H</th></tr></thead><tbody>{rows}</tbody></table>"
        );
        let l = paged(&src, 100.0, 50.0);
        let p = pages(&l, 50.0);
        assert!(p.len() > 1);
        for page in &p {
            assert_eq!(page[0], "H", "{p:?}");
        }
        let all: Vec<_> = p.concat().into_iter().filter(|t| t != "H").collect();
        assert_eq!(all, (1..=8).map(|i| format!("r{i}")).collect::<Vec<_>>());
    }

    #[test]
    fn rowspan_grid() {
        let l = lay(
            &format!(
                "{BODY}<table><tr><td rowspan=2>a</td><td>b</td></tr><tr><td>c</td></tr></table>"
            ),
            300.0,
        );
        let t = texts(&l);
        let (b, c) = (t[1], t[2]);
        assert_eq!(b.0, c.0, "c goes in the second column");
    }

    #[test]
    fn font_matching() {
        let faces = [
            ("sans", 400, false),
            ("sans", 700, false),
            ("serif", 400, false),
            ("serif", 400, true),
        ];
        let fam = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(pick(&faces, &fam(&["serif"]), 400, false), 2);
        assert_eq!(pick(&faces, &fam(&["x", "serif"]), 700, true), 3);
        assert_eq!(pick(&faces, &fam(&["unknown"]), 600, false), 1);
        assert_eq!(pick(&[], &fam(&["a"]), 400, false), 0);
    }

    #[test]
    fn empty_and_hidden() {
        assert!(lay("", 100.0).items.is_empty());
        let l = lay(
            &format!("{BODY}<p>   </p><div style='display:none'>x</div><p><span></span></p>"),
            100.0,
        );
        assert!(l.items.is_empty());
        lay("<p>x</p>", 0.0);
        lay("<p>x</p>", -10.0);
    }
}

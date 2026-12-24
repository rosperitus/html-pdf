//! Cascade and computed style (CSS 2.1 §6).

use std::collections::HashMap;
use std::rc::Rc;

use crate::css::{
    self, Align, AttrOp, AttrSel, BorderStyle, Break, Color, Combinator, Compound, Content, Decl,
    Decoration, Display, FlexDirection, FontWeight, GridPlacement, GridTemplate, Hyphens, Justify,
    Length, LineHeight, ListStyle, OutlinePart, PageRule, Position, Pseudo, PseudoElement,
    Selector, Sheet, Side, TextAlign, TextTransform, Track, TrackSize, VerticalAlign, WhiteSpace,
};
use crate::html::{self, Dom, Element, Node, NodeData};
use crate::layout::Resolve;

/// A computed length: absolute, or a percentage the layout resolves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Size {
    Auto,
    Pt(f32),
    Percent(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Style {
    pub display: Display,
    pub margin: [Size; 4],
    pub padding: [Size; 4],
    /// Zero where the border style is none.
    pub border_width: [f32; 4],
    /// `None` is `currentColor`.
    pub border_color: [Option<Color>; 4],
    pub border_style: [BorderStyle; 4],
    /// Top-left, top-right, bottom-right, bottom-left.
    /// Horizontal and vertical radius of each corner, from the top left.
    pub border_radius: [[Size; 2]; 4],
    /// Offset x and y, blur and spread in points, and color.
    pub box_shadow: Option<([f32; 4], Color)>,
    /// Outline width, style, color (`None` is currentcolor) and offset.
    pub outline: (f32, BorderStyle, Option<Color>, f32),
    /// `opacity` of the element itself; descendants multiply it in.
    pub opacity: f32,
    /// `text-overflow: ellipsis`: overflowing lines of a clipping block end in "…".
    pub text_overflow_ellipsis: bool,
    pub width: Size,
    pub height: Size,
    pub float: Side,
    /// `display: flow-root` and a non-visible `overflow`, which start a
    /// block formatting context that contains its floats.
    pub new_context: [bool; 2],
    pub clear: Side,
    pub position: Position,
    /// `top`, `right`, `bottom`, `left`.
    pub inset: [Size; 4],
    /// `Auto` for min sizes is `auto` (zero in block flow, the content
    /// minimum for flex items); for max sizes it is `none`.
    pub min_width: Size,
    pub max_width: Size,
    pub min_height: Size,
    pub max_height: Size,
    /// `box-sizing: border-box`: width and height include padding and border.
    pub border_box: bool,
    pub color: Color,
    pub background: Option<Color>,
    pub background_image: Option<Rc<css::BgImage>>,
    /// Lengths in points or percentages.
    pub background_size: css::BgSize,
    pub background_position: [Size; 2],
    /// Across, down.
    pub background_repeat: [bool; 2],
    pub font_family: Rc<[String]>,
    /// Points.
    pub font_size: f32,
    pub font_weight: u16,
    pub italic: bool,
    /// `Len` is always `Length::Pt` after the cascade.
    pub line_height: LineHeight,
    pub text_align: TextAlign,
    /// `direction: rtl`.
    pub rtl: bool,
    /// Characters take the element's direction whatever their own.
    pub bidi_override: bool,
    pub text_indent: Size,
    pub text_transform: TextTransform,
    /// Points added after each character.
    pub letter_spacing: f32,
    pub word_spacing: f32,
    pub z_index: Option<i32>,
    /// `float: footnote`: moved to the bottom of the page its call is on.
    pub footnote: bool,
    /// `column-count` and `column-width` in points.
    pub columns: (Option<u32>, Option<f32>),
    /// `column-rule` width, style and color.
    pub column_rule: (f32, BorderStyle, Option<Color>),
    /// From `overflow-wrap` and `word-break`: `Some(true)` for `break-all`.
    pub word_break: Option<bool>,
    pub decoration: Decoration,
    /// Offsets and colors of `text-shadow` copies, first on top.
    pub text_shadow: Option<Rc<[(f32, f32, Color)]>>,
    pub white_space: WhiteSpace,
    pub hyphens: Hyphens,
    /// `content` of a `::before`/`::after` box; `None` generates none.
    pub content: Option<Rc<[Content]>>,
    /// Named page from `page`, inherited as `auto` resolves it.
    pub page: Option<Rc<str>>,
    /// `string-set`, for `string()` in margin boxes.
    pub string_set: Option<crate::css::StringSets>,
    /// `counter-reset`, `counter-set` and `counter-increment`, in that order.
    pub counters: Option<Rc<[CounterList; 3]>>,
    /// Custom properties, inherited, with their own `var()`s resolved.
    pub vars: Option<Rc<Vars>>,
    pub break_before: Break,
    pub break_after: Break,
    pub break_inside: Break,
    pub orphans: u32,
    pub widows: u32,
    pub list_style: ListStyle,
    /// `list-style-position: inside`: the marker starts the first line.
    pub list_inside: bool,
    pub vertical_align: VerticalAlign,
    pub border_collapse: bool,
    /// Horizontal and vertical, points.
    pub border_spacing: (f32, f32),
    pub flex: FlexStyle,
}

/// Flex and grid properties, none inherited.
#[derive(Clone, Debug, PartialEq)]
pub struct FlexStyle {
    pub direction: FlexDirection,
    pub wrap: bool,
    pub justify: Justify,
    pub align_items: Align,
    pub align_self: Option<Align>,
    pub grow: f32,
    pub shrink: f32,
    pub basis: Size,
    pub order: i32,
    pub row_gap: Size,
    pub column_gap: Size,
    /// Track lengths are `Length::Pt` or `Length::Percent`.
    pub columns: Rc<GridTemplate>,
    pub column: GridPlacement,
    pub rows: Rc<GridTemplate>,
    pub row: GridPlacement,
    pub areas: Option<crate::css::GridAreas>,
    pub area: Option<Rc<str>>,
}

impl Default for FlexStyle {
    fn default() -> Self {
        FlexStyle {
            direction: FlexDirection::Row,
            wrap: false,
            justify: Justify::Start,
            align_items: Align::Stretch,
            align_self: None,
            grow: 0.0,
            shrink: 1.0,
            basis: Size::Auto,
            order: 0,
            row_gap: Size::Auto,
            column_gap: Size::Auto,
            columns: Rc::default(),
            column: GridPlacement::default(),
            rows: Rc::default(),
            row: GridPlacement::default(),
            areas: None,
            area: None,
        }
    }
}

/// 16px, the browser default.
const INITIAL_FONT_SIZE: f32 = 12.0;

impl Style {
    pub fn rounded(&self) -> bool {
        self.border_radius
            .iter()
            .flatten()
            .any(|r| *r != Size::Pt(0.0))
    }

    pub fn initial() -> Style {
        Style {
            display: Display::Inline,
            margin: [Size::Pt(0.0); 4],
            padding: [Size::Pt(0.0); 4],
            border_width: [0.0; 4],
            border_color: [None; 4],
            border_style: [BorderStyle::None; 4],
            border_radius: [[Size::Pt(0.0); 2]; 4],
            box_shadow: None,
            outline: (2.25, BorderStyle::None, None, 0.0),
            opacity: 1.0,
            text_overflow_ellipsis: false,
            width: Size::Auto,
            height: Size::Auto,
            float: Side::None,
            new_context: [false; 2],
            clear: Side::None,
            position: Position::Static,
            inset: [Size::Auto; 4],
            min_width: Size::Auto,
            max_width: Size::Auto,
            min_height: Size::Auto,
            max_height: Size::Auto,
            border_box: false,
            color: Color::BLACK,
            background: None,
            background_image: None,
            background_size: css::BgSize::Fixed(Length::Auto, Length::Auto),
            background_position: [Size::Percent(0.0); 2],
            background_repeat: [true; 2],
            font_family: Rc::from(["serif".to_string()]),
            font_size: INITIAL_FONT_SIZE,
            font_weight: 400,
            italic: false,
            line_height: LineHeight::Normal,
            text_align: TextAlign::Start,
            rtl: false,
            bidi_override: false,
            text_indent: Size::Pt(0.0),
            text_transform: TextTransform::None,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            z_index: None,
            footnote: false,
            columns: (None, None),
            column_rule: (2.25, BorderStyle::None, None),
            word_break: None,
            decoration: Decoration::default(),
            text_shadow: None,
            white_space: WhiteSpace::Normal,
            hyphens: Hyphens::Manual,
            content: None,
            page: None,
            string_set: None,
            counters: None,
            vars: None,
            break_before: Break::Auto,
            break_after: Break::Auto,
            break_inside: Break::Auto,
            orphans: 2,
            widows: 2,
            list_style: ListStyle::Disc,
            list_inside: false,
            vertical_align: VerticalAlign::Baseline,
            border_collapse: false,
            border_spacing: (0.0, 0.0),
            flex: FlexStyle::default(),
        }
    }

    /// Starting point for a child: inherited properties copied, the rest initial.
    fn inherit(parent: &Style) -> Style {
        Style {
            display: Display::Inline,
            margin: [Size::Pt(0.0); 4],
            padding: [Size::Pt(0.0); 4],
            border_width: [0.0; 4],
            border_color: [None; 4],
            border_style: [BorderStyle::None; 4],
            border_radius: [[Size::Pt(0.0); 2]; 4],
            box_shadow: None,
            outline: (2.25, BorderStyle::None, None, 0.0),
            opacity: 1.0,
            text_overflow_ellipsis: false,
            width: Size::Auto,
            height: Size::Auto,
            float: Side::None,
            new_context: [false; 2],
            clear: Side::None,
            position: Position::Static,
            inset: [Size::Auto; 4],
            min_width: Size::Auto,
            max_width: Size::Auto,
            min_height: Size::Auto,
            max_height: Size::Auto,
            border_box: false,
            background: None,
            background_image: None,
            background_size: css::BgSize::Fixed(Length::Auto, Length::Auto),
            background_position: [Size::Percent(0.0); 2],
            background_repeat: [true; 2],
            break_before: Break::Auto,
            break_after: Break::Auto,
            break_inside: Break::Auto,
            vertical_align: VerticalAlign::Baseline,
            flex: FlexStyle::default(),
            content: None,
            counters: None,
            string_set: None,
            z_index: None,
            footnote: false,
            columns: (None, None),
            column_rule: (2.25, BorderStyle::None, None),
            ..parent.clone()
        }
    }
}

pub struct Styled {
    /// One per DOM node; text nodes carry their parent's style.
    pub styles: Vec<Style>,
    pub page: PageRule,
    /// `::before` and `::after` boxes to insert: element, which, style.
    pub pseudos: Vec<(usize, PseudoElement, Style)>,
    pub font_faces: Vec<css::FontFace>,
}

/// Adds the `::before` and `::after` boxes of `styled` to `dom` as elements
/// holding their text, first or last among the children, and their styles
/// to `styled.styles`.
pub fn insert_pseudos(dom: &mut Dom, styled: &mut Styled, targets: &Targets) {
    form_controls(dom, &mut styled.styles);
    ruby(dom, &mut styled.styles);
    footnotes(dom, &mut styled.styles);
    let (letters, pseudos): (Vec<_>, Vec<_>) = std::mem::take(&mut styled.pseudos)
        .into_iter()
        .partition(|p| p.1 == PseudoElement::FirstLetter);
    for (id, _, style) in letters {
        first_letter(dom, &mut styled.styles, id, &style);
    }
    if pseudos.is_empty() {
        return;
    }
    for (id, which, style, parts) in pseudo_texts(dom, &styled.styles, pseudos, targets) {
        let tag = match which {
            PseudoElement::Before => "::before",
            PseudoElement::After => "::after",
            PseudoElement::Marker => "::marker",
            PseudoElement::FirstLetter => continue,
        };
        // A marker stays out of the flow; layout draws it from this node.
        let style = if which == PseudoElement::Marker {
            Style {
                display: Display::None,
                ..style
            }
        } else {
            style
        };
        let el = push_node(dom, &mut styled.styles, el_data(tag), id, &style);
        for (text, leader) in parts {
            if !text.is_empty() {
                push_node(dom, &mut styled.styles, NodeData::Text(text), el, &style);
            }
            if let Some(pattern) = leader {
                let inline = Style {
                    display: Display::Inline,
                    ..style.clone()
                };
                let l = push_node(dom, &mut styled.styles, el_data("::leader"), el, &inline);
                push_node(dom, &mut styled.styles, NodeData::Text(pattern), l, &inline);
            }
        }
        // push_node put it last; ::before goes first.
        if which == PseudoElement::Before
            && let Some(parent) = dom.nodes.get_mut(id)
            && parent.children.pop() == Some(el)
        {
            parent.children.insert(0, el);
        }
    }
}

/// Pages of `#id` targets for `target-counter()`, from an earlier layout.
#[derive(Default)]
pub struct Targets {
    /// Element id to page number, from 1.
    pub pages: HashMap<String, i64>,
    /// Set when some `content` asked for a target's page.
    pub used: std::cell::Cell<bool>,
}

/// What form controls show: the value or placeholder of text inputs, the
/// label of buttons, the mark of checked boxes, the chosen option of a
/// `<select>` (HTML §15.5). Their boxes come from the UA sheet.
/// ponytail: `size`, `cols` and `rows` do not size controls
fn form_controls(dom: &mut Dom, styles: &mut Vec<Style>) {
    let rem = styles.get(html::HTML).map_or(12.0, |s| s.font_size);
    let style_of = |parent: &Style, css: &str| {
        let mut decls = Vec::new();
        css::parse_decls(css, &mut decls);
        let refs: Vec<&Decl> = decls.iter().map(|(d, _)| d).collect();
        computed(parent, &refs, rem)
    };
    for id in 0..dom.nodes.len() {
        let Some(el) = dom.element(id) else {
            continue;
        };
        let Some(own) = styles
            .get(id)
            .filter(|s| s.display != Display::None)
            .cloned()
        else {
            continue;
        };
        let attr = |n: &str| el.attr(n).map(str::to_owned);
        let kind = attr("type").unwrap_or_default().to_ascii_lowercase();
        let (text, mark) = match el.tag.as_str() {
            "input" => match kind.as_str() {
                "checkbox" | "radio" => (None, attr("checked").is_some()),
                "submit" | "reset" | "button" => {
                    let default = match kind.as_str() {
                        "submit" => "Submit",
                        "reset" => "Reset",
                        _ => "",
                    };
                    (
                        Some((attr("value").unwrap_or_else(|| default.to_owned()), false)),
                        false,
                    )
                }
                "image" | "file" | "range" | "color" => {
                    (Some((attr("alt").unwrap_or_default(), false)), false)
                }
                _ => {
                    let value = attr("value").filter(|v| !v.is_empty());
                    let shown = match (value, kind.as_str()) {
                        (Some(v), "password") => Some((v.chars().map(|_| '•').collect(), false)),
                        (Some(v), _) => Some((v, false)),
                        (None, _) => attr("placeholder").map(|p| (p, true)),
                    };
                    (shown, false)
                }
            },
            "select" => {
                let options: Vec<usize> = descendants(dom, id)
                    .into_iter()
                    .filter(|&o| dom.element(o).is_some_and(|e| e.tag == "option"))
                    .collect();
                let chosen = options
                    .iter()
                    .copied()
                    .find(|&o| dom.element(o).is_some_and(|e| e.attr("selected").is_some()))
                    .or(options.first().copied());
                let mut label = String::new();
                if let Some(o) = chosen {
                    collect_text(dom, o, &mut label);
                }
                let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
                (Some((format!("{label} ▾"), false)), false)
            }
            _ => continue,
        };
        if let Some((text, placeholder)) = text.filter(|t| !t.0.is_empty()) {
            let span = style_of(
                &own,
                if placeholder {
                    "display: inline; color: #757575"
                } else {
                    "display: inline"
                },
            );
            let el = push_node(dom, styles, el_data("::value"), id, &span);
            push_node(dom, styles, NodeData::Text(text), el, &span);
        }
        if mark {
            // The content box of the UA's 13px box with 1px borders and 2px padding.
            let round = if kind == "radio" {
                "border-radius: 50%;"
            } else {
                ""
            };
            let check = style_of(
                &own,
                &format!("display: block; height: 7px; background-color: #333; {round}"),
            );
            push_node(dom, styles, el_data("::check"), id, &check);
        }
    }
}

/// Lays each base of a `<ruby>` and its `<rt>` out as an inline block: the
/// annotation small and centered above, the base on the line (HTML §4.5.10).
/// `<rp>` fallback parentheses stay hidden.
/// ponytail: `<rtc>` and `ruby-position` are not supported; annotations sit above
fn ruby(dom: &mut Dom, styles: &mut Vec<Style>) {
    let rem = styles.get(html::HTML).map_or(12.0, |s| s.font_size);
    let rubies: Vec<usize> = (0..dom.nodes.len())
        .filter(|&id| dom.element(id).is_some_and(|e| e.tag == "ruby"))
        .collect();
    for id in rubies {
        let Some(own) = styles
            .get(id)
            .filter(|s| s.display != Display::None)
            .cloned()
        else {
            continue;
        };
        let style_of = |parent: &Style, css: &str| {
            let mut decls = Vec::new();
            css::parse_decls(css, &mut decls);
            let refs: Vec<&Decl> = decls.iter().map(|(d, _)| d).collect();
            computed(parent, &refs, rem)
        };
        let children = dom
            .nodes
            .get(id)
            .map(|n| n.children.clone())
            .unwrap_or_default();
        // Base nodes up to each <rt>, and the <rt>.
        let mut pairs: Vec<(Vec<usize>, Option<usize>)> = vec![(Vec::new(), None)];
        for c in children {
            match dom.element(c).map(|e| e.tag.as_str()) {
                Some("rt") => {
                    if let Some(last) = pairs.last_mut() {
                        last.1 = Some(c);
                    }
                    pairs.push((Vec::new(), None));
                }
                Some("rp") => {}
                _ => {
                    if let Some(last) = pairs.last_mut() {
                        last.0.push(c);
                    }
                }
            }
        }
        let pair_style = style_of(
            &own,
            "display: inline-block; text-align: center; text-indent: 0",
        );
        let mut kept = Vec::new();
        for (base, rt) in pairs {
            let Some(rt) = rt else {
                kept.extend(base);
                continue;
            };
            let pair = push_node(dom, styles, el_data("::ruby"), id, &pair_style);
            let text = style_of(
                &pair_style,
                "display: block; font-size: 50%; line-height: 1.1",
            );
            let under = style_of(&pair_style, "display: block");
            for (kids, style) in [(vec![rt], text), (base, under)] {
                let block = push_node(dom, styles, el_data("::ruby-row"), pair, &style);
                if kids == [rt] {
                    // Text nodes hold their parent's style: they change with it.
                    // ponytail: elements inside <rt> keep their full size
                    let small = style_of(&style, "display: inline");
                    let texts: Vec<usize> = dom
                        .nodes
                        .get(rt)
                        .map(|n| n.children.clone())
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|&c| dom.element(c).is_none())
                        .collect();
                    for n in std::iter::once(rt).chain(texts) {
                        if let Some(s) = styles.get_mut(n) {
                            *s = small.clone();
                        }
                    }
                }
                for &k in &kids {
                    if let Some(n) = dom.nodes.get_mut(k) {
                        n.parent = Some(block);
                    }
                }
                if let Some(b) = dom.nodes.get_mut(block) {
                    b.children = kids;
                }
            }
            kept.push(pair);
        }
        if let Some(n) = dom.nodes.get_mut(id) {
            n.children = kept;
        }
    }
}

/// Every node under `id`, depth-first.
fn descendants(dom: &Dom, id: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut stack = vec![id];
    while let Some(n) = stack.pop() {
        if n != id {
            out.push(n);
        }
        if let Some(node) = dom.nodes.get(n) {
            stack.extend(node.children.iter().rev());
        }
    }
    out
}

fn collect_text(dom: &Dom, id: usize, out: &mut String) {
    for n in descendants(dom, id) {
        if let Some(NodeData::Text(t)) = dom.nodes.get(n).map(|n| &n.data) {
            out.push_str(t);
        }
    }
}

/// Numbers `float: footnote` elements in document order: a superscript call
/// goes in their place and a `1. ` marker before their text (CSS GCPM 3 §2).
/// ponytail: `::footnote-call` and `::footnote-marker` take no styles
fn footnotes(dom: &mut Dom, styles: &mut Vec<Style>) {
    let mut notes = Vec::new();
    for id in 0..dom.nodes.len() {
        if dom.element(id).is_none() || !styles.get(id).is_some_and(|s| s.footnote) {
            continue;
        }
        // A footnote inside another stays in its text.
        let nested = std::iter::successors(dom.nodes.get(id).and_then(|n| n.parent), |&p| {
            dom.nodes.get(p)?.parent
        })
        .take(10_000)
        .any(|p| styles.get(p).is_some_and(|s| s.footnote));
        if nested {
            if let Some(s) = styles.get_mut(id) {
                s.footnote = false;
            }
        } else {
            notes.push(id);
        }
    }
    for (n, id) in notes.into_iter().enumerate() {
        let Some(parent) = dom.nodes.get(id).and_then(|n| n.parent) else {
            continue;
        };
        let (Some(outer), Some(own)) = (styles.get(parent).cloned(), styles.get(id).cloned())
        else {
            continue;
        };
        let number = (n + 1).to_string();
        let call = Style {
            display: Display::Inline,
            vertical_align: VerticalAlign::Super,
            font_size: outer.font_size * 0.7,
            ..outer
        };
        let el = push_node(dom, styles, el_data("::footnote-call"), parent, &call);
        push_node(dom, styles, NodeData::Text(number.clone()), el, &call);
        if let Some(p) = dom.nodes.get_mut(parent) {
            p.children.pop();
            let at = p.children.iter().position(|&c| c == id).unwrap_or(0);
            p.children.insert(at, el);
        }
        let marker = Style {
            display: Display::Inline,
            footnote: false,
            ..own
        };
        let el = push_node(dom, styles, el_data("::footnote-marker"), id, &marker);
        push_node(
            dom,
            styles,
            NodeData::Text(format!("{number}. ")),
            el,
            &marker,
        );
        if let Some(p) = dom.nodes.get_mut(id) {
            p.children.pop();
            p.children.insert(0, el);
        }
    }
}

/// Wraps the first letter of block `id`, with the punctuation before it, in a
/// `::first-letter` element styled `style` (CSS Pseudo-Elements 4 §2.3).
/// ponytail: the letter inherits from the block, not from an inline element
/// it sits in; text from ::before is not looked at
fn first_letter(dom: &mut Dom, styles: &mut Vec<Style>, id: usize, style: &Style) {
    // The first text in the flow, depth-first, before any image or line break.
    let mut stack = vec![id];
    let mut found = None;
    while let Some(n) = stack.pop() {
        let Some(node) = dom.nodes.get(n) else {
            continue;
        };
        match &node.data {
            NodeData::Text(t) if !t.trim().is_empty() => {
                found = Some(n);
                break;
            }
            NodeData::Element(el) if n != id => {
                let s = styles.get(n);
                let out_of_flow = s.is_none_or(|s| {
                    s.display == Display::None
                        || s.float != Side::None
                        || matches!(s.position, Position::Absolute | Position::Fixed)
                });
                if matches!(el.tag.as_str(), "img" | "br" | "svg" | "input") {
                    return;
                }
                if out_of_flow || el.tag.starts_with("::") {
                    continue;
                }
            }
            _ => {}
        }
        if n == id || dom.element(n).is_some() {
            stack.extend(node.children.iter().rev());
        }
    }
    let Some(text_id) = found else {
        return;
    };
    let Some(NodeData::Text(text)) = dom.nodes.get(text_id).map(|n| &n.data) else {
        return;
    };
    let start = text.len() - text.trim_start().len();
    let mut end = start;
    for (i, c) in text[start..].char_indices() {
        end = start + i + c.len_utf8();
        if !c.is_ascii_punctuation() && !matches!(c, '«' | '»' | '“' | '”' | '„' | '‘' | '’')
        {
            break;
        }
    }
    let (before, letter, rest) = (
        text.get(..start).unwrap_or_default().to_owned(),
        text.get(start..end).unwrap_or_default().to_owned(),
        text.get(end..).unwrap_or_default().to_owned(),
    );
    let Some(parent) = dom.nodes.get(text_id).and_then(|n| n.parent) else {
        return;
    };
    let text_style = styles.get(text_id).cloned().unwrap_or_else(Style::initial);
    // The text node keeps what comes before the letter; the letter and the rest follow it.
    if let Some(node) = dom.nodes.get_mut(text_id) {
        node.data = NodeData::Text(before);
    }
    let tail = push_node(dom, styles, NodeData::Text(rest), parent, &text_style);
    if let Some(p) = dom.nodes.get_mut(parent) {
        p.children.pop();
        let at = p
            .children
            .iter()
            .position(|&c| c == text_id)
            .map_or(0, |i| i + 1);
        p.children.insert(at, tail);
    }
    // Floats are laid out only as children of the block: a floated letter
    // goes there, before the inline element holding the text.
    let (home, next) = if style.float == Side::None {
        (parent, tail)
    } else {
        let mut top = text_id;
        while let Some(p) = dom
            .nodes
            .get(top)
            .and_then(|n| n.parent)
            .filter(|&p| p != id)
        {
            top = p;
        }
        (id, top)
    };
    let el = push_node(dom, styles, el_data("::first-letter"), home, style);
    push_node(dom, styles, NodeData::Text(letter), el, style);
    if let Some(p) = dom.nodes.get_mut(home) {
        p.children.pop();
        let at = p.children.iter().position(|&c| c == next).unwrap_or(0);
        p.children.insert(at, el);
    }
}

fn el_data(tag: &str) -> NodeData {
    NodeData::Element(Element {
        tag: tag.to_owned(),
        attrs: Vec::new(),
    })
}

/// Appends a node as the last child of `parent`, styled `style`; its index.
fn push_node(
    dom: &mut Dom,
    styles: &mut Vec<Style>,
    data: NodeData,
    parent: usize,
    style: &Style,
) -> usize {
    let at = dom.nodes.len();
    dom.nodes.push(Node {
        parent: Some(parent),
        children: Vec::new(),
        data,
    });
    styles.push(style.clone());
    if let Some(p) = dom.nodes.get_mut(parent) {
        p.children.push(at);
    }
    at
}

/// Counter names with their values.
pub type CounterList = Vec<(String, i64)>;

/// Counter state while walking the document (CSS Lists 3 §4).
#[derive(Default)]
struct Counters {
    /// Instances of each counter, outermost first.
    stacks: HashMap<String, Vec<i64>>,
}

impl Counters {
    /// Applies the counter properties of `s`; instances it creates go in
    /// `scope`, the creating element's parent's list, and end with it.
    fn apply(&mut self, s: &Style, scope: &mut Vec<String>) {
        let Some(ops) = s.counters.as_deref() else {
            return;
        };
        let [reset, set, increment] = ops;
        for (kind, list) in [(0, reset), (1, set), (2, increment)] {
            for (name, v) in list {
                let stack = self.stacks.entry(name.clone()).or_default();
                let top = match (kind, stack.last_mut()) {
                    // A reset replaces a sibling's instance, else nests.
                    (0, Some(top)) if scope.contains(name) => top,
                    (1 | 2, Some(top)) => top,
                    _ => {
                        stack.push(0);
                        scope.push(name.clone());
                        let Some(top) = stack.last_mut() else {
                            continue;
                        };
                        top
                    }
                };
                *top = if kind == 2 {
                    top.saturating_add(*v)
                } else {
                    *v
                };
            }
        }
    }

    /// Pops the instances listed in `scope`.
    fn end(&mut self, scope: Vec<String>) {
        for name in scope {
            if let Some(stack) = self.stacks.get_mut(&name) {
                stack.pop();
            }
        }
    }

    /// Text of `content`, cut where leaders go: each leader's pattern
    /// follows the text before it.
    fn text(
        &self,
        content: &[Content],
        attr: impl Fn(&str) -> String,
        targets: &Targets,
    ) -> Vec<(String, Option<String>)> {
        let mut out = vec![(String::new(), None)];
        for c in content {
            let text = match c {
                Content::Leader(p) => {
                    if let Some(last) = out.last_mut() {
                        last.1 = Some(p.clone());
                    }
                    out.push((String::new(), None));
                    continue;
                }
                Content::TargetPage { attr: name, style } => {
                    let href = attr(name);
                    let id = href.trim().strip_prefix('#').unwrap_or_default();
                    targets.used.set(true);
                    targets
                        .pages
                        .get(id)
                        .map(|&p| crate::layout::counter_text(p, *style))
                        .unwrap_or_default()
                }
                Content::Text(t) => t.clone(),
                Content::Attr(name) => attr(name),
                Content::Page | Content::Pages | Content::Own | Content::Named { .. } => {
                    String::new()
                }
                Content::Counter {
                    name,
                    style,
                    separator,
                } => {
                    let stack = self.stacks.get(name).map_or(&[][..], Vec::as_slice);
                    let fmt = |n: &i64| crate::layout::counter_text(*n, *style);
                    match separator {
                        // ponytail: counters() shows the innermost 32 levels
                        Some(sep) => {
                            let from = stack.len().saturating_sub(32);
                            let parts: Vec<String> = stack
                                .get(from..)
                                .unwrap_or_default()
                                .iter()
                                .map(fmt)
                                .collect();
                            if parts.is_empty() {
                                fmt(&0)
                            } else {
                                parts.join(sep)
                            }
                        }
                        None => fmt(stack.last().unwrap_or(&0)),
                    }
                }
            };
            if let Some(last) = out.last_mut() {
                last.0.push_str(&text);
            }
        }
        out
    }
}

/// Texts of the `::before` and `::after` boxes in `pseudos`, with counters
/// counted through the document in order.
#[allow(clippy::type_complexity)]
fn pseudo_texts(
    dom: &Dom,
    styles: &[Style],
    pseudos: Vec<(usize, PseudoElement, Style)>,
    targets: &Targets,
) -> Vec<(usize, PseudoElement, Style, Vec<(String, Option<String>)>)> {
    let mut by_node: HashMap<usize, [Option<Style>; 3]> = HashMap::new();
    for (id, which, style) in pseudos {
        let slot = by_node.entry(id).or_default();
        let i = match which {
            PseudoElement::Before => 0,
            PseudoElement::After => 1,
            PseudoElement::Marker => 2,
            PseudoElement::FirstLetter => continue,
        };
        slot[i] = Some(style);
    }
    let mut out = Vec::new();
    let mut counters = Counters::default();
    let attr = |id: usize, name: &str| {
        dom.element(id)
            .and_then(|e| e.attr(name))
            .unwrap_or_default()
            .to_owned()
    };
    // Depth-first: node, next child, instances its children created.
    let mut stack: Vec<(usize, usize, Vec<String>)> = vec![(0, 0, Vec::new())];
    while let Some((id, next, _)) = stack.last_mut() {
        let (id, child) = (*id, *next);
        *next += 1;
        let Some(node) = dom.nodes.get(id) else {
            stack.pop();
            continue;
        };
        if let Some(&c) = node.children.get(child) {
            // Hidden elements count nothing.
            if dom.element(c).is_none() || styles.get(c).is_none_or(|s| s.display == Display::None)
            {
                continue;
            }
            let mut scope = stack.pop().map(|f| f.2).unwrap_or_default();
            if let Some(s) = styles.get(c) {
                counters.apply(s, &mut scope);
            }
            stack.push((id, child + 1, scope));
            let mut own = Vec::new();
            // The marker comes first, then ::before (CSS Lists 3 §3.1).
            if let Some(Some(marker)) = by_node.get_mut(&c).map(|p| p[2].take()) {
                counters.apply(&marker, &mut own);
                let text = match marker.content.clone() {
                    Some(content) => counters.text(&content, |n| attr(c, n), targets),
                    None => Vec::new(),
                };
                out.push((c, PseudoElement::Marker, marker, text));
            }
            if let Some(Some(before)) = by_node.get_mut(&c).map(|p| p[0].take()) {
                counters.apply(&before, &mut own);
                if let Some(content) = before.content.clone() {
                    let text = counters.text(&content, |n| attr(c, n), targets);
                    out.push((c, PseudoElement::Before, before, text));
                }
            }
            stack.push((c, 0, own));
            continue;
        }
        // Leaving `id`: its ::after comes after all its content.
        if let Some((_, _, mut own)) = stack.pop() {
            if let Some(Some(after)) = by_node.get_mut(&id).map(|p| p[1].take()) {
                counters.apply(&after, &mut own);
                if let Some(content) = after.content.clone() {
                    let text = counters.text(&content, |n| attr(id, n), targets);
                    out.push((id, PseudoElement::After, after, text));
                }
            }
            counters.end(own);
        }
    }
    out
}

const UA: &str = "
html, body, div, p, h1, h2, h3, h4, h5, h6, ul, ol, dl, dt, dd, blockquote, pre, hr,
address, article, aside, footer, header, main, nav, section, figure, figcaption, form,
fieldset, center, details, summary, legend { display: block }
head, style, script, title, meta, link, template, base { display: none }
li { display: list-item }
table { display: table; border-spacing: 2px; box-sizing: border-box }
thead, tbody, tfoot { vertical-align: middle }
tr, td, th { vertical-align: inherit }
caption { display: table-caption; text-align: center }
thead { display: table-header-group }
tbody { display: table-row-group }
tfoot { display: table-footer-group }
tr { display: table-row }
td, th { display: table-cell; padding: 1px }
col, colgroup { display: none }
img, svg { display: inline-block }
body { margin: 8px }
p, dl, figure, pre { margin: 1em 0 }
blockquote, figure { margin: 1em 40px }
ul, ol { margin: 1em 0; padding-left: 40px }
ul ul, ul ol, ol ul, ol ol { margin: 0 }
ol { list-style-type: decimal }
ul { list-style-type: disc }
ul ul, ol ul { list-style-type: circle }
ul ul ul, ol ul ul, ul ol ul, ol ol ul { list-style-type: square }
dd { margin-left: 40px }
h1 { font-size: 2em; margin: .67em 0 }
h2 { font-size: 1.5em; margin: .83em 0 }
h3 { font-size: 1.17em; margin: 1em 0 }
h4 { margin: 1.33em 0 }
h5 { font-size: .83em; margin: 1.67em 0 }
h6 { font-size: .67em; margin: 2.33em 0 }
h1, h2, h3, h4, h5, h6, b, strong, th, dt { font-weight: bold }
h1, h2, h3, h4, h5, h6 { break-after: avoid }
i, em, cite, var, dfn, address { font-style: italic }
u, ins, a { text-decoration: underline }
s, strike, del { text-decoration: line-through }
abbr[title] { text-decoration: underline dotted }
a { color: #0000ee }
pre, code, kbd, samp, tt { font-family: monospace }
sub { vertical-align: sub; font-size: smaller }
sup { vertical-align: super; font-size: smaller }
pre { white-space: pre }
th { text-align: center }
center { text-align: center }
hr { border: 1px solid gray; margin: .5em 0 }
[hidden], datalist, noembed, noframes, rp { display: none }
listing, plaintext, xmp, menu, dir, hgroup, search, optgroup { display: block }
listing, plaintext, xmp { font-family: monospace; white-space: pre; margin: 1em 0 }
menu, dir { margin: 1em 0; padding-left: 40px; list-style-type: disc }
menu > li, dir > li { display: list-item }
small { font-size: smaller }
big { font-size: larger }
mark { background-color: yellow; color: black }
q::before { content: '“' }
q::after { content: '”' }
q q::before { content: '‘' }
q q::after { content: '’' }
fieldset { margin: 0 2px; padding: .35em .75em .625em; border: 2px solid #c0c0c0 }
legend { padding: 0 2px }
[dir=rtl], [dir=RTL] { direction: rtl }
[dir=ltr], [dir=LTR] { direction: ltr }
bdo[dir] { unicode-bidi: bidi-override }
input, select, textarea, button { display: inline-block; font-size: 10pt; border: 1px solid #767676;
  padding: 1px 2px; background-color: white; color: black; text-indent: 0; text-align: left }
input, select { white-space: pre; overflow: hidden }
input { width: 150px; min-height: 1.2em }
input[type=hidden], option, optgroup, select > * { display: none }
input[type=checkbox], input[type=radio] { width: 13px; height: 13px; padding: 2px; margin: 3px 3px 0 4px;
  box-sizing: border-box; vertical-align: -2px }
input[type=radio] { border-radius: 50% }
input[type=submit], input[type=reset], input[type=button], input[type=image], button {
  width: auto; padding: 1px 6px; border-radius: 3px; background-color: #efefef; text-align: center }
textarea { white-space: pre-wrap; width: 180px; min-height: 2.6em; font-family: monospace }
";

/// Styles `dom` from the UA sheet, `<style>` elements and `<link rel=stylesheet>`
/// files fetched through `load`, in document order.
pub fn cascade(dom: &Dom, load: Resolve) -> Styled {
    let mut sheet = Sheet::default();
    css::parse_sheet(UA, &mut sheet);
    let ua_rules = sheet.rules.len();
    for node in &dom.nodes {
        if let NodeData::Element(el) = &node.data
            && el.tag == "style"
        {
            let text: String = node
                .children
                .iter()
                .filter_map(|&c| match &dom.nodes.get(c)?.data {
                    NodeData::Text(t) => Some(t.as_str()),
                    _ => None,
                })
                .collect();
            css::parse_sheet(&text, &mut sheet);
        } else if let NodeData::Element(el) = &node.data
            && el.tag == "link"
            && el.attr("rel").is_some_and(|r| {
                r.split_ascii_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("stylesheet"))
            })
            && let Some(bytes) = el.attr("href").and_then(load)
        {
            let text = String::from_utf8_lossy(&bytes);
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
            match el.attr("media") {
                Some(m) => css::parse_sheet(&format!("@media {m} {{{text}}}"), &mut sheet),
                None => css::parse_sheet(text, &mut sheet),
            }
        }
    }

    let initial = Style::initial();
    let mut root_font_size = INITIAL_FONT_SIZE;
    let tree = Tree::new(dom);
    let mut styles: Vec<Style> = Vec::with_capacity(dom.nodes.len());
    // Only these rules can style ::before and ::after.
    let pseudo_rules: Vec<usize> = (0..sheet.rules.len())
        .filter(|&i| {
            sheet
                .rules
                .get(i)
                .is_some_and(|r| r.selectors.iter().any(|s| s.element.is_some()))
        })
        .collect();
    let mut pseudos = Vec::new();
    let index = RuleIndex::new(&sheet);
    let mut candidates = Vec::new();
    for (id, node) in dom.nodes.iter().enumerate() {
        // Parents precede children in the arena, so the parent is already styled.
        let parent = node.parent.and_then(|p| styles.get(p)).unwrap_or(&initial);
        let style = match &node.data {
            NodeData::Element(el) => {
                index.candidates(el, &mut candidates);
                let rules = (&sheet, candidates.as_slice(), ua_rules);
                let s = compute(&tree, id, el, parent, rules, root_font_size);
                if !pseudo_rules.is_empty() {
                    for which in [
                        PseudoElement::Before,
                        PseudoElement::After,
                        PseudoElement::Marker,
                        PseudoElement::FirstLetter,
                    ] {
                        let rules = (&sheet, pseudo_rules.as_slice());
                        if let Some(p) = compute_pseudo(&tree, id, &s, rules, which, root_font_size)
                        {
                            pseudos.push((id, which, p));
                        }
                    }
                }
                if id == html::HTML {
                    root_font_size = s.font_size;
                }
                s
            }
            _ => parent.clone(),
        };
        styles.push(style);
    }
    Styled {
        styles,
        page: sheet.page,
        font_faces: sheet.font_faces,
        pseudos,
    }
}

/// Rules by the id, first class or tag their selectors' subjects need, so
/// an element is tried only against rules that can match it.
struct RuleIndex<'a> {
    ids: HashMap<&'a str, Vec<usize>>,
    classes: HashMap<&'a str, Vec<usize>>,
    tags: HashMap<&'a str, Vec<usize>>,
    /// Rules with a selector that needs none of these.
    any: Vec<usize>,
}

impl<'a> RuleIndex<'a> {
    fn new(sheet: &'a Sheet) -> Self {
        let mut index = RuleIndex {
            ids: HashMap::new(),
            classes: HashMap::new(),
            tags: HashMap::new(),
            any: Vec::new(),
        };
        for (order, rule) in sheet.rules.iter().enumerate() {
            for sel in rule.selectors.iter().filter(|s| s.element.is_none()) {
                let k = sel.parts.last().map(|(_, k)| k);
                let bucket = if let Some(id) = k.and_then(|k| k.id.as_deref()) {
                    index.ids.entry(id).or_default()
                } else if let Some(c) = k.and_then(|k| k.classes.first()) {
                    index.classes.entry(c).or_default()
                } else if let Some(t) = k.and_then(|k| k.tag.as_deref()) {
                    index.tags.entry(t).or_default()
                } else {
                    &mut index.any
                };
                if bucket.last() != Some(&order) {
                    bucket.push(order);
                }
            }
        }
        index
    }

    /// Rules that may match `el`, in sheet order, into `out`.
    fn candidates(&self, el: &Element, out: &mut Vec<usize>) {
        out.clear();
        out.extend_from_slice(&self.any);
        let mut add = |map: &HashMap<&str, Vec<usize>>, key: &str| {
            if let Some(rules) = map.get(key) {
                out.extend_from_slice(rules);
            }
        };
        add(&self.tags, &el.tag);
        if let Some(id) = el.attr("id") {
            add(&self.ids, id);
        }
        for class in el.attr("class").unwrap_or("").split_ascii_whitespace() {
            add(&self.classes, class);
        }
        out.sort_unstable();
        out.dedup();
    }
}

fn compute(
    tree: &Tree,
    id: usize,
    el: &Element,
    parent: &Style,
    (sheet, candidates, ua_rules): (&Sheet, &[usize], usize),
    rem: f32,
) -> Style {
    let mut inline = Vec::new();
    if let Some(attr) = el.attr("style") {
        css::parse_decls(attr, &mut inline);
    }
    let mut hints = Vec::new();
    css::parse_decls(&presentational_hints(tree.dom, id, el), &mut hints);

    // (origin, specificity, order): UA < author < author !important.
    let mut matched: Vec<((u8, u32, usize), &Decl)> = Vec::new();
    for &order in candidates {
        let Some(rule) = sheet.rules.get(order) else {
            continue;
        };
        let Some(spec) = rule
            .selectors
            .iter()
            .filter(|s| s.element.is_none() && matches(tree, id, s))
            .map(|s| s.specificity)
            .max()
        else {
            continue;
        };
        let author = order >= ua_rules;
        for (decl, important) in &rule.decls {
            let origin = u8::from(author) + u8::from(author && *important);
            matched.push(((origin, spec, order), decl));
        }
    }
    // Attribute hints come first among author rules, with specificity 0.
    for (decl, _) in &hints {
        matched.push(((1, 0, 0), decl));
    }
    for (decl, important) in &inline {
        matched.push(((1 + u8::from(*important), u32::MAX, usize::MAX), decl));
    }
    matched.sort_by_key(|(key, _)| *key);

    let decls: Vec<&Decl> = matched.into_iter().map(|(_, d)| d).collect();
    computed(parent, &decls, rem)
}

/// CSS for the presentational attributes of `el` (WHATWG HTML §15.3):
/// `bgcolor`, `align`, `valign`, `width`, `height`, `nowrap`, and on tables
/// `border`, `cellpadding` and `cellspacing`, which also style the cells.
/// Style of the `which` box of element `id` styled `parent`, when rules give
/// it a `content` and it is displayed.
fn compute_pseudo(
    tree: &Tree,
    id: usize,
    parent: &Style,
    (sheet, rules): (&Sheet, &[usize]),
    which: PseudoElement,
    rem: f32,
) -> Option<Style> {
    if parent.display == Display::None {
        return None;
    }
    let mut matched: Vec<((bool, u32, usize), &Decl)> = Vec::new();
    for &order in rules {
        let Some(rule) = sheet.rules.get(order) else {
            continue;
        };
        let Some(spec) = rule
            .selectors
            .iter()
            .filter(|s| s.element == Some(which) && matches(tree, id, s))
            .map(|s| s.specificity)
            .max()
        else {
            continue;
        };
        for (decl, important) in &rule.decls {
            matched.push(((*important, spec, order), decl));
        }
    }
    if matched.is_empty() {
        return None;
    }
    matched.sort_by_key(|(key, _)| *key);
    let decls: Vec<&Decl> = matched.into_iter().map(|(_, d)| d).collect();
    let s = computed(parent, &decls, rem);
    let shown = if which == PseudoElement::Marker {
        parent.display == Display::ListItem
    } else if which == PseudoElement::FirstLetter {
        !matches!(parent.display, Display::Inline | Display::None)
    } else {
        s.content.is_some() && s.display != Display::None
    };
    shown.then_some(s)
}

fn presentational_hints(dom: &Dom, id: usize, el: &Element) -> String {
    let mut css = String::new();
    let mut add = |prop: &str, value: &str| {
        // An attribute value must not smuggle in declarations of its own.
        if value.contains([';', '{', '}', '!', '\\']) || value.contains("/*") {
            return;
        }
        css.push_str(prop);
        css.push(':');
        css.push_str(value);
        css.push(';');
    };
    let tag = el.tag.as_str();
    let cell = matches!(tag, "td" | "th");
    let row_or_group = matches!(tag, "tr" | "thead" | "tbody" | "tfoot");
    if let Some(c) = el
        .attr("bgcolor")
        .filter(|_| cell || row_or_group || matches!(tag, "table" | "body"))
    {
        add("background-color", &legacy_color(c));
    }
    if let Some(c) = el.attr("color").filter(|_| tag == "font") {
        add("color", &legacy_color(c));
    }
    if let Some(c) = el.attr("text").filter(|_| tag == "body") {
        add("color", &legacy_color(c));
    }
    if let Some(a) = el.attr("align").map(str::to_ascii_lowercase) {
        if tag == "table" {
            // ponytail: align=left|right on tables would float; they stay in flow
            if a == "center" {
                add("margin-left", "auto");
                add("margin-right", "auto");
            } else if a == "right" {
                add("margin-left", "auto");
            }
        } else if cell
            || row_or_group
            || matches!(
                tag,
                "div" | "p" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "caption"
            )
        {
            add("text-align", &a);
        }
    }
    if let Some(t) = el
        .attr("type")
        .filter(|_| matches!(tag, "ol" | "ul" | "li"))
    {
        // Case matters: a and A, i and I differ.
        let style = match t.trim() {
            "1" => "decimal",
            "a" => "lower-alpha",
            "A" => "upper-alpha",
            "i" => "lower-roman",
            "I" => "upper-roman",
            t if ["disc", "circle", "square", "none"]
                .iter()
                .any(|k| t.eq_ignore_ascii_case(k)) =>
            {
                t
            }
            _ => "",
        };
        if !style.is_empty() {
            add("list-style-type", &style.to_ascii_lowercase());
        }
    }
    if let Some(v) = el.attr("valign").filter(|_| cell || row_or_group) {
        add("vertical-align", v);
    }
    if (cell || matches!(tag, "table" | "hr"))
        && let Some(w) = el.attr("width").and_then(dimension)
    {
        add("width", &w);
    }
    if (cell || matches!(tag, "table" | "tr"))
        && let Some(h) = el.attr("height").and_then(dimension)
    {
        add("height", &h);
    }
    if cell && el.attr("nowrap").is_some() {
        add("white-space", "nowrap");
    }
    if tag == "table" {
        if let Some(b) = table_border(el) {
            add("border", &format!("{b}px solid gray"));
        }
        if let Some(n) = el.attr("cellspacing").and_then(legacy_int) {
            add("border-spacing", &format!("{n}px"));
        }
    }
    if cell {
        // The nearest table: cell, row, row group, table.
        let table = std::iter::successors(Some(id), |&n| dom.nodes.get(n)?.parent)
            .skip(1)
            .take(3)
            .filter_map(|n| dom.element(n))
            .find(|e| e.tag == "table");
        if let Some(t) = table {
            if table_border(t).is_some_and(|b| b > 0) {
                add("border", "1px solid gray");
            }
            if let Some(n) = t.attr("cellpadding").and_then(legacy_int) {
                add("padding", &format!("{n}px"));
            }
        }
    }
    css
}

/// `border` on a table: its width in pixels; present but not a number is 1.
fn table_border(table: &Element) -> Option<u32> {
    table.attr("border").map(|v| legacy_int(v).unwrap_or(1))
}

/// Leading digits of an attribute value, as HTML parses integers: `"4px"` is 4.
fn legacy_int(v: &str) -> Option<u32> {
    let digits: String = v
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// A `width` or `height` attribute as CSS: `"300"` is `300px`, `"50%"` stays.
fn dimension(v: &str) -> Option<String> {
    let v = v.trim();
    let end = v
        .char_indices()
        .find(|&(_, c)| !(c.is_ascii_digit() || c == '.'))
        .map_or(v.len(), |(i, _)| i);
    let n: f32 = v.get(..end)?.parse().ok()?;
    let percent = v.get(end..).is_some_and(|r| r.starts_with('%'));
    Some(if percent {
        format!("{n}%")
    } else {
        format!("{n}px")
    })
}

/// Colors in attributes may omit the `#` of hex values.
fn legacy_color(v: &str) -> String {
    let v = v.trim();
    let hex = matches!(v.len(), 3 | 6) && v.chars().all(|c| c.is_ascii_hexdigit());
    if hex { format!("#{v}") } else { v.to_owned() }
}

/// Style of a page-margin box: it inherits from the root element.
pub fn margin_box(root: &Style, decls: &[(Decl, bool)]) -> Style {
    let mut ordered: Vec<&(Decl, bool)> = decls.iter().collect();
    ordered.sort_by_key(|(_, important)| *important);
    let decls: Vec<&Decl> = ordered.into_iter().map(|(d, _)| d).collect();
    computed(root, &decls, root.font_size)
}

/// Applies cascaded declarations, in increasing precedence, on top of `parent`.
fn computed(parent: &Style, decls: &[&Decl], rem: f32) -> Style {
    let mut s = Style::inherit(parent);
    // Custom properties first: any declaration of the element may use them.
    let customs: Vec<(&Rc<str>, &Rc<str>)> = decls
        .iter()
        .filter_map(|d| match d {
            Decl::Custom(n, v) => Some((n, v)),
            _ => None,
        })
        .collect();
    if !customs.is_empty() {
        s.vars = Some(Rc::new(resolve_vars(&parent.vars, &customs)));
    }
    let expanded: Vec<Decl>;
    let decls: Vec<&Decl> = if decls.iter().any(|d| matches!(d, Decl::Var(..))) {
        let vars = &s.vars;
        let lookup = |n: &str| lookup_var(vars, n);
        expanded = decls
            .iter()
            .flat_map(|d| match d {
                Decl::Var(name, value) => css::substitute(value, &lookup)
                    .and_then(|v| css::expand_var(name, &v))
                    .unwrap_or_default(),
                d => vec![(*d).clone()],
            })
            .collect();
        expanded.iter().collect()
    } else {
        decls.to_vec()
    };
    let decls = decls.as_slice();
    // Font size first: em units in every other property depend on it.
    for decl in decls {
        match decl {
            Decl::FontSize(l) => s.font_size = abs(*l, parent.font_size, rem),
            Decl::Inherit("font-size") => s.font_size = parent.font_size,
            _ => {}
        }
    }
    for decl in decls {
        apply(&mut s, parent, decl, rem);
    }
    s.border_style = border_styles(decls);
    for (width, style) in s.border_width.iter_mut().zip(s.border_style) {
        if style == BorderStyle::None {
            *width = 0.0;
        }
    }
    s
}

/// The custom properties an element sets, over those of its ancestors.
/// Elements share their ancestors' scopes instead of copying them.
#[derive(Debug, PartialEq)]
pub struct Vars {
    /// `None` is a value that failed to resolve: it hides the inherited one.
    own: HashMap<Rc<str>, Option<Rc<str>>>,
    parent: Option<Rc<Vars>>,
}

fn lookup_var(vars: &Option<Rc<Vars>>, name: &str) -> Option<Rc<str>> {
    let mut scope = vars.as_deref();
    while let Some(v) = scope {
        if let Some(value) = v.own.get(name) {
            return value.clone();
        }
        scope = v.parent.as_deref();
    }
    None
}

/// The custom property scope of an element setting `customs`, in cascade
/// order, under `parent`. A value's `var()`s resolve against the others,
/// with a depth limit against cycles.
fn resolve_vars(parent: &Option<Rc<Vars>>, customs: &[(&Rc<str>, &Rc<str>)]) -> Vars {
    let raw: HashMap<&str, &str> = customs.iter().map(|(n, v)| (&***n, &***v)).collect();
    fn get(
        name: &str,
        raw: &HashMap<&str, &str>,
        parent: &Option<Rc<Vars>>,
        depth: u8,
    ) -> Option<Rc<str>> {
        let Some(v) = raw.get(name) else {
            return lookup_var(parent, name);
        };
        if !v.contains("var(") {
            return Some(Rc::from(*v));
        }
        if depth == 0 {
            return None;
        }
        css::substitute(v, &|n| get(n, raw, parent, depth - 1)).map(Rc::from)
    }
    let own = raw
        .keys()
        .map(|name| (Rc::from(*name), get(name, &raw, parent, 16)))
        .collect();
    Vars {
        own,
        parent: parent.clone(),
    }
}

/// Final border-style per side.
fn border_styles(decls: &[&Decl]) -> [BorderStyle; 4] {
    let mut drawn = [BorderStyle::None; 4];
    for decl in decls {
        if let Decl::BorderStyle(side, d) = decl
            && let Some(slot) = drawn.get_mut(*side)
        {
            *slot = *d;
        }
    }
    drawn
}

fn apply(s: &mut Style, parent: &Style, decl: &Decl, rem: f32) {
    let em = s.font_size;
    let size = |l: Length| resolve(l, em, rem);
    let set = |arr: &mut [Size; 4], side: usize, v: Size| {
        if let Some(slot) = arr.get_mut(side) {
            *slot = v;
        }
    };
    match decl {
        Decl::Display(d) => s.display = *d,
        Decl::Margin(side, l) => set(&mut s.margin, *side, size(*l)),
        Decl::Padding(side, l) => set(&mut s.padding, *side, size(*l)),
        Decl::BorderWidth(side, l) => {
            if let Some(w) = s.border_width.get_mut(*side) {
                *w = abs(*l, em, rem);
            }
        }
        Decl::BorderStyle(..) | Decl::Custom(..) | Decl::Var(..) => {}
        Decl::Content(c) => s.content = c.clone(),
        Decl::Opacity(v) => s.opacity = *v,
        Decl::TextOverflow(e) => s.text_overflow_ellipsis = *e,
        Decl::StringSet(sets) => {
            s.string_set = (!sets.is_empty()).then(|| sets.clone());
        }
        Decl::Page(name) => {
            if name.is_some() {
                s.page = name.clone();
            }
        }
        Decl::Outline(part) => match *part {
            OutlinePart::Width(l) => s.outline.0 = abs(l, em, rem),
            OutlinePart::Style(st) => s.outline.1 = st,
            OutlinePart::Color(c) => s.outline.2 = c,
            OutlinePart::Offset(l) => s.outline.3 = abs(l, em, rem),
        },
        Decl::BoxShadow(shadow) => {
            s.box_shadow = shadow.map(|(lengths, c)| {
                let pt = lengths.map(|l| match size(l) {
                    Size::Pt(p) => p,
                    _ => 0.0,
                });
                (pt, c.unwrap_or(s.color))
            });
        }
        Decl::NewContext(i, on) => {
            if let Some(slot) = s.new_context.get_mut(*i) {
                *slot = *on;
            }
        }
        Decl::Counters(kind, list) => {
            let mut all = s.counters.as_deref().cloned().unwrap_or_default();
            if let Some(slot) = all.get_mut(usize::from(*kind)) {
                *slot = list.clone();
            }
            s.counters = Some(Rc::new(all));
        }
        Decl::BorderColor(side, c) => {
            if let Some(slot) = s.border_color.get_mut(*side) {
                *slot = *c;
            }
        }
        Decl::Width(l) => s.width = size(*l),
        Decl::Height(l) => s.height = size(*l),
        Decl::Float(f) => s.float = *f,
        Decl::Clear(c) => s.clear = *c,
        Decl::Position(p) => s.position = *p,
        Decl::Inset(side, l) => set(&mut s.inset, *side, size(*l)),
        Decl::BorderRadius(corner, [h, v]) => {
            if let Some(c) = s.border_radius.get_mut(*corner) {
                *c = [size(*h), size(*v)];
            }
        }
        Decl::MinWidth(l) => s.min_width = size(*l),
        Decl::MaxWidth(l) => s.max_width = size(*l),
        Decl::MinHeight(l) => s.min_height = size(*l),
        Decl::MaxHeight(l) => s.max_height = size(*l),
        Decl::Color(c) => s.color = *c,
        Decl::Background(c) => s.background = (c.a > 0).then_some(*c),
        Decl::BgImage(i) => s.background_image = i.clone(),
        Decl::BgSize(size) => {
            let pt = |l: Length| match resolve(l, em, rem) {
                Size::Pt(v) => Length::Pt(v),
                Size::Percent(p) => Length::Percent(p),
                Size::Auto => Length::Auto,
            };
            s.background_size = match *size {
                css::BgSize::Fixed(w, h) => css::BgSize::Fixed(pt(w), pt(h)),
                other => other,
            };
        }
        Decl::BgPosition([x, y]) => {
            s.background_position = [resolve(*x, em, rem), resolve(*y, em, rem)];
        }
        Decl::BgRepeat(r) => s.background_repeat = *r,
        Decl::FontFamily(f) => s.font_family = f.clone(),
        Decl::FontSize(_) => {}
        Decl::FontWeight(w) => {
            s.font_weight = match *w {
                FontWeight::Abs(n) => n,
                FontWeight::Bolder => match parent.font_weight {
                    ..350 => 400,
                    350..550 => 700,
                    _ => 900,
                },
                FontWeight::Lighter => match parent.font_weight {
                    ..550 => 100,
                    550..750 => 400,
                    _ => 700,
                },
            }
        }
        Decl::Italic(i) => s.italic = *i,
        Decl::LineHeight(lh) => {
            s.line_height = match *lh {
                LineHeight::Len(l) => LineHeight::Len(Length::Pt(abs(l, em, rem))),
                other => other,
            }
        }
        Decl::TextAlign(a) => s.text_align = *a,
        Decl::Direction(rtl) => s.rtl = *rtl,
        Decl::BidiOverride(o) => s.bidi_override = *o,
        Decl::TextIndent(l) => s.text_indent = size(*l),
        Decl::TextTransform(t) => s.text_transform = *t,
        Decl::LetterSpacing(l) => s.letter_spacing = abs(*l, em, rem),
        Decl::WordSpacing(l) => s.word_spacing = abs(*l, em, rem),
        Decl::ZIndex(z) => s.z_index = *z,
        Decl::Footnote(f) => s.footnote = *f,
        Decl::ColumnCount(n) => s.columns.0 = *n,
        Decl::ColumnWidth(w) => s.columns.1 = w.map(|w| abs(w, em, rem)),
        Decl::ColumnRule(part) => match *part {
            OutlinePart::Width(l) => s.column_rule.0 = abs(l, em, rem),
            OutlinePart::Style(st) => s.column_rule.1 = st,
            OutlinePart::Color(c) => s.column_rule.2 = c,
            OutlinePart::Offset(_) => {}
        },
        Decl::WordBreak(b) => s.word_break = *b,
        Decl::Decoration(d) => s.decoration = *d,
        Decl::DecorationLine([u, l, o]) => {
            (
                s.decoration.underline,
                s.decoration.line_through,
                s.decoration.overline,
            ) = (*u, *l, *o);
        }
        Decl::DecorationStyle(st) => s.decoration.style = *st,
        Decl::DecorationColor(c) => s.decoration.color = *c,
        Decl::TextShadow(shadows) => {
            s.text_shadow = shadows.as_ref().map(|list| {
                list.iter()
                    .map(|([x, y], c)| (abs(*x, em, rem), abs(*y, em, rem), c.unwrap_or(s.color)))
                    .collect()
            });
        }
        Decl::WhiteSpace(w) => s.white_space = *w,
        Decl::Hyphens(h) => s.hyphens = *h,
        Decl::BreakBefore(b) => s.break_before = *b,
        Decl::BreakAfter(b) => s.break_after = *b,
        Decl::BreakInside(b) => s.break_inside = *b,
        Decl::Orphans(n) => s.orphans = *n,
        Decl::Widows(n) => s.widows = *n,
        Decl::ListStyle(l) => s.list_style = *l,
        Decl::ListInside(i) => s.list_inside = *i,
        Decl::BorderBox(b) => s.border_box = *b,
        Decl::VerticalAlign(v) => {
            s.vertical_align = match *v {
                // ponytail: percentages are of the font size, not the line height
                VerticalAlign::Shift(l) => VerticalAlign::Shift(Length::Pt(match size(l) {
                    Size::Pt(p) => p,
                    Size::Percent(p) => p * s.font_size / 100.0,
                    Size::Auto => 0.0,
                })),
                v => v,
            }
        }
        Decl::BorderCollapse(c) => s.border_collapse = *c,
        Decl::BorderSpacing(h, v) => s.border_spacing = (abs(*h, em, rem), abs(*v, em, rem)),
        Decl::FlexDirection(d) => s.flex.direction = *d,
        Decl::FlexWrap(w) => s.flex.wrap = *w,
        Decl::JustifyContent(j) => s.flex.justify = *j,
        Decl::AlignItems(a) => s.flex.align_items = *a,
        Decl::AlignSelf(a) => s.flex.align_self = *a,
        Decl::FlexGrow(g) => s.flex.grow = *g,
        Decl::FlexShrink(k) => s.flex.shrink = *k,
        Decl::FlexBasis(l) => s.flex.basis = size(*l),
        Decl::Order(o) => s.flex.order = *o,
        Decl::RowGap(l) => s.flex.row_gap = size(*l),
        Decl::ColumnGap(l) => s.flex.column_gap = size(*l),
        Decl::GridColumns(t) | Decl::GridRows(t) => {
            // Lengths in em resolve now, against this element's font size.
            let pt = |l: Length| match size(l) {
                Size::Pt(v) => Length::Pt(v),
                Size::Percent(v) => Length::Percent(v),
                Size::Auto => Length::Auto,
            };
            let fix = |t: &Track| Track {
                min: t.min.map(pt),
                max: match t.max {
                    TrackSize::Len(l) => TrackSize::Len(pt(l)),
                    other => other,
                },
            };
            let fixed = Rc::new(GridTemplate {
                tracks: t.tracks.iter().map(fix).collect(),
                auto_repeat: t
                    .auto_repeat
                    .as_ref()
                    .map(|(at, list)| (*at, list.iter().map(fix).collect())),
            });
            if matches!(decl, Decl::GridRows(_)) {
                s.flex.rows = fixed;
            } else {
                s.flex.columns = fixed;
            }
        }
        Decl::GridColumn(p) => s.flex.column = *p,
        Decl::GridRow(p) => s.flex.row = *p,
        Decl::GridAreas(a) => s.flex.areas = a.clone(),
        Decl::GridArea(a) => s.flex.area = a.clone(),
        Decl::Inherit(name) => inherit_one(s, parent, name),
    }
}

fn inherit_one(s: &mut Style, p: &Style, name: &str) {
    if let Some((prop, side)) = css::side_prop(name) {
        let copy = |dst: &mut [Size; 4], src: &[Size; 4]| {
            if let (Some(d), Some(v)) = (dst.get_mut(side), src.get(side)) {
                *d = *v;
            }
        };
        match prop {
            "margin" => copy(&mut s.margin, &p.margin),
            "padding" => copy(&mut s.padding, &p.padding),
            "border-width" => {
                if let (Some(d), Some(v)) = (s.border_width.get_mut(side), p.border_width.get(side))
                {
                    *d = *v;
                }
            }
            "border-color" => {
                if let (Some(d), Some(v)) = (s.border_color.get_mut(side), p.border_color.get(side))
                {
                    *d = *v;
                }
            }
            // ponytail: border-style inherit is ignored; nobody writes it
            _ => {}
        }
        return;
    }
    match name {
        "display" => s.display = p.display,
        "width" => s.width = p.width,
        "height" => s.height = p.height,
        "color" => s.color = p.color,
        "background-color" => s.background = p.background,
        "font-family" => s.font_family = p.font_family.clone(),
        "font-weight" => s.font_weight = p.font_weight,
        "font-style" => s.italic = p.italic,
        "line-height" => s.line_height = p.line_height,
        "text-align" => s.text_align = p.text_align,
        "text-indent" => s.text_indent = p.text_indent,
        "text-transform" => s.text_transform = p.text_transform,
        "letter-spacing" => s.letter_spacing = p.letter_spacing,
        "word-spacing" => s.word_spacing = p.word_spacing,
        "overflow-wrap" | "word-wrap" | "word-break" => s.word_break = p.word_break,
        "text-decoration" => s.decoration = p.decoration,
        "text-shadow" => s.text_shadow = p.text_shadow.clone(),
        "white-space" => s.white_space = p.white_space,
        "hyphens" | "-webkit-hyphens" => s.hyphens = p.hyphens,
        "break-before" => s.break_before = p.break_before,
        "break-after" => s.break_after = p.break_after,
        "break-inside" => s.break_inside = p.break_inside,
        "orphans" => s.orphans = p.orphans,
        "widows" => s.widows = p.widows,
        "list-style-type" => s.list_style = p.list_style,
        "list-style-position" => s.list_inside = p.list_inside,
        "box-sizing" => s.border_box = p.border_box,
        "vertical-align" => s.vertical_align = p.vertical_align,
        "border-collapse" => s.border_collapse = p.border_collapse,
        "border-spacing" => s.border_spacing = p.border_spacing,
        _ => {}
    }
}

fn resolve(l: Length, em: f32, rem: f32) -> Size {
    match l {
        Length::Pt(v) => Size::Pt(v),
        Length::Em(v) => Size::Pt(v * em),
        Length::Rem(v) => Size::Pt(v * rem),
        Length::Percent(v) => Size::Percent(v),
        Length::Auto => Size::Auto,
    }
}

/// Absolute points; for font-size `em` is the parent's size and `%` never reaches here.
fn abs(l: Length, em: f32, rem: f32) -> f32 {
    match resolve(l, em, rem) {
        Size::Pt(v) => v,
        _ => 0.0,
    }
}

fn matches(tree: &Tree, id: usize, sel: &Selector) -> bool {
    match_from(tree, id, &sel.parts) == Outcome::Matched
}

/// A selector match result; the failures say where retrying could still
/// succeed, which keeps `q ~ p ~ p ~ p` over many siblings or `q div div div`
/// deep in divs from taking exponential time. This is the scheme of WebKit
/// and Servo.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Outcome {
    Matched,
    /// Try an earlier sibling or a further ancestor of the current candidate.
    RestartFromSibling,
    /// Only a further ancestor at the nearest descendant combinator can help.
    RestartFromDescendant,
    /// No candidate anywhere can match.
    Global,
}

/// Matches `parts` right to left with `id` as the subject of the last part.
fn match_from(tree: &Tree, id: usize, parts: &[(Combinator, Compound)]) -> Outcome {
    let Some(((comb, last), rest)) = parts.split_last() else {
        return Outcome::Matched;
    };
    if !compound_matches(tree, id, last) {
        return Outcome::RestartFromSibling;
    }
    if rest.is_empty() {
        return Outcome::Matched;
    }
    let sibling = matches!(comb, Combinator::Adjacent | Combinator::Sibling);
    let step = |c: usize| {
        if sibling {
            tree.prev.get(c).copied().flatten()
        } else {
            tree.dom.nodes.get(c).and_then(|n| n.parent)
        }
    };
    let mut candidate = step(id);
    while let Some(c) = candidate {
        let r = match_from(tree, c, rest);
        match (r, comb) {
            (Outcome::Matched | Outcome::Global, _) | (_, Combinator::Adjacent) => return r,
            (_, Combinator::Child) => return Outcome::RestartFromDescendant,
            (Outcome::RestartFromDescendant, Combinator::Sibling) => return r,
            _ => {}
        }
        candidate = step(c);
    }
    if sibling {
        Outcome::RestartFromDescendant
    } else {
        Outcome::Global
    }
}

/// The DOM with each element's element siblings indexed, for sibling
/// combinators and structural pseudo-classes.
struct Tree<'a> {
    dom: &'a Dom,
    prev: Vec<Option<usize>>,
    next: Vec<Option<usize>>,
    /// 1-based position among the parent's element children.
    pos: Vec<usize>,
    /// Number of the parent's element children.
    count: Vec<usize>,
}

impl<'a> Tree<'a> {
    fn new(dom: &'a Dom) -> Self {
        let n = dom.nodes.len();
        let mut t = Tree {
            dom,
            prev: vec![None; n],
            next: vec![None; n],
            pos: vec![0; n],
            count: vec![0; n],
        };
        for node in &dom.nodes {
            let kids: Vec<usize> = node
                .children
                .iter()
                .copied()
                .filter(|&c| dom.element(c).is_some())
                .collect();
            for (i, &c) in kids.iter().enumerate() {
                let prev = i.checked_sub(1).and_then(|j| kids.get(j)).copied();
                if let (Some(p), Some(x), Some(pos), Some(count)) = (
                    t.prev.get_mut(c),
                    t.next.get_mut(c),
                    t.pos.get_mut(c),
                    t.count.get_mut(c),
                ) {
                    (*p, *x, *pos, *count) = (prev, kids.get(i + 1).copied(), i + 1, kids.len());
                }
            }
        }
        t
    }

    /// Element siblings before (`forward` false) or after `id`, nearest first.
    fn walk(&self, id: usize, forward: bool) -> impl Iterator<Item = usize> + '_ {
        let links = if forward { &self.next } else { &self.prev };
        std::iter::successors(links.get(id).copied().flatten(), move |&s| {
            links.get(s).copied().flatten()
        })
    }
}

fn compound_matches(tree: &Tree, id: usize, k: &Compound) -> bool {
    let Some(el) = tree.dom.element(id) else {
        return false;
    };
    k.tag.as_ref().is_none_or(|t| *t == el.tag)
        && k.id.as_ref().is_none_or(|id| el.attr("id") == Some(id))
        && (k.classes.is_empty() || {
            let have = el.attr("class").unwrap_or("");
            k.classes
                .iter()
                .all(|c| have.split_ascii_whitespace().any(|h| h == c))
        })
        && k.attrs.iter().all(|a| attr_matches(el, a))
        && k.pseudos.iter().all(|p| pseudo_matches(tree, id, el, p))
}

fn attr_matches(el: &Element, a: &AttrSel) -> bool {
    let Some(v) = el.attr(&a.name) else {
        return false;
    };
    let want = a.value.as_str();
    match a.op {
        AttrOp::Exists => true,
        AttrOp::Equals => v == want,
        AttrOp::Word => v.split_ascii_whitespace().any(|w| w == want),
        // An empty value never matches these three (Selectors §6.3.2).
        AttrOp::Prefix => !want.is_empty() && v.starts_with(want),
        AttrOp::Suffix => !want.is_empty() && v.ends_with(want),
        AttrOp::Contains => !want.is_empty() && v.contains(want),
        AttrOp::Dash => v == want || v.strip_prefix(want).is_some_and(|r| r.starts_with('-')),
    }
}

fn pseudo_matches(tree: &Tree, id: usize, el: &Element, p: &Pseudo) -> bool {
    let dom = tree.dom;
    let same_type = |c: &usize| dom.element(*c).is_some_and(|e| e.tag == el.tag);
    let pos = tree.pos.get(id).copied().unwrap_or(1);
    let count = tree.count.get(id).copied().unwrap_or(1);
    match p {
        Pseudo::Nth {
            a,
            b,
            of_type,
            last,
        } => {
            // ponytail: -of-type walks the siblings, O(n) per element; index per tag if long lists use it
            let others = match (of_type, last) {
                (false, false) => pos.saturating_sub(1),
                (false, true) => count.saturating_sub(pos),
                (true, _) => tree.walk(id, *last).filter(same_type).count(),
            };
            // 1-based position; is it a*n + b for some n >= 0?
            let (pos, a, b) = (others as i64 + 1, i64::from(*a), i64::from(*b));
            if a == 0 {
                pos == b
            } else {
                (pos - b) % a == 0 && (pos - b) / a >= 0
            }
        }
        Pseudo::Only { of_type: false } => count == 1,
        Pseudo::Only { of_type: true } => {
            !tree.walk(id, false).any(|c| same_type(&c)) && !tree.walk(id, true).any(|c| same_type(&c))
        }
        Pseudo::Root => id == html::HTML,
        Pseudo::Empty => dom.nodes.get(id).is_some_and(|n| {
            n.children.iter().all(
                |&c| matches!(dom.nodes.get(c).map(|n| &n.data), Some(NodeData::Text(t)) if t.is_empty()),
            )
        }),
        Pseudo::Link => matches!(el.tag.as_str(), "a" | "area") && el.attr("href").is_some(),
        Pseudo::Never | Pseudo::Element(_) => false,
        Pseudo::Not(inner) => !compound_matches(tree, id, inner),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Style of the first element with `id` attribute `target`.
    fn style_of(src: &str, target: &str) -> Style {
        let dom = html::parse(src);
        let styled = cascade(&dom, &|_| None);
        let id = (0..dom.nodes.len())
            .find(|&i| dom.element(i).and_then(|e| e.attr("id")) == Some(target))
            .unwrap();
        styled.styles[id].clone()
    }

    #[test]
    fn link_stylesheets_load_in_document_order() {
        let load = |href: &str| match href {
            "a.css" => Some(b"\xef\xbb\xbfp { color: red } #y { color: lime }".to_vec()),
            "screen.css" => Some(b"p { color: lime }".to_vec()),
            _ => None,
        };
        let dom = html::parse(
            "<link rel=stylesheet href=a.css><style>p { color: blue }</style>
             <link rel='alternate STYLESHEET' href=a.css media=print>
             <link rel=stylesheet href=screen.css media=screen>
             <link rel=icon href=a.css><link rel=stylesheet href=missing.css>
             <p id=x><p id=y>",
        );
        let styled = cascade(&dom, &load);
        let color = |target| {
            let id = (0..dom.nodes.len())
                .find(|&i| dom.element(i).and_then(|e| e.attr("id")) == Some(target))
                .unwrap();
            styled.styles[id].color
        };
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        assert_eq!(color("x"), red);
        assert_eq!(
            color("y"),
            Color {
                r: 0,
                g: 255,
                b: 0,
                a: 255
            }
        );
    }

    /// Matches `sel` against every element of `src`: exactly those marked
    /// `data-match` must match.
    fn check(sel: &str, src: &str) {
        let dom = html::parse(src);
        let tree = Tree::new(&dom);
        let selector = css::parse_selector(sel).unwrap_or_else(|| panic!("{sel:?} parses"));
        for id in 0..dom.nodes.len() {
            if let Some(el) = dom.element(id) {
                let want = el.attr("data-match").is_some();
                assert_eq!(
                    matches(&tree, id, &selector),
                    want,
                    "{sel:?} on <{} {:?}>",
                    el.tag,
                    el.attrs
                );
            }
        }
    }

    #[test]
    fn selector_matching() {
        let cases = [
            // Combinators
            (
                "h2 + p",
                "<h2></h2><p data-match></p><p></p>
                 <div><h2></h2> text <p data-match></p></div><h2></h2><i></i><p></p>",
            ),
            (
                "h2 ~ p",
                "<p></p><h2></h2><i></i><p data-match></p><div><p></p></div><p data-match></p>",
            ),
            (
                "li + li > b",
                "<ul><li><b></b></li><li><b data-match></b><i><b></b></i></li></ul>",
            ),
            ("head + body", "<body data-match>"),
            // Attributes
            (
                "[title]",
                "<i title data-match></i><i title='' data-match></i><i></i>",
            ),
            ("[data-x='']", "<i data-x data-match></i><i data-x=y></i>"),
            (
                "[lang|=ru]",
                "<i lang=ru data-match></i><i lang=ru-RU data-match></i><i lang=rus></i>",
            ),
            (
                "[class~=b]",
                "<i class='a b c' data-match></i><i class=ab></i>",
            ),
            (
                "a[href^='http'][href$=\".pdf\"]",
                "<a href='https://x/a.pdf' data-match></a><a href='/a.pdf'></a><a href='http://x'></a>",
            ),
            (
                "[href*=xam]",
                "<a href='example' data-match></a><a href='ex'></a>",
            ),
            ("[data-x^='']", "<i data-x></i><i data-x=y></i>"),
            // Structural pseudo-classes; text and comments are not elements.
            (
                "body :first-child",
                "<div data-match>text<p data-match></p><!-- c --><p></p></div>",
            ),
            (
                "body :last-child",
                "<div data-match><p></p><p data-match></p> text </div>",
            ),
            (
                "div :only-child",
                "<div><p><b data-match></b></p><p></p></div>",
            ),
            (
                "div > :nth-child(2n+1)",
                "<div><p data-match></p><p></p><i data-match></i><p></p><p data-match></p></div>",
            ),
            (
                "div > :nth-child(-n + 2)",
                "<div><p data-match></p><p data-match></p><p></p></div>",
            ),
            (
                "div > :nth-child(even)",
                "<div><p></p><p data-match></p><p></p><p data-match></p></div>",
            ),
            (
                "div > :nth-last-child(2)",
                "<div><p></p><p data-match></p><p></p></div>",
            ),
            (
                "div > p:nth-of-type(2)",
                "<div><i></i><p></p><i></i><p data-match></p><p></p></div>",
            ),
            (
                "div > p:last-of-type",
                "<div><p></p><p data-match></p><i></i></div>",
            ),
            (
                "div > p:only-of-type",
                "<div><i></i><p data-match></p><i></i></div><div><p></p><p></p></div>",
            ),
            ("body:nth-child(2)", "<body data-match>"),
            (":root", "<html data-match>"),
            (
                "i:empty",
                "<i data-match></i><i> </i><i><b></b></i><i data-match><!-- c --></i>",
            ),
            // Links and interaction states
            ("a:link", "<a href=x data-match></a><a></a>"),
            (":any-link", "<a href data-match></a>"),
            ("a:hover, a:visited", "<a href=x></a>"),
            // Negation and compounds
            ("p:not(.x)", "<p data-match></p><p class=x></p><i></i>"),
            ("div > :not(p)", "<div><p></p><i data-match></i></div>"),
            (".a.b", "<i class='b a' data-match></i><i class=a></i>"),
            (
                "i#x.y",
                "<i id=x class=y data-match></i><i id=x></i><b id=x class=y></b>",
            ),
        ];
        for (sel, src) in cases {
            for one in sel.split(", ") {
                check(one, src);
            }
        }
    }

    #[test]
    fn combinators_backtrack() {
        let src = "<style>.a > .b .c, h1 + p ~ i, ul > li + li > em { color: red }</style>
            <div class=a><div class=x><div class=b><span id=no1 class=c>x</span></div></div></div>
            <div class=a><div class=b><div class=b><span id=yes1 class=c>x</span></div></div></div>
            <div><h1>h</h1><p>p</p><b>b</b><i id=yes2>i</i></div>
            <div><h1>h</h1><b>b</b><p>p</p><i id=no2>i</i></div>
            <ul><li><em id=no3>1</em></li><li><em id=yes3>2</em></li></ul>";
        let red = |id| style_of(src, id).color.r == 255;
        assert!(red("yes1") && red("yes2") && red("yes3"));
        for id in ["no1", "no2", "no3"] {
            assert!(!red(id), "{id}");
        }
    }

    #[test]
    fn counters() {
        let src = r#"<style>
          body { counter-reset: h2 }
          h2 { counter-increment: h2; counter-reset: h3 }
          h2::before { content: counter(h2, upper-roman) ". " }
          h3::before { counter-increment: h3; content: counter(h2) "." counter(h3) " " }
          ol { counter-reset: item } li { counter-increment: item }
          li::after { content: " [" counters(item, ".") "]" }
          .skip { display: none }
          p::after { content: counter(nothing, lower-alpha) }
        </style>
        <h2>A</h2><h3>a</h3><h3 class=skip>x</h3><h3>b</h3>
        <h2>B</h2><h3>c</h3>
        <ol><li>1<ol><li>1.1</li><li>1.2</li></ol></li><li>2</li></ol><p></p>"#;
        let mut dom = html::parse(src);
        let mut styled = cascade(&dom, &|_| None);
        insert_pseudos(&mut dom, &mut styled, &Default::default());
        let texts: Vec<&str> = dom
            .nodes
            .iter()
            .filter(|n| {
                n.parent
                    .and_then(|p| dom.element(p))
                    .is_some_and(|e| e.tag.starts_with("::"))
            })
            .filter_map(|n| match &n.data {
                NodeData::Text(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            texts,
            // The outer item's ::after follows the inner list, still in its
            // scope; alphabetic 0 falls back to decimal.
            [
                "I. ", "1.1 ", "1.2 ", "II. ", "2.1 ", " [1.1]", " [1.2]", " [1.2]", " [2]", "0"
            ]
        );
    }

    #[test]
    fn custom_properties() {
        let src = r#"<style>
            :root { --brand: #ff0000; --pad: 4pt; --gap: var(--pad); --x: var(--y); --y: var(--x) }
            #d { color: var(--brand); padding: var(--gap) var(--none, 2pt);
                 border: 1pt solid var(--brand); margin-top: var(--missing) }
            #s { --brand: #0000ff; color: var(--brand) }
            #c { color: var(--x); margin-left: calc(var(--pad) * 2 + 1pt) }
            </style><div id=d><span id=s>a</span><i id=c>b</i></div>"#;
        let d = style_of(src, "d");
        assert_eq!((d.color.r, d.color.b), (255, 0));
        assert_eq!(
            d.padding,
            [Size::Pt(4.0), Size::Pt(2.0), Size::Pt(4.0), Size::Pt(2.0)]
        );
        assert_eq!(d.border_style, [BorderStyle::Solid; 4]);
        assert_eq!(d.border_color[0].map(|c| c.r), Some(255));
        // A missing variable without fallback drops the declaration.
        assert_eq!(d.margin[0], Size::Pt(0.0));
        // Redefined below: inherited by descendants of the redefinition only.
        assert_eq!(style_of(src, "s").color.b, 255);
        // A cycle is invalid: the color is inherited.
        assert_eq!(style_of(src, "c").color.r, 255);
        assert_eq!(style_of(src, "c").margin[3], Size::Pt(9.0));
    }

    #[test]
    fn presentational_attributes() {
        let src = r#"<style>.styled td { padding: 9px }</style>
            <table id=t border=2 cellpadding="4" cellspacing=0 width="80%" align=center bgcolor=ffeeee>
            <tr valign=top><td id=c align=right width=50 nowrap>1</td><td id=d bgcolor="red; display: none">2</td></tr></table>
            <table class=styled><tr><td id=s>3</td></tr></table>
            <table border><tr><td id=b>4</td></tr></table>
            <p align=center id=p>x</p><div bgcolor=red id=v>y</div>"#;
        let t = style_of(src, "t");
        assert_eq!(t.border_width, [1.5; 4]);
        assert_eq!(t.border_spacing, (0.0, 0.0));
        assert_eq!(t.width, Size::Percent(80.0));
        assert_eq!((t.margin[1], t.margin[3]), (Size::Auto, Size::Auto));
        assert_eq!(t.background.map(|c| (c.r, c.g, c.b)), Some((255, 238, 238)));
        let c = style_of(src, "c");
        assert_eq!(c.padding, [Size::Pt(3.0); 4]);
        assert_eq!(c.border_width, [0.75; 4]);
        assert_eq!(c.text_align, TextAlign::Right);
        assert_eq!(c.vertical_align, VerticalAlign::Top);
        assert_eq!(c.width, Size::Pt(37.5));
        assert_eq!(c.white_space, WhiteSpace::NoWrap);
        // A value with a semicolon is dropped, not split into declarations.
        let d = style_of(src, "d");
        assert_eq!((d.background, d.display), (None, Display::TableCell));
        // Author rules beat the hints.
        assert_eq!(style_of(src, "s").padding, [Size::Pt(6.75); 4]);
        // `border` without a number is 1px and gives cells a border too.
        assert_eq!(style_of(src, "b").border_width, [0.75; 4]);
        assert_eq!(style_of(src, "p").text_align, TextAlign::Center);
        // bgcolor is not a hint on a div.
        assert_eq!(style_of(src, "v").background, None);
    }

    #[test]
    fn specificity_importance_and_order() {
        let css = "<style>
            p { color: red }
            .a { color: green }
            #x { color: blue }
            div > p { color: yellow }
            .c { color: black !important }
            .b { color: white !important }
        </style>";
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let blue = Color {
            r: 0,
            g: 0,
            b: 255,
            a: 255,
        };
        assert_eq!(style_of(&format!("{css}<p class=a id=x>"), "x").color, blue);
        assert_eq!(
            style_of(&format!("{css}<p class='a b' id=x>"), "x").color.r,
            255
        );
        assert_eq!(
            style_of(&format!("{css}<p class=c id=x style='color: red'>"), "x").color,
            Color::BLACK
        );
        assert_eq!(
            style_of(
                &format!("{css}<p class=c id=x style='color: red !important'>"),
                "x"
            )
            .color,
            red
        );
    }

    #[test]
    fn combinators() {
        let css = "<style>div span { width: 1pt } div > b { width: 2pt } .a .b > i { width: 3pt }</style>";
        let w = |body: &str, id: &str| style_of(&format!("{css}{body}"), id).width;
        assert_eq!(w("<div><p><span id=t>", "t"), Size::Pt(1.0));
        assert_eq!(w("<span id=t>", "t"), Size::Auto);
        assert_eq!(w("<div><b id=t>", "t"), Size::Pt(2.0));
        assert_eq!(w("<div><p><b id=t>", "t"), Size::Auto);
        assert_eq!(
            w("<p class=a><span><span class=b><i id=t>", "t"),
            Size::Pt(3.0)
        );
        assert_eq!(
            w("<p class=a><span class=b><span><i id=t>", "t"),
            Size::Auto
        );
    }

    #[test]
    fn inheritance_and_units() {
        let src = "<html><style>
            html { font-size: 10pt }
            div { font-size: 2em; margin: 1em 2rem; color: navy; line-height: 1.5; border-top: 2px solid }
            p { font-size: 50%; line-height: 150%; border-bottom-width: 3pt }
        </style><div id=d><p id=p>";
        let d = style_of(src, "d");
        assert_eq!(d.font_size, 20.0);
        assert_eq!(
            d.margin,
            [
                Size::Pt(20.0),
                Size::Pt(20.0),
                Size::Pt(20.0),
                Size::Pt(20.0)
            ]
        );
        assert_eq!(d.border_width, [1.5, 0.0, 0.0, 0.0]);
        assert_eq!(d.border_color[0], None);
        let p = style_of(src, "p");
        assert_eq!(p.font_size, 10.0);
        assert_eq!(p.color, d.color);
        // UA `p { margin: 1em 0 }`, not the div's margins.
        assert_eq!(
            p.margin,
            [Size::Pt(10.0), Size::Pt(0.0), Size::Pt(10.0), Size::Pt(0.0)]
        );
        assert_eq!(p.line_height, LineHeight::Len(Length::Pt(15.0)));
        // Width without a style draws nothing.
        assert_eq!(p.border_width, [0.0; 4]);
        let src = "<style>div { line-height: 1.5; font-size: 10pt } p { font-size: 20pt }</style><div><p id=p>";
        assert_eq!(style_of(src, "p").line_height, LineHeight::Factor(1.5));
    }

    #[test]
    fn user_agent_defaults() {
        let src = "<html><head><title id=t>x</title></head><body id=b><h1 id=h>T</h1><table><tr><td id=c>";
        assert_eq!(style_of(src, "t").display, Display::None);
        assert_eq!(style_of(src, "b").margin, [Size::Pt(6.0); 4]);
        let h = style_of(src, "h");
        assert_eq!(
            (h.display, h.font_size, h.font_weight),
            (Display::Block, 24.0, 700)
        );
        assert_eq!(style_of(src, "c").display, Display::TableCell);
    }

    #[test]
    fn explicit_inherit() {
        let src = "<style>div { margin-left: 5pt; color: red } p { margin: inherit; color: inherit; font: inherit }</style><div><p id=p>";
        let p = style_of(src, "p");
        assert_eq!(p.margin[3], Size::Pt(5.0));
        assert_eq!(p.margin[0], Size::Pt(0.0));
        assert_eq!(p.color.r, 255);
    }

    #[test]
    fn page_rule() {
        let dom = html::parse(
            "<style>@page { size: A4 landscape; margin: 2cm 1in } @page :first { size: A5 }</style>",
        );
        let page = cascade(&dom, &|_| None).page;
        assert_eq!(page.size, Some((841.89, 595.28)));
        assert_eq!(page.margin[0], Some(Length::Pt(72.0 * 2.0 / 2.54)));
        assert_eq!(page.margin[1], Some(Length::Pt(72.0)));
    }
}

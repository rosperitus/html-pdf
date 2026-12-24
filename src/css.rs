//! CSS syntax: style sheets, selectors and declarations with typed values.
//!
//! Follows CSS 2.1 error recovery: a rule with an unsupported selector is
//! dropped, a declaration with an unsupported value is ignored. Shorthands are
//! expanded to longhands here, so the cascade only sees longhands.

use std::iter::Peekable;
use std::rc::Rc;
use std::str::Chars;

#[derive(Default)]
pub struct Sheet {
    pub rules: Vec<Rule>,
    pub page: PageRule,
    pub font_faces: Vec<FontFace>,
}

/// An `@font-face` rule: the family it names and where its file is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFace {
    /// Lowercase.
    pub family: String,
    /// `url()` sources in order, as written.
    pub src: Vec<String>,
    pub weight: Option<u16>,
    pub italic: Option<bool>,
}

pub struct Rule {
    pub selectors: Vec<Selector>,
    /// Declaration and its `!important` flag.
    pub decls: Vec<(Decl, bool)>,
}

/// Declarations from plain `@page` rules; later rules override earlier ones.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct PageRule {
    /// Width and height in points.
    pub size: Option<(f32, f32)>,
    pub margin: [Option<Length>; 4],
    /// Headers and footers from `@top-left` .. `@bottom-right`.
    pub boxes: Vec<MarginBox>,
    /// `@page :first`, `:left` and `:right` rules, over this one on the
    /// pages they select; their sizes are ignored.
    pub selected: Vec<(PageSide, PageRule)>,
    /// `@page name` rules, for elements with `page: name`, lowercased.
    pub named: Vec<(String, PageRule)>,
}

/// Pages an `@page` pseudo-class selects; the first page is a right page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSide {
    First,
    Left,
    Right,
}

impl PageRule {
    /// The rule for pages named `name`: this one with the `@page name`
    /// rules over it. Their own `:first`, `:left` and `:right` stay.
    /// ponytail: `@page name:first` is ignored, and `:first`, `:left` and
    /// `:right` override a named rule, though CSS ranks the name higher
    pub fn named(&self, name: Option<&str>) -> PageRule {
        let mut out = PageRule {
            named: Vec::new(),
            ..self.clone()
        };
        for (_, rule) in self.named.iter().filter(|(n, _)| Some(n.as_str()) == name) {
            out.size = rule.size.or(out.size);
            for (slot, m) in out.margin.iter_mut().zip(rule.margin) {
                *slot = m.or(*slot);
            }
            for b in &rule.boxes {
                out.boxes.retain(|o| o.at != b.at);
                out.boxes.push(b.clone());
            }
        }
        out
    }

    /// The rules that apply to page `index` (from 0), weakest first.
    pub fn layers(&self, index: usize) -> impl Iterator<Item = &PageRule> {
        let side = if index.is_multiple_of(2) {
            PageSide::Right
        } else {
            PageSide::Left
        };
        let pick = move |want: PageSide| {
            self.selected
                .iter()
                .filter(move |(s, _)| *s == want)
                .map(|(_, r)| r)
        };
        std::iter::once(self)
            .chain(pick(side))
            .chain(pick(PageSide::First).filter(move |_| index == 0))
    }
}

/// Positions of the supported page-margin boxes (CSS Paged Media §4.2).
pub const MARGIN_BOXES: [&str; 6] = [
    "top-left",
    "top-center",
    "top-right",
    "bottom-left",
    "bottom-center",
    "bottom-right",
];

#[derive(Clone, Debug, PartialEq)]
pub struct MarginBox {
    /// Index into [`MARGIN_BOXES`].
    pub at: usize,
    pub content: Vec<Content>,
    pub decls: Vec<(Decl, bool)>,
}

/// A `background-image`.
#[derive(Clone, Debug, PartialEq)]
pub enum BgImage {
    Url(String),
    /// `linear-gradient()`: its direction and color stops, positions where given.
    Linear {
        dir: GradientDir,
        stops: Vec<(Color, Option<Length>)>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GradientDir {
    /// Degrees clockwise from up.
    Angle(f32),
    /// `to right top` and the like: -1 or 1 across and down.
    Corner(f32, f32),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BgSize {
    /// Width and height; `Auto` for the image's own (or its ratio).
    Fixed(Length, Length),
    Cover,
    Contain,
}

/// `text-shadow` offsets across and down, with their colors.
pub type TextShadows = Rc<[([Length; 2], Option<Color>)]>;

/// `string-set` names with the `content` they take.
pub type StringSets = Rc<[(String, Vec<Content>)]>;

/// A piece of a `content` value.
#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(String),
    /// `attr(name)`: the element's attribute, in `::before` and `::after`.
    Attr(String),
    /// `counter(name, style)`, or with `separator`, `counters(name, separator, style)`.
    Counter {
        name: String,
        style: ListStyle,
        separator: Option<String>,
    },
    /// `counter(page)`
    Page,
    /// `counter(pages)`
    Pages,
    /// `target-counter(attr(name), page, style)`: the page of the element
    /// the attribute points to (`#id`).
    TargetPage {
        attr: String,
        style: ListStyle,
    },
    /// `leader(".")`: the pattern repeated over the rest of the line.
    Leader(String),
    /// `content()` in `string-set`: the element's text.
    Own,
    /// `string(name)` in margin boxes; `last` for `string(name, last)`.
    Named {
        name: String,
        last: bool,
    },
}

pub struct Selector {
    /// Compounds left to right, each with the combinator that joins it to the previous one.
    pub parts: Vec<(Combinator, Compound)>,
    pub specificity: u32,
    /// `::before` or `::after`: the rule styles that box of the element.
    pub element: Option<PseudoElement>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PseudoElement {
    Before,
    After,
    Marker,
    FirstLetter,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combinator {
    Descendant,
    Child,
    /// `+`
    Adjacent,
    /// `~`
    Sibling,
}

#[derive(Default, Debug, PartialEq)]
pub struct Compound {
    pub tag: Option<String>,
    pub id: Option<String>,
    pub classes: Vec<String>,
    pub attrs: Vec<AttrSel>,
    pub pseudos: Vec<Pseudo>,
}

/// `[name op "value"]`
#[derive(Debug, PartialEq)]
pub struct AttrSel {
    pub name: String,
    pub op: AttrOp,
    pub value: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttrOp {
    /// `[a]`
    Exists,
    /// `=`
    Equals,
    /// `~=`: one of the whitespace-separated words
    Word,
    /// `^=`
    Prefix,
    /// `$=`
    Suffix,
    /// `*=`
    Contains,
    /// `|=`: the value or the value followed by `-`
    Dash,
}

#[derive(Debug, PartialEq)]
pub enum Pseudo {
    /// `:nth-child(an+b)` and its `-last-` and `-of-type` forms; `:first-child` is `0n+1`.
    Nth {
        a: i32,
        b: i32,
        of_type: bool,
        last: bool,
    },
    Only {
        of_type: bool,
    },
    Root,
    Empty,
    /// `:link`, `:any-link`: an `<a href>`.
    Link,
    /// `:hover` and other interaction states.
    Never,
    Not(Box<Compound>),
    /// `::before` / `::after` while parsing; moved to [`Selector::element`].
    Element(PseudoElement),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    Pt(f32),
    Em(f32),
    Rem(f32),
    Percent(f32),
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const BLACK: Color = Color::rgb(0);

    const fn rgb(v: u32) -> Color {
        let [_, r, g, b] = v.to_be_bytes();
        Color { r, g, b, a: 255 }
    }
}

/// `border-style`; the 3D and double styles draw solid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorderStyle {
    None,
    Solid,
    Dashed,
    Dotted,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Position {
    #[default]
    Static,
    Relative,
    Absolute,
    /// Repeated on every page, placed in the page area.
    Fixed,
}

/// `hyphens`: where words may break with a hyphen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Hyphens {
    None,
    /// Only at soft hyphens (`&shy;`).
    #[default]
    Manual,
    /// At soft hyphens, or by the Russian and English rules.
    Auto,
}

/// `float`, and the sides `clear` clears.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    None,
    Left,
    Right,
    Both,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Display {
    Inline,
    Flex,
    Grid,
    Block,
    InlineBlock,
    ListItem,
    Table,
    TableRowGroup,
    TableHeaderGroup,
    TableFooterGroup,
    TableRow,
    TableCell,
    TableCaption,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextTransform {
    #[default]
    None,
    Uppercase,
    Lowercase,
    Capitalize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAlign {
    /// The start side of the line: left, or right in right-to-left text.
    Start,
    End,
    Left,
    Right,
    Center,
    Justify,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhiteSpace {
    Normal,
    NoWrap,
    Pre,
    PreWrap,
    PreLine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Break {
    Auto,
    Page,
    Avoid,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Top,
    Middle,
    Bottom,
    /// Baseline lowered or raised for subscripts and superscripts.
    Sub,
    Super,
    /// Baseline raised by a length; computed styles hold points.
    Shift(Length),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListStyle {
    None,
    Disc,
    Circle,
    Square,
    Decimal,
    LowerAlpha,
    UpperAlpha,
    LowerRoman,
    UpperRoman,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontWeight {
    Abs(u16),
    Bolder,
    Lighter,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LineHeight {
    Normal,
    /// Multiple of the element's font size; inherited as a factor.
    Factor(f32),
    Len(Length),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Decoration {
    pub underline: bool,
    pub line_through: bool,
    pub overline: bool,
    /// `text-decoration-style`; wavy draws solid.
    pub style: DecorationStyle,
    /// `text-decoration-color`; the text color when `None`.
    pub color: Option<Color>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DecorationStyle {
    #[default]
    Solid,
    Double,
    Dotted,
    Dashed,
}

/// A longhand declaration. Sides are indexed top, right, bottom, left.
/// One `outline` longhand.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OutlinePart {
    Width(Length),
    Style(BorderStyle),
    /// `None` is currentcolor.
    Color(Option<Color>),
    Offset(Length),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Decl {
    Display(Display),
    Margin(usize, Length),
    Padding(usize, Length),
    BorderWidth(usize, Length),
    /// `true` when a border is drawn (any style but none/hidden).
    BorderStyle(usize, BorderStyle),
    /// `None` is `currentColor`.
    BorderColor(usize, Option<Color>),
    /// Corner radius: top-left, top-right, bottom-right, bottom-left.
    /// A corner's horizontal and vertical radius.
    BorderRadius(usize, [Length; 2]),
    Width(Length),
    Height(Length),
    /// `Both` never appears for `float`.
    Float(Side),
    Clear(Side),
    Position(Position),
    /// `top`, `right`, `bottom` or `left`, by side index.
    Inset(usize, Length),
    /// Min and max width and height; `Auto` is `auto` or `none`.
    MinWidth(Length),
    MaxWidth(Length),
    MinHeight(Length),
    MaxHeight(Length),
    Color(Color),
    Background(Color),
    /// Lowercase family names in preference order.
    FontFamily(Rc<[String]>),
    /// `Em` and `Percent` are relative to the parent's font size.
    FontSize(Length),
    FontWeight(FontWeight),
    Italic(bool),
    LineHeight(LineHeight),
    TextAlign(TextAlign),
    /// `direction: rtl`.
    Direction(bool),
    /// `unicode-bidi: bidi-override` or `isolate-override`.
    BidiOverride(bool),
    TextIndent(Length),
    TextTransform(TextTransform),
    /// Extra advance after each character; `Pt(0)` is `normal`.
    LetterSpacing(Length),
    WordSpacing(Length),
    /// `column-count` and `column-width`; `None` for `auto`.
    ColumnCount(Option<u32>),
    ColumnWidth(Option<Length>),
    /// One part of `column-rule`, as for `outline`.
    ColumnRule(OutlinePart),
    ZIndex(Option<i32>),
    /// `float: footnote`.
    Footnote(bool),
    /// `text-decoration-line`: underline, line-through, overline.
    DecorationLine([bool; 3]),
    DecorationStyle(DecorationStyle),
    DecorationColor(Option<Color>),
    /// `text-shadow`: offsets across and down, and colors.
    TextShadow(Option<TextShadows>),
    /// `list-style-position: inside`.
    ListInside(bool),
    BgImage(Option<Rc<BgImage>>),
    BgSize(BgSize),
    BgPosition([Length; 2]),
    /// Across, down.
    BgRepeat([bool; 2]),
    /// `overflow-wrap: anywhere` and the like: words may break anywhere
    /// when they do not fit; with `break-all` (true) inside lines too.
    WordBreak(Option<bool>),
    Decoration(Decoration),
    WhiteSpace(WhiteSpace),
    Hyphens(Hyphens),
    BreakBefore(Break),
    BreakAfter(Break),
    BreakInside(Break),
    Orphans(u32),
    Widows(u32),
    ListStyle(ListStyle),
    /// `true` for `border-box`.
    BorderBox(bool),
    VerticalAlign(VerticalAlign),
    /// `true` for `collapse`.
    BorderCollapse(bool),
    /// Horizontal and vertical.
    BorderSpacing(Length, Length),
    FlexDirection(FlexDirection),
    /// `true` for `wrap` and `wrap-reverse`.
    FlexWrap(bool),
    JustifyContent(Justify),
    AlignItems(Align),
    /// `None` is `auto`: the container's `align-items`.
    AlignSelf(Option<Align>),
    FlexGrow(f32),
    FlexShrink(f32),
    FlexBasis(Length),
    Order(i32),
    RowGap(Length),
    ColumnGap(Length),
    GridColumns(Rc<GridTemplate>),
    GridRows(Rc<GridTemplate>),
    GridRow(GridPlacement),
    /// `grid-template-areas`: the names of each row's cells.
    GridAreas(Option<GridAreas>),
    /// `grid-area` with a name.
    GridArea(Option<Rc<str>>),
    GridColumn(GridPlacement),
    /// `inherit` for the named longhand.
    Inherit(&'static str),
    /// `counter-reset` (0), `counter-set` (1) or `counter-increment` (2):
    /// counter names and values.
    Counters(u8, Vec<(String, i64)>),
    /// `display: flow-root` or an `overflow` other than `visible`: the box
    /// starts a block formatting context. Index 0 is display, 1 overflow.
    NewContext(usize, bool),
    /// `page`: the named page the element goes on; `None` is `auto`.
    Page(Option<Rc<str>>),
    /// `string-set`: names with the values they take.
    StringSet(StringSets),
    /// `text-overflow`: `ellipsis` (true) or `clip`.
    TextOverflow(bool),
    /// `opacity`, from 0 to 1.
    Opacity(f32),
    /// `outline` longhands.
    Outline(OutlinePart),
    /// `box-shadow`: offsets, blur, spread and color (`None` is currentcolor).
    BoxShadow(Option<([Length; 4], Option<Color>)>),
    /// `content`; `None` is `normal` or `none`: no `::before`/`::after` box.
    Content(Option<Rc<[Content]>>),
    /// A custom property `--name: value`.
    Custom(Rc<str>, Rc<str>),
    /// A property whose value uses `var()`: parsed once the variables of
    /// the element are known.
    Var(Rc<str>, Rc<str>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlexDirection {
    Row,
    RowReverse,
    Column,
    ColumnReverse,
}

impl FlexDirection {
    pub fn is_column(self) -> bool {
        matches!(self, FlexDirection::Column | FlexDirection::ColumnReverse)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Justify {
    Start,
    End,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

/// `align-items` / `align-self`; `baseline` aligns as `start`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Stretch,
    Start,
    End,
    Center,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TrackSize {
    /// `Length::Pt` or `Length::Percent` after the cascade.
    Len(Length),
    Fr(f32),
    Auto,
}

/// One grid column: `max` alone, or `minmax(min, max)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Track {
    pub min: Option<Length>,
    pub max: TrackSize,
}

/// `grid-template-columns`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GridTemplate {
    pub tracks: Vec<Track>,
    /// `repeat(auto-fill | auto-fit, ...)`: where it goes in `tracks` and one repetition.
    pub auto_repeat: Option<(usize, Vec<Track>)>,
}

/// Cell names, row by row; every row has as many.
pub type GridAreas = Rc<[Vec<String>]>;

/// `grid-column`: 1-based lines, negative from the end, or a span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPlacement {
    pub start: Option<i32>,
    pub end: Option<i32>,
    pub span: u32,
}

impl Default for GridPlacement {
    fn default() -> Self {
        GridPlacement {
            start: None,
            end: None,
            span: 1,
        }
    }
}

/// Every longhand the cascade knows, for expanding `inherit` on shorthands.
pub const LONGHANDS: &[&str] = &[
    "display",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-top-style",
    "border-right-style",
    "border-bottom-style",
    "border-left-style",
    "border-top-color",
    "border-right-color",
    "border-bottom-color",
    "border-left-color",
    "width",
    "height",
    "color",
    "background-color",
    "font-family",
    "font-size",
    "font-weight",
    "font-style",
    "line-height",
    "text-align",
    "text-indent",
    "text-decoration",
    "white-space",
    "break-before",
    "break-after",
    "break-inside",
    "orphans",
    "widows",
    "list-style-type",
    "box-sizing",
    "vertical-align",
    "border-collapse",
    "border-spacing",
];

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];
const MAX_NESTING: u32 = 8;

pub fn parse_sheet(src: &str, sheet: &mut Sheet) {
    parse_rules(&strip_comments(src), sheet, 0);
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        rest = rest[start + 2..]
            .find("*/")
            .map_or("", |end| &rest[start + 2 + end + 2..]);
    }
    out.push_str(rest);
    out
}

fn parse_rules(src: &str, sheet: &mut Sheet, depth: u32) {
    let mut rest = src;
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest
            .strip_prefix("<!--")
            .or_else(|| rest.strip_prefix("-->"))
        {
            rest = r;
            continue;
        }
        if rest.is_empty() {
            break;
        }
        let at = rest.starts_with('@');
        let Some(open) = find_top(rest, |c| c == '{' || (at && c == ';')) else {
            break;
        };
        let prelude = rest[..open].trim();
        if rest[open..].starts_with(';') {
            rest = &rest[open + 1..];
            continue;
        }
        let close = block_end(rest, open);
        let body = &rest[open + 1..close];
        rest = rest.get(close + 1..).unwrap_or("");

        if let Some(at) = prelude.strip_prefix('@') {
            let name_len = at.find(|c: char| !is_ident(c)).unwrap_or(at.len());
            let (name, cond) = at.split_at(name_len);
            match name.to_ascii_lowercase().as_str() {
                "font-face" => sheet.font_faces.extend(font_face(body)),
                "media" if depth < MAX_NESTING && media_matches(cond) => {
                    parse_rules(body, sheet, depth + 1)
                }
                "page" if cond.trim().is_empty() => parse_page(body, &mut sheet.page),
                // ponytail: :blank is ignored
                "page" if cond.trim().chars().all(is_ident) => {
                    let mut rule = PageRule::default();
                    parse_page(body, &mut rule);
                    let name = cond.trim().to_ascii_lowercase();
                    sheet.page.named.push((name, rule));
                }
                "page" => {
                    let side = match cond.trim().to_ascii_lowercase().as_str() {
                        ":first" => Some(PageSide::First),
                        ":left" => Some(PageSide::Left),
                        ":right" => Some(PageSide::Right),
                        _ => None,
                    };
                    if let Some(side) = side {
                        let mut rule = PageRule::default();
                        parse_page(body, &mut rule);
                        sheet.page.selected.push((side, rule));
                    }
                }
                _ => {}
            }
            continue;
        }
        let selectors: Option<Vec<_>> = split_top(prelude, |c| c == ',')
            .into_iter()
            .map(parse_selector)
            .collect();
        if let Some(selectors) = selectors {
            let mut decls = Vec::new();
            parse_decls(body, &mut decls);
            sheet.rules.push(Rule { selectors, decls });
        }
    }
}

/// ponytail: media features are not evaluated; only `print` queries may carry them
pub(crate) fn media_matches(query: &str) -> bool {
    let query = query.to_ascii_lowercase();
    query.trim().is_empty()
        || split_top(&query, |c| c == ',').iter().any(|q| {
            let mut words = q.split_whitespace().skip_while(|w| *w == "only");
            match words.next() {
                Some("print") => true,
                Some("all") => !q.contains('('),
                _ => false,
            }
        })
}

fn parse_page(body: &str, page: &mut PageRule) {
    // Pull out nested margin-box rules like `@top-center { ... }`.
    let mut flat = String::new();
    let mut rest = body;
    while let Some(at) = rest.find('@') {
        flat.push_str(&rest[..at]);
        let open = rest[at..].find('{').map_or(rest.len(), |o| at + o);
        let close = block_end(rest, open);
        let name = rest[at + 1..open].trim().to_ascii_lowercase();
        if let (Some(pos), Some(inner)) = (
            MARGIN_BOXES.iter().position(|b| *b == name),
            rest.get(open + 1..close),
        ) {
            let mut decls = Vec::new();
            parse_decls(inner, &mut decls);
            decls.retain(|(d, _)| !matches!(d, Decl::Content(_)));
            let content = split_top(inner, |c| c == ';')
                .into_iter()
                .filter_map(|d| d.split_once(':'))
                .rfind(|(n, _)| n.trim().eq_ignore_ascii_case("content"))
                .map(|(_, v)| content(v))
                .unwrap_or_default();
            page.boxes.retain(|b| b.at != pos);
            page.boxes.push(MarginBox {
                at: pos,
                content,
                decls,
            });
        }
        rest = rest.get(close + 1..).unwrap_or("");
    }
    flat.push_str(rest);

    for d in split_top(&flat, |c| c == ';') {
        let Some((name, value)) = d.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        if name == "size" {
            if let Some(size) = page_size(&value) {
                page.size = size;
            }
        } else if name == "margin" || name.starts_with("margin-") {
            for decl in expand(&name, &value).unwrap_or_default() {
                if let Decl::Margin(side, len) = decl
                    && let Some(slot) = page.margin.get_mut(side)
                {
                    *slot = Some(len);
                }
            }
        }
    }
}

/// Parses a `content` value: strings and `counter(page)` / `counter(pages)`.
/// Other tokens are skipped. `value` keeps its original case.
fn content(value: &str) -> Vec<Content> {
    let mut out = Vec::new();
    let mut chars = value.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' | '\'' => {
                let mut text = String::new();
                while let Some(ch) = chars.next() {
                    match ch {
                        ch if ch == c => break,
                        '\\' => {
                            // Hex escapes like \A or \2116, else the escaped character.
                            let mut hex = String::new();
                            while let Some(h) = chars
                                .peek()
                                .filter(|h| h.is_ascii_hexdigit() && hex.len() < 6)
                            {
                                hex.push(*h);
                                chars.next();
                            }
                            if hex.is_empty() {
                                text.extend(chars.next());
                            } else {
                                chars.next_if_eq(&' ');
                                let code =
                                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32);
                                // A newline has nowhere to go in a one-line box.
                                text.push(code.filter(|c| *c != '\n').unwrap_or(' '));
                            }
                        }
                        ch => text.push(ch),
                    }
                }
                out.push(Content::Text(text));
            }
            c if c.is_alphabetic() => {
                let mut word = c.to_string();
                while let Some(ch) = chars.next_if(|ch| is_ident(*ch)) {
                    word.push(ch);
                }
                let mut args = String::new();
                if chars.next_if_eq(&'(').is_some() {
                    let mut quote = None;
                    let mut depth = 0u32;
                    for ch in chars.by_ref() {
                        match (quote, ch) {
                            (None, ')') if depth == 0 => break,
                            (None, ')') => depth -= 1,
                            (None, '(') => depth += 1,
                            (None, '"' | '\'') => quote = Some(ch),
                            (Some(q), ch) if ch == q => quote = None,
                            _ => {}
                        }
                        args.push(ch);
                    }
                }
                let args: Vec<&str> = split_top(&args, |c| c == ',')
                    .into_iter()
                    .map(str::trim)
                    .collect();
                let name = args
                    .first()
                    .map(|n| n.to_ascii_lowercase())
                    .unwrap_or_default();
                let style = |i: usize| {
                    args.get(i).map_or(Some(ListStyle::Decimal), |s| {
                        list_style(&s.to_ascii_lowercase())
                    })
                };
                let unquote = |s: &str| {
                    let q = s.chars().next()?;
                    let inner = s.strip_prefix(['"', '\''])?.strip_suffix(q)?;
                    Some(inner.to_owned())
                };
                match (word.to_ascii_lowercase().as_str(), name.as_str()) {
                    ("counter", "page") => out.push(Content::Page),
                    ("counter", "pages") => out.push(Content::Pages),
                    ("counter", _) if !name.is_empty() => {
                        if let Some(style) = style(1) {
                            out.push(Content::Counter {
                                name,
                                style,
                                separator: None,
                            });
                        }
                    }
                    ("counters", _) if !name.is_empty() => {
                        if let (Some(sep), Some(style)) =
                            (args.get(1).and_then(|s| unquote(s)), style(2))
                        {
                            out.push(Content::Counter {
                                name,
                                style,
                                separator: Some(sep),
                            });
                        }
                    }
                    ("attr", _) if !name.is_empty() => out.push(Content::Attr(name)),
                    // ponytail: only the page counter of the target; target-text is unsupported
                    ("target-counter", _) => {
                        let attr = name
                            .strip_prefix("attr(")
                            .and_then(|a| a.strip_suffix(')'))
                            .map(|a| a.trim().to_owned());
                        let counter = args.get(1).map(|c| c.to_ascii_lowercase());
                        if let (Some(attr), Some("page"), Some(style)) =
                            (attr, counter.as_deref(), style(2))
                        {
                            out.push(Content::TargetPage { attr, style });
                        }
                    }
                    ("content", "" | "text") => out.push(Content::Own),
                    // ponytail: `start` and `first-except` act as `first`
                    ("string", _) if !name.is_empty() => out.push(Content::Named {
                        name,
                        last: args.get(1).is_some_and(|a| a.eq_ignore_ascii_case("last")),
                    }),
                    ("leader", _) => {
                        let pattern = match name.as_str() {
                            "dotted" => Some(". ".to_owned()),
                            "solid" => Some("_".to_owned()),
                            "space" => Some(" ".to_owned()),
                            _ => args.first().and_then(|s| unquote(s)),
                        };
                        if let Some(p) = pattern.filter(|p| !p.is_empty()) {
                            out.push(Content::Leader(p));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

/// `Some(None)` for `auto`.
fn page_size(value: &str) -> Option<Option<(f32, f32)>> {
    let mut size = None;
    let mut landscape = None;
    let mut lengths = Vec::new();
    for t in split_ws(value) {
        match t {
            "auto" => return Some(None),
            "portrait" => landscape = Some(false),
            "landscape" => landscape = Some(true),
            "a6" => size = Some((297.64, 419.53)),
            "a5" => size = Some((419.53, 595.28)),
            "a4" => size = Some((595.28, 841.89)),
            "a3" => size = Some((841.89, 1190.55)),
            "b5" => size = Some((498.9, 708.66)),
            "b4" => size = Some((708.66, 1000.63)),
            "jis-b5" => size = Some((515.91, 728.5)),
            "jis-b4" => size = Some((728.5, 1031.81)),
            "letter" => size = Some((612.0, 792.0)),
            "legal" => size = Some((612.0, 1008.0)),
            "ledger" => size = Some((792.0, 1224.0)),
            t => match length(t)? {
                Length::Pt(v) if v > 0.0 => lengths.push(v),
                _ => return None,
            },
        }
    }
    let (w, h) = match (size, lengths.as_slice()) {
        (Some(s), []) => s,
        (None, [side]) => (*side, *side),
        (None, [w, h]) => (*w, *h),
        (None, []) if landscape.is_some() => (595.28, 841.89),
        _ => return None,
    };
    Some(Some(match landscape {
        Some(true) => (w.max(h), w.min(h)),
        Some(false) => (w.min(h), w.max(h)),
        None => (w, h),
    }))
}

pub(crate) fn parse_selector(s: &str) -> Option<Selector> {
    let mut parts = Vec::new();
    let mut comb = Combinator::Descendant;
    let mut cur: Option<Compound> = None;
    let mut chars = s.trim().chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '>' | '+' | '~' | ' ' | '\t' | '\n' | '\r' | '\x0c' => {
                if let Some(k) = cur.take() {
                    parts.push((comb, k));
                    comb = Combinator::Descendant;
                }
                if !c.is_whitespace() {
                    if parts.is_empty() || comb != Combinator::Descendant {
                        return None;
                    }
                    comb = match c {
                        '>' => Combinator::Child,
                        '+' => Combinator::Adjacent,
                        _ => Combinator::Sibling,
                    };
                }
            }
            c => simple(c, &mut chars, cur.get_or_insert_default())?,
        }
    }
    match cur {
        Some(k) => parts.push((comb, k)),
        None if comb != Combinator::Descendant => return None,
        None => {}
    }
    if parts.is_empty() {
        return None;
    }
    // A pseudo-element may only end the selector.
    let is_element = |p: &Pseudo| matches!(p, Pseudo::Element(_));
    let last = parts.len() - 1;
    let mut element = None;
    for (i, (_, k)) in parts.iter_mut().enumerate() {
        if let Some(at) = k.pseudos.iter().position(is_element) {
            if i != last || at + 1 != k.pseudos.len() || element.is_some() {
                return None;
            }
            if let Some(Pseudo::Element(e)) = k.pseudos.pop() {
                element = Some(e);
            }
        }
        if k.pseudos.iter().any(is_element) {
            return None;
        }
    }
    let [ids, classes, tags] = parts
        .iter()
        .map(|(_, k)| specificity(k))
        .fold([0u32; 3], |a, b| [a[0] + b[0], a[1] + b[1], a[2] + b[2]]);
    let tags = tags + u32::from(element.is_some());
    let specificity = ids.min(255) << 16 | classes.min(255) << 8 | tags.min(255);
    Some(Selector {
        parts,
        specificity,
        element,
    })
}

/// Ids, classes (with attributes and pseudo-classes) and tags in one compound.
fn specificity(k: &Compound) -> [u32; 3] {
    let mut out = [
        u32::from(k.id.is_some()),
        (k.classes.len() + k.attrs.len()) as u32,
        u32::from(k.tag.is_some()),
    ];
    for p in &k.pseudos {
        match p {
            // `:not()` counts as its argument.
            Pseudo::Not(inner) => {
                let [a, b, c] = specificity(inner);
                out = [out[0] + a, out[1] + b, out[2] + c];
            }
            _ => out[1] += 1,
        }
    }
    out
}

/// Adds the simple selector starting with `c` to `k`; `None` if it is invalid
/// or one this engine does not support, which drops the rule.
fn simple(c: char, chars: &mut Peekable<Chars>, k: &mut Compound) -> Option<()> {
    match c {
        '*' => {}
        '.' | '#' => {
            let name = ident(chars);
            if name.is_empty() {
                return None;
            }
            if c == '.' {
                k.classes.push(name);
            } else {
                k.id = Some(name);
            }
        }
        '[' => k.attrs.push(attr_selector(chars)?),
        ':' => k.pseudos.push(pseudo(chars)?),
        c if is_ident(c) => {
            let mut name = c.to_string();
            name.push_str(&ident(chars));
            if *k != Compound::default() {
                return None;
            }
            k.tag = Some(name.to_ascii_lowercase());
        }
        _ => return None,
    }
    Some(())
}

/// The inside of `[...]`, after the `[`.
fn attr_selector(chars: &mut Peekable<Chars>) -> Option<AttrSel> {
    let mut inner = String::new();
    let mut quote = None;
    loop {
        let c = chars.next()?;
        match quote {
            Some(q) if c == q => quote = None,
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ']' => break,
            _ => {}
        }
        inner.push(c);
    }
    let inner = inner.trim();
    let Some(eq) = inner.find('=') else {
        let name = inner.to_ascii_lowercase();
        let valid = !name.is_empty() && name.chars().all(is_ident);
        return valid.then_some(AttrSel {
            name,
            op: AttrOp::Exists,
            value: String::new(),
        });
    };
    let (left, value) = (inner.get(..eq)?, inner.get(eq + 1..)?.trim());
    let (name, op) = match left.trim_end().char_indices().last()? {
        (i, '~') => (left.get(..i)?, AttrOp::Word),
        (i, '^') => (left.get(..i)?, AttrOp::Prefix),
        (i, '$') => (left.get(..i)?, AttrOp::Suffix),
        (i, '*') => (left.get(..i)?, AttrOp::Contains),
        (i, '|') => (left.get(..i)?, AttrOp::Dash),
        _ => (left, AttrOp::Equals),
    };
    let name = name.trim().to_ascii_lowercase();
    // ponytail: the ` i` / ` s` case flags are not supported and drop the rule
    let value = match value.chars().next()? {
        q @ ('"' | '\'') => value.strip_prefix(q)?.strip_suffix(q)?.to_owned(),
        _ if value.chars().all(is_ident) => value.to_owned(),
        _ => return None,
    };
    (!name.is_empty() && name.chars().all(is_ident)).then_some(AttrSel { name, op, value })
}

/// A pseudo-class after its `:`.
fn pseudo(chars: &mut Peekable<Chars>) -> Option<Pseudo> {
    let double = chars.next_if_eq(&':').is_some();
    let name = ident(chars).to_ascii_lowercase();
    match name.as_str() {
        "before" => return Some(Pseudo::Element(PseudoElement::Before)),
        "after" => return Some(Pseudo::Element(PseudoElement::After)),
        "marker" if double => return Some(Pseudo::Element(PseudoElement::Marker)),
        "first-letter" => return Some(Pseudo::Element(PseudoElement::FirstLetter)),
        // Other pseudo-elements generate nothing this engine draws.
        _ if double => return None,
        _ => {}
    }
    let arg = if chars.peek() == Some(&'(') {
        chars.next();
        let mut depth = 1;
        let mut arg = String::new();
        loop {
            let c = chars.next()?;
            depth += match c {
                '(' => 1,
                ')' => -1,
                _ => 0,
            };
            if depth == 0 {
                break;
            }
            arg.push(c);
        }
        Some(arg)
    } else {
        None
    };
    let nth = |of_type, last| {
        let (a, b) = nth(arg.as_deref()?)?;
        Some(Pseudo::Nth {
            a,
            b,
            of_type,
            last,
        })
    };
    let first = |of_type, last| Pseudo::Nth {
        a: 0,
        b: 1,
        of_type,
        last,
    };
    Some(match (name.as_str(), &arg) {
        ("nth-child", Some(_)) => nth(false, false)?,
        ("nth-last-child", Some(_)) => nth(false, true)?,
        ("nth-of-type", Some(_)) => nth(true, false)?,
        ("nth-last-of-type", Some(_)) => nth(true, true)?,
        ("not", Some(a)) => {
            let mut k = Compound::default();
            let mut inner = a.trim().chars().peekable();
            while let Some(c) = inner.next() {
                simple(c, &mut inner, &mut k)?;
            }
            if (k == Compound::default() && a.trim() != "*")
                || k.pseudos.iter().any(|p| matches!(p, Pseudo::Element(_)))
            {
                return None;
            }
            Pseudo::Not(Box::new(k))
        }
        (_, Some(_)) => return None,
        ("first-child", _) => first(false, false),
        ("last-child", _) => first(false, true),
        ("first-of-type", _) => first(true, false),
        ("last-of-type", _) => first(true, true),
        ("only-child", _) => Pseudo::Only { of_type: false },
        ("only-of-type", _) => Pseudo::Only { of_type: true },
        ("root", _) => Pseudo::Root,
        ("empty", _) => Pseudo::Empty,
        ("link" | "any-link", _) => Pseudo::Link,
        // Interaction states never hold on paper.
        (
            "hover" | "active" | "focus" | "focus-within" | "focus-visible" | "visited" | "target"
            | "checked" | "disabled" | "enabled",
            _,
        ) => Pseudo::Never,
        _ => return None,
    })
}

/// `an+b`, `odd`, `even` or an integer (Selectors Level 3 §6.6.5.2).
fn nth(arg: &str) -> Option<(i32, i32)> {
    let s: String = arg
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match s.as_str() {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    let int = |t: &str| t.parse::<i32>().ok();
    let Some((a, b)) = s.split_once('n') else {
        return Some((0, int(&s)?));
    };
    let a = match a {
        "" | "+" => 1,
        "-" => -1,
        a => int(a)?,
    };
    let b = match b {
        "" => 0,
        b if b.starts_with(['+', '-']) => int(b)?,
        _ => return None,
    };
    Some((a, b))
}

fn ident(chars: &mut Peekable<Chars>) -> String {
    let mut s = String::new();
    while let Some(&c) = chars.peek().filter(|c| is_ident(**c)) {
        s.push(c);
        chars.next();
    }
    s
}

fn is_ident(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '-' || c == '_' || !c.is_ascii()
}

/// Parses a declaration block (the inside of `{}` or a `style` attribute).
pub fn parse_decls(block: &str, out: &mut Vec<(Decl, bool)>) {
    for d in split_top(block, |c| c == ';') {
        let Some((name, value)) = d.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        if name == "content" || name == "string-set" {
            // Strings keep their case.
            let raw = value.trim();
            let (raw, important) = match raw.rfind('!') {
                Some(bang) if raw[bang + 1..].trim().eq_ignore_ascii_case("important") => {
                    (raw[..bang].trim_end(), true)
                }
                _ => (raw, false),
            };
            if name == "string-set" {
                let sets: Vec<(String, Vec<Content>)> = split_top(raw, |c| c == ',')
                    .into_iter()
                    .filter_map(|set| {
                        let set = set.trim();
                        let end = set.find(|c: char| !is_ident(c)).unwrap_or(set.len());
                        let name = set.get(..end)?.to_ascii_lowercase();
                        (!name.is_empty() && name != "none")
                            .then(|| (name, content(set.get(end..).unwrap_or_default())))
                    })
                    .collect();
                out.push((Decl::StringSet(Rc::from(sets)), important));
                continue;
            }
            let parsed = match raw.to_ascii_lowercase().as_str() {
                "normal" | "none" => None,
                _ => Some(Rc::from(content(raw))),
            };
            out.push((Decl::Content(parsed), important));
            continue;
        }
        let raw = value.trim();
        let mut value = raw.to_ascii_lowercase();
        // File names in url() keep their case; ASCII lowercasing keeps byte offsets.
        let mut from = 0;
        while let Some(at) = value
            .get(from..)
            .and_then(|v| v.find("url("))
            .map(|i| i + from)
        {
            let end = value[at..].find(')').map_or(value.len(), |e| at + e);
            if let Some(orig) = raw.get(at + 4..end) {
                value.replace_range(at + 4..end, orig);
            }
            from = end;
        }
        let mut important = false;
        if let Some(bang) = value.rfind('!')
            && value[bang + 1..].trim() == "important"
        {
            important = true;
            value.truncate(bang);
            value.truncate(value.trim_end().len());
        }
        if value.len() > MAX_VAR_LEN {
            continue;
        }
        if name.starts_with("--") {
            out.push((Decl::Custom(name.into(), value.into()), important));
        } else if value.contains("var(") {
            out.push((Decl::Var(name.into(), value.into()), important));
        } else if let Some(decls) = expand(&name, &value) {
            out.extend(decls.into_iter().map(|d| (d, important)));
        }
    }
}

/// Longest value, with variables substituted, that is still parsed.
const MAX_VAR_LEN: usize = 16 * 1024;

/// Parses `name: value` after `var()` substitution.
pub(crate) fn expand_var(name: &str, value: &str) -> Option<Vec<Decl>> {
    expand(name, value)
}

/// Replaces every `var(--name)` or `var(--name, fallback)` in `value` with
/// `lookup(name)` or the fallback. `None` when a variable is missing without
/// a fallback, or the result grows past the length limit.
pub(crate) fn substitute(value: &str, lookup: &dyn Fn(&str) -> Option<Rc<str>>) -> Option<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find("var(") {
        out.push_str(rest.get(..at)?);
        let inner_start = at + 4;
        // The matching parenthesis, for fallbacks that contain calls.
        let mut depth = 1;
        let mut close = None;
        for (i, c) in rest.get(inner_start..)?.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(inner_start + i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let close = close?;
        let inner = rest.get(inner_start..close)?;
        let (name, fallback) = match inner.split_once(',') {
            Some((n, f)) => (n.trim(), Some(f.trim())),
            None => (inner.trim(), None),
        };
        match lookup(name) {
            Some(v) => out.push_str(&v),
            None => out.push_str(&substitute(fallback?, lookup)?),
        }
        if out.len() > MAX_VAR_LEN {
            return None;
        }
        rest = rest.get(close + 1..)?;
    }
    out.push_str(rest);
    (out.len() <= MAX_VAR_LEN).then_some(out)
}

/// Expands one declaration into longhands. `value` is lowercase and trimmed.
/// `None` means the declaration is invalid and must be ignored.
fn expand(name: &str, value: &str) -> Option<Vec<Decl>> {
    if value == "inherit" {
        let names = longhands(name);
        return (!names.is_empty()).then(|| names.into_iter().map(Decl::Inherit).collect());
    }
    let tokens = split_ws(value);
    let one = |d: Decl| Some(vec![d]);
    if let Some((prop, side)) = side_prop(name) {
        return one(side_decl(prop, side, value)?);
    }
    if let Some(side) = name
        .strip_prefix("border-")
        .and_then(|s| SIDES.iter().position(|x| *x == s))
    {
        let (w, s, c) = border(&tokens)?;
        return Some(border_decls(side, w, s, c).into());
    }
    match name {
        "margin" | "padding" | "border-width" | "border-style" | "border-color" => {
            let [t, r, b, l] = match tokens.as_slice() {
                [a] => [a, a, a, a],
                [a, b] => [a, b, a, b],
                [a, b, c] => [a, b, c, b],
                [a, b, c, d] => [a, b, c, d],
                _ => return None,
            };
            [t, r, b, l]
                .iter()
                .enumerate()
                .map(|(side, v)| side_decl(name, side, v))
                .collect()
        }
        "border" => {
            let (w, s, c) = border(&tokens)?;
            Some((0..4).flat_map(|i| border_decls(i, w, s, c)).collect())
        }
        "display" => Some(vec![
            Decl::Display(display(value)?),
            Decl::NewContext(0, value == "flow-root"),
        ]),
        // ponytail: overflow does not clip; the box only contains its floats
        "overflow" | "overflow-x" | "overflow-y" => match value {
            "visible" => one(Decl::NewContext(1, false)),
            "hidden" | "clip" | "auto" | "scroll" | "overlay" => one(Decl::NewContext(1, true)),
            _ => None,
        },
        "position" => one(Decl::Position(match value {
            "static" | "sticky" => Position::Static,
            "relative" => Position::Relative,
            "absolute" => Position::Absolute,
            "fixed" => Position::Fixed,
            _ => return None,
        })),
        "top" | "right" | "bottom" | "left" => {
            let side = ["top", "right", "bottom", "left"]
                .iter()
                .position(|s| *s == name)?;
            one(Decl::Inset(side, length(value)?))
        }
        "inset" => {
            let parts: Vec<Length> = split_ws(value)
                .into_iter()
                .map(length)
                .collect::<Option<_>>()?;
            let get = |i: usize| parts.get(i).copied();
            let (t, r, b, l) = match parts.len() {
                1 => (get(0)?, get(0)?, get(0)?, get(0)?),
                2 => (get(0)?, get(1)?, get(0)?, get(1)?),
                3 => (get(0)?, get(1)?, get(2)?, get(1)?),
                4 => (get(0)?, get(1)?, get(2)?, get(3)?),
                _ => return None,
            };
            Some(vec![
                Decl::Inset(0, t),
                Decl::Inset(1, r),
                Decl::Inset(2, b),
                Decl::Inset(3, l),
            ])
        }
        "border-radius" => {
            // Horizontal radii, then after '/' vertical ones (CSS Backgrounds §5.1).
            let corners = |list: &str| -> Option<[Length; 4]> {
                let parts: Vec<Length> = split_ws(list)
                    .into_iter()
                    .map(non_negative)
                    .collect::<Option<_>>()?;
                let get = |i: usize| parts.get(i).copied();
                Some(match parts.len() {
                    1 => [get(0)?; 4],
                    2 => [get(0)?, get(1)?, get(0)?, get(1)?],
                    3 => [get(0)?, get(1)?, get(2)?, get(1)?],
                    4 => [get(0)?, get(1)?, get(2)?, get(3)?],
                    _ => return None,
                })
            };
            let (h, v) = match value.split_once('/') {
                Some((h, v)) => (corners(h)?, corners(v)?),
                None => (corners(value)?, corners(value)?),
            };
            Some(
                (0..4)
                    .map(|i| Decl::BorderRadius(i, [h[i], v[i]]))
                    .collect(),
            )
        }
        "border-top-left-radius"
        | "border-top-right-radius"
        | "border-bottom-right-radius"
        | "border-bottom-left-radius" => {
            let corner = ["top-left", "top-right", "bottom-right", "bottom-left"]
                .iter()
                .position(|c| name.contains(c))?;
            let parts = split_ws(value);
            let (h, v) = match parts.as_slice() {
                [a] => (non_negative(a)?, non_negative(a)?),
                [a, b] => (non_negative(a)?, non_negative(b)?),
                _ => return None,
            };
            one(Decl::BorderRadius(corner, [h, v]))
        }
        "float" if value == "footnote" => Some(vec![Decl::Float(Side::None), Decl::Footnote(true)]),
        "float" | "clear" => {
            let side = match value {
                "none" => Side::None,
                "left" | "inline-start" => Side::Left,
                "right" | "inline-end" => Side::Right,
                "both" if name == "clear" => Side::Both,
                _ => return None,
            };
            Some(if name == "float" {
                vec![Decl::Float(side), Decl::Footnote(false)]
            } else {
                vec![Decl::Clear(side)]
            })
        }
        "width" => one(Decl::Width(non_negative(value)?)),
        "height" => one(Decl::Height(non_negative(value)?)),
        "min-width" => one(Decl::MinWidth(non_negative(value)?)),
        "min-height" => one(Decl::MinHeight(non_negative(value)?)),
        "max-width" | "max-height" => {
            let l = if value == "none" {
                Length::Auto
            } else if value == "auto" {
                return None;
            } else {
                non_negative(value)?
            };
            one(if name == "max-width" {
                Decl::MaxWidth(l)
            } else {
                Decl::MaxHeight(l)
            })
        }
        // ponytail: a string value draws the plain ellipsis
        "page" => match value {
            "auto" => one(Decl::Page(None)),
            v if !v.is_empty() && v.chars().all(is_ident) => one(Decl::Page(Some(v.into()))),
            _ => None,
        },
        "text-overflow" => match value {
            "clip" => one(Decl::TextOverflow(false)),
            "ellipsis" => one(Decl::TextOverflow(true)),
            v if v.starts_with(['"', '\'']) => one(Decl::TextOverflow(true)),
            _ => None,
        },
        "opacity" => {
            let v = match value.strip_suffix('%') {
                Some(p) => p.parse::<f32>().ok()? / 100.0,
                None => value.parse::<f32>().ok()?,
            };
            v.is_finite()
                .then(|| Decl::Opacity(v.clamp(0.0, 1.0)))
                .map(|d| vec![d])
        }
        "outline" => {
            let (w, s, c) = border(&tokens)?;
            Some(vec![
                Decl::Outline(OutlinePart::Width(w)),
                Decl::Outline(OutlinePart::Style(s)),
                Decl::Outline(OutlinePart::Color(c)),
            ])
        }
        "outline-width" => one(Decl::Outline(OutlinePart::Width(border_width(value)?))),
        "outline-style" => one(Decl::Outline(OutlinePart::Style(border_style(value)?))),
        "outline-color" => one(Decl::Outline(OutlinePart::Color(border_color(value)?))),
        "outline-offset" => match length(value)? {
            l @ (Length::Pt(_) | Length::Em(_) | Length::Rem(_)) => {
                one(Decl::Outline(OutlinePart::Offset(l)))
            }
            _ => None,
        },
        "box-shadow" if value == "none" => one(Decl::BoxShadow(None)),
        "box-shadow" => {
            // ponytail: only the first outer shadow is drawn; inset shadows are skipped
            let shadow = split_top(value, |c| c == ',').into_iter().find_map(|one| {
                let parts = split_ws(one.trim());
                if parts.contains(&"inset") {
                    return None;
                }
                let lengths: Vec<Length> = parts.iter().filter_map(|t| length(t)).collect();
                let colors: Vec<Color> = parts.iter().filter_map(|t| color(t)).collect();
                if lengths.len() < 2 || lengths.len() > 4 || colors.len() > 1 {
                    return None;
                }
                if lengths.len() + colors.len() != parts.len() {
                    return None;
                }
                let get = |i: usize| lengths.get(i).copied().unwrap_or(Length::Pt(0.0));
                Some(([get(0), get(1), get(2), get(3)], colors.first().copied()))
            })?;
            one(Decl::BoxShadow(Some(shadow)))
        }
        "color" if value == "currentcolor" => one(Decl::Inherit("color")),
        "color" => one(Decl::Color(color(value)?)),
        "background-color" => one(Decl::Background(color(value)?)),
        "background-image" => one(Decl::BgImage(match value {
            "none" => None,
            v => Some(Rc::new(bg_image(v)?)),
        })),
        "background-size" => one(Decl::BgSize(bg_size(value)?)),
        "background-position" => one(Decl::BgPosition(bg_position(&tokens)?)),
        "background-repeat" => one(Decl::BgRepeat(bg_repeat(value)?)),
        "background" => {
            // ponytail: one layer; attachment, origin and clip are skipped
            let layer = split_top(value, |c| c == ',').pop().unwrap_or_default();
            let (before, size) = match find_top(layer, |c| c == '/') {
                Some(i) => (&layer[..i], Some(layer[i + 1..].trim())),
                None => (layer, None),
            };
            let (mut c, mut image, mut repeat, mut position) = (None, None, None, Vec::new());
            for t in split_ws(before) {
                if let Some(col) = color(t) {
                    c = Some(col);
                } else if let Some(r) = bg_repeat(t) {
                    repeat = Some(r);
                } else if let Some(img) = bg_image(t) {
                    image = Some(Rc::new(img));
                } else if t != "none" && t != "scroll" && t != "fixed" && !t.ends_with("-box") {
                    position.push(t);
                }
            }
            let position = if position.is_empty() {
                [Length::Percent(0.0); 2]
            } else {
                bg_position(&position)?
            };
            let size = match size {
                Some(s) => bg_size(
                    split_ws(s)
                        .into_iter()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ")
                        .as_str(),
                )?,
                None => BgSize::Fixed(Length::Auto, Length::Auto),
            };
            Some(vec![
                Decl::Background(c.unwrap_or(Color {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                })),
                Decl::BgImage(image),
                Decl::BgRepeat(repeat.unwrap_or([true; 2])),
                Decl::BgPosition(position),
                Decl::BgSize(size),
            ])
        }
        "font-family" => one(Decl::FontFamily(families(value)?)),
        "font-size" => one(Decl::FontSize(font_size(value)?)),
        "font-weight" => one(Decl::FontWeight(font_weight(value)?)),
        "font-style" => match value {
            "normal" => one(Decl::Italic(false)),
            "italic" | "oblique" => one(Decl::Italic(true)),
            _ => None,
        },
        "font" => font(&tokens),
        "line-height" => one(Decl::LineHeight(line_height(value)?)),
        "text-align" => one(Decl::TextAlign(match value {
            "start" => TextAlign::Start,
            "end" => TextAlign::End,
            "left" => TextAlign::Left,
            "right" => TextAlign::Right,
            "center" => TextAlign::Center,
            "justify" => TextAlign::Justify,
            _ => return None,
        })),
        "text-indent" => match length(value)? {
            Length::Auto => None,
            l => one(Decl::TextIndent(l)),
        },
        "direction" => one(Decl::Direction(match value {
            "rtl" => true,
            "ltr" => false,
            _ => return None,
        })),
        "unicode-bidi" => one(Decl::BidiOverride(match value {
            "bidi-override" | "isolate-override" => true,
            "normal" | "embed" | "isolate" | "plaintext" => false,
            _ => return None,
        })),
        "text-transform" => one(Decl::TextTransform(match value {
            "none" => TextTransform::None,
            "uppercase" => TextTransform::Uppercase,
            "lowercase" => TextTransform::Lowercase,
            "capitalize" => TextTransform::Capitalize,
            _ => return None,
        })),
        "columns" => {
            let (mut count, mut width) = (None, None);
            for t in &tokens {
                match *t {
                    "auto" => {}
                    t if t.chars().all(|c| c.is_ascii_digit()) => count = Some(column_count(t)?),
                    t => width = Some(non_negative(t).filter(|l| *l != Length::Auto)?),
                }
            }
            Some(vec![Decl::ColumnCount(count), Decl::ColumnWidth(width)])
        }
        "column-count" => one(Decl::ColumnCount(match value {
            "auto" => None,
            v => Some(column_count(v)?),
        })),
        "column-width" => one(Decl::ColumnWidth(match value {
            "auto" => None,
            v => Some(non_negative(v).filter(|l| *l != Length::Auto)?),
        })),
        "column-rule" => {
            let (w, s, c) = border(&tokens)?;
            Some(vec![
                Decl::ColumnRule(OutlinePart::Width(w)),
                Decl::ColumnRule(OutlinePart::Style(s)),
                Decl::ColumnRule(OutlinePart::Color(c)),
            ])
        }
        "column-rule-width" => one(Decl::ColumnRule(OutlinePart::Width(border_width(value)?))),
        "column-rule-style" => one(Decl::ColumnRule(OutlinePart::Style(border_style(value)?))),
        "column-rule-color" => one(Decl::ColumnRule(OutlinePart::Color(border_color(value)?))),
        "z-index" => one(Decl::ZIndex(match value {
            "auto" => None,
            v => Some(v.parse().ok()?),
        })),
        "word-spacing" => one(Decl::WordSpacing(match value {
            "normal" => Length::Pt(0.0),
            v => match length(v)? {
                Length::Auto | Length::Percent(_) => return None,
                l => l,
            },
        })),
        // ponytail: break-word counts as anywhere for min-content too, so tables shrink around long URLs
        "overflow-wrap" | "word-wrap" => one(Decl::WordBreak(match value {
            "normal" => None,
            "anywhere" | "break-word" => Some(false),
            _ => return None,
        })),
        "word-break" => one(Decl::WordBreak(match value {
            "normal" | "keep-all" => None,
            "break-word" => Some(false),
            "break-all" => Some(true),
            _ => return None,
        })),
        "letter-spacing" => one(Decl::LetterSpacing(match value {
            "normal" => Length::Pt(0.0),
            v => match length(v)? {
                Length::Auto | Length::Percent(_) => return None,
                l => l,
            },
        })),
        "text-decoration" => {
            let mut d = Decoration::default();
            for t in &tokens {
                if let Some(c) = color(t) {
                    d.color = Some(c);
                } else if let Some(st) = decoration_style(t) {
                    d.style = st;
                } else {
                    match *t {
                        "underline" => d.underline = true,
                        "line-through" => d.line_through = true,
                        "overline" => d.overline = true,
                        _ => {}
                    }
                }
            }
            one(Decl::Decoration(d))
        }
        "text-decoration-line" => {
            let lines = ["underline", "line-through", "overline"].map(|l| tokens.contains(&l));
            one(Decl::DecorationLine(lines))
        }
        "text-decoration-style" => one(Decl::DecorationStyle(decoration_style(value)?)),
        "text-decoration-color" if value == "currentcolor" => one(Decl::DecorationColor(None)),
        "text-decoration-color" => one(Decl::DecorationColor(Some(color(value)?))),
        "text-shadow" => {
            if value == "none" {
                return one(Decl::TextShadow(None));
            }
            // ponytail: blur is ignored; each shadow is a sharp copy of the text
            let shadows: Vec<([Length; 2], Option<Color>)> = split_top(value, |c| c == ',')
                .into_iter()
                .map(|one| {
                    let parts = split_ws(one.trim());
                    let lengths: Vec<Length> = parts.iter().filter_map(|t| length(t)).collect();
                    let colors: Vec<Color> = parts.iter().filter_map(|t| color(t)).collect();
                    let ok = (2..=3).contains(&lengths.len())
                        && colors.len() <= 1
                        && lengths.len() + colors.len() == parts.len();
                    ok.then(|| ([lengths[0], lengths[1]], colors.first().copied()))
                })
                .collect::<Option<_>>()?;
            one(Decl::TextShadow(Some(Rc::from(shadows))))
        }
        "hyphens" | "-webkit-hyphens" => one(Decl::Hyphens(match value {
            "none" => Hyphens::None,
            "manual" => Hyphens::Manual,
            "auto" => Hyphens::Auto,
            _ => return None,
        })),
        "white-space" => one(Decl::WhiteSpace(match value {
            "normal" => WhiteSpace::Normal,
            "nowrap" => WhiteSpace::NoWrap,
            "pre" => WhiteSpace::Pre,
            "pre-wrap" | "break-spaces" => WhiteSpace::PreWrap,
            "pre-line" => WhiteSpace::PreLine,
            _ => return None,
        })),
        "page-break-before" | "break-before" => one(Decl::BreakBefore(break_value(value)?)),
        "page-break-after" | "break-after" => one(Decl::BreakAfter(break_value(value)?)),
        "page-break-inside" | "break-inside" => match value {
            "auto" => one(Decl::BreakInside(Break::Auto)),
            "avoid" | "avoid-page" => one(Decl::BreakInside(Break::Avoid)),
            _ => None,
        },
        "orphans" => one(Decl::Orphans(value.parse().ok().filter(|n| *n > 0)?)),
        "widows" => one(Decl::Widows(value.parse().ok().filter(|n| *n > 0)?)),
        "list-style-type" => one(Decl::ListStyle(list_style(value)?)),
        "counter-reset" | "counter-set" | "counter-increment" => {
            let (kind, default) = match name {
                "counter-reset" => (0, 0),
                "counter-set" => (1, 0),
                _ => (2, 1),
            };
            let mut list: Vec<(String, i64)> = Vec::new();
            if value != "none" {
                for t in split_ws(value) {
                    match (t.parse::<i32>(), list.last_mut()) {
                        (Ok(n), Some(last)) => last.1 = i64::from(n),
                        (Ok(_), None) => return None,
                        (Err(_), _) if t.chars().all(is_ident) => {
                            list.push((t.to_owned(), default))
                        }
                        (Err(_), _) => return None,
                    }
                }
            }
            one(Decl::Counters(kind, list))
        }
        "vertical-align" => one(Decl::VerticalAlign(match value {
            "top" | "text-top" => VerticalAlign::Top,
            "middle" => VerticalAlign::Middle,
            "bottom" | "text-bottom" => VerticalAlign::Bottom,
            "sub" => VerticalAlign::Sub,
            "super" => VerticalAlign::Super,
            v => match length(v) {
                Some(l) => VerticalAlign::Shift(l),
                None => VerticalAlign::Baseline,
            },
        })),
        "border-collapse" => match value {
            "collapse" => one(Decl::BorderCollapse(true)),
            "separate" => one(Decl::BorderCollapse(false)),
            _ => None,
        },
        "border-spacing" => {
            let len = |t: &str| match non_negative(t)? {
                l @ (Length::Pt(_) | Length::Em(_) | Length::Rem(_)) => Some(l),
                _ => None,
            };
            match tokens.as_slice() {
                [a] => one(Decl::BorderSpacing(len(a)?, len(a)?)),
                [a, b] => one(Decl::BorderSpacing(len(a)?, len(b)?)),
                _ => None,
            }
        }
        "box-sizing" => match value {
            "content-box" => one(Decl::BorderBox(false)),
            "border-box" => one(Decl::BorderBox(true)),
            _ => None,
        },
        "list-style" => {
            let t = tokens
                .iter()
                .find_map(|t| list_style(t))
                .unwrap_or(ListStyle::Disc);
            let inside = tokens.contains(&"inside");
            Some(vec![Decl::ListStyle(t), Decl::ListInside(inside)])
        }
        "list-style-position" => one(Decl::ListInside(match value {
            "inside" => true,
            "outside" => false,
            _ => return None,
        })),
        "flex-direction" => one(Decl::FlexDirection(flex_direction(value)?)),
        "flex-wrap" => one(Decl::FlexWrap(flex_wrap(value)?)),
        "flex-flow" => {
            let mut out = vec![
                Decl::FlexDirection(FlexDirection::Row),
                Decl::FlexWrap(false),
            ];
            for t in &tokens {
                if let Some(d) = flex_direction(t) {
                    out[0] = Decl::FlexDirection(d);
                } else {
                    out[1] = Decl::FlexWrap(flex_wrap(t)?);
                }
            }
            Some(out)
        }
        "justify-content" => one(Decl::JustifyContent(match value {
            "flex-start" | "start" | "left" | "normal" => Justify::Start,
            "flex-end" | "end" | "right" => Justify::End,
            "center" => Justify::Center,
            "space-between" => Justify::SpaceBetween,
            "space-around" => Justify::SpaceAround,
            "space-evenly" => Justify::SpaceEvenly,
            _ => return None,
        })),
        "align-items" => one(Decl::AlignItems(align(value)?)),
        "align-self" if value == "auto" => one(Decl::AlignSelf(None)),
        "align-self" => one(Decl::AlignSelf(Some(align(value)?))),
        "flex-grow" => one(Decl::FlexGrow(factor(value)?)),
        "flex-shrink" => one(Decl::FlexShrink(factor(value)?)),
        "flex-basis" => one(Decl::FlexBasis(flex_basis(value)?)),
        "flex" => {
            let (grow, shrink, basis) = match tokens.as_slice() {
                ["none"] => (0.0, 0.0, Length::Auto),
                ["auto"] => (1.0, 1.0, Length::Auto),
                ["initial"] => (0.0, 1.0, Length::Auto),
                [a] => match factor(a) {
                    Some(g) => (g, 1.0, Length::Percent(0.0)),
                    None => (1.0, 1.0, flex_basis(a)?),
                },
                [a, b] => match factor(b) {
                    Some(sh) => (factor(a)?, sh, Length::Percent(0.0)),
                    None => (factor(a)?, 1.0, flex_basis(b)?),
                },
                [a, b, c] => (factor(a)?, factor(b)?, flex_basis(c)?),
                _ => return None,
            };
            Some(vec![
                Decl::FlexGrow(grow),
                Decl::FlexShrink(shrink),
                Decl::FlexBasis(basis),
            ])
        }
        "order" => one(Decl::Order(value.parse().ok()?)),
        "row-gap" => one(Decl::RowGap(gap(value)?)),
        "column-gap" => one(Decl::ColumnGap(gap(value)?)),
        "gap" | "grid-gap" => {
            let (r, c) = match tokens.as_slice() {
                [a] => (gap(a)?, gap(a)?),
                [a, b] => (gap(a)?, gap(b)?),
                _ => return None,
            };
            Some(vec![Decl::RowGap(r), Decl::ColumnGap(c)])
        }
        "grid-template-columns" => one(Decl::GridColumns(Rc::new(grid_template(value)?))),
        "grid-column" => one(Decl::GridColumn(grid_placement(value)?)),
        "grid-template-rows" => one(Decl::GridRows(Rc::new(grid_template(value)?))),
        "grid-row" => one(Decl::GridRow(grid_placement(value)?)),
        "grid-template-areas" => one(Decl::GridAreas(grid_areas(value)?)),
        "grid-area" => {
            let parts: Vec<&str> = value.split('/').map(str::trim).collect();
            match parts.as_slice() {
                ["auto"] => Some(vec![
                    Decl::GridArea(None),
                    Decl::GridRow(GridPlacement::default()),
                    Decl::GridColumn(GridPlacement::default()),
                ]),
                [name] if name.chars().all(is_ident) && name.parse::<i32>().is_err() => {
                    Some(vec![Decl::GridArea(Some(Rc::from(*name)))])
                }
                // Row start, column start, row end, column end.
                [rs, rest @ ..] if rest.len() <= 3 => {
                    let at = |i: usize| rest.get(i).copied().unwrap_or("auto");
                    Some(vec![
                        Decl::GridArea(None),
                        Decl::GridRow(grid_placement(&format!("{rs} / {}", at(1)))?),
                        Decl::GridColumn(grid_placement(&format!("{} / {}", at(0), at(2)))?),
                    ])
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn flex_direction(v: &str) -> Option<FlexDirection> {
    Some(match v {
        "row" => FlexDirection::Row,
        "row-reverse" => FlexDirection::RowReverse,
        "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => return None,
    })
}

fn flex_wrap(v: &str) -> Option<bool> {
    match v {
        "nowrap" => Some(false),
        "wrap" | "wrap-reverse" => Some(true),
        _ => None,
    }
}

fn align(v: &str) -> Option<Align> {
    Some(match v {
        "stretch" | "normal" => Align::Stretch,
        "flex-start" | "start" | "self-start" | "baseline" => Align::Start,
        "flex-end" | "end" | "self-end" => Align::End,
        "center" => Align::Center,
        _ => return None,
    })
}

/// A non-negative number: `flex-grow`, `flex-shrink`, `fr`.
fn factor(v: &str) -> Option<f32> {
    let n: f32 = v.parse().ok()?;
    (n.is_finite() && n >= 0.0).then_some(n)
}

fn flex_basis(v: &str) -> Option<Length> {
    match v {
        "content" => Some(Length::Auto),
        _ => non_negative(v),
    }
}

/// `normal` is `Auto`: none in flex and grid, 1em between columns.
fn gap(v: &str) -> Option<Length> {
    match v {
        "normal" => Some(Length::Auto),
        _ => non_negative(v).filter(|l| *l != Length::Auto),
    }
}

/// Columns beyond this are dropped from `repeat()`.
const MAX_TRACKS: usize = 1000;

fn grid_template(v: &str) -> Option<GridTemplate> {
    let mut t = GridTemplate::default();
    for token in split_top(v, char::is_whitespace) {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        if let Some(args) = token
            .strip_prefix("repeat(")
            .and_then(|r| r.strip_suffix(')'))
        {
            let (count, list) = args.split_once(',')?;
            let list = split_top(list, char::is_whitespace)
                .into_iter()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(track)
                .collect::<Option<Vec<_>>>()?;
            if list.is_empty() {
                return None;
            }
            match count.trim() {
                "auto-fill" | "auto-fit" if t.auto_repeat.is_none() => {
                    t.auto_repeat = Some((t.tracks.len(), list));
                }
                n => {
                    let n: usize = n.parse().ok().filter(|n| *n > 0)?;
                    for _ in 0..n.min(MAX_TRACKS / list.len()) {
                        t.tracks.extend_from_slice(&list);
                    }
                }
            }
        } else {
            t.tracks.push(track(token)?);
        }
        if t.tracks.len() > MAX_TRACKS {
            return None;
        }
    }
    (!t.tracks.is_empty() || t.auto_repeat.is_some()).then_some(t)
}

fn track(v: &str) -> Option<Track> {
    if let Some(args) = v.strip_prefix("minmax(").and_then(|r| r.strip_suffix(')')) {
        let (min, max) = args.split_once(',')?;
        let min = match track_size(min.trim())? {
            TrackSize::Len(l) => Some(l),
            TrackSize::Auto => None,
            TrackSize::Fr(_) => return None,
        };
        return Some(Track {
            min,
            max: track_size(max.trim())?,
        });
    }
    Some(Track {
        min: None,
        max: track_size(v)?,
    })
}

fn track_size(v: &str) -> Option<TrackSize> {
    if let Some(fr) = v.strip_suffix("fr") {
        return factor(fr).map(TrackSize::Fr);
    }
    match v {
        "auto" | "min-content" | "max-content" => Some(TrackSize::Auto),
        _ => match non_negative(v)? {
            Length::Auto => Some(TrackSize::Auto),
            l => Some(TrackSize::Len(l)),
        },
    }
}

/// Most cells `grid-template-areas` may name.
const MAX_AREA_CELLS: usize = 10_000;

/// `none`, or quoted rows of cell names of equal length; `.` cells are unnamed.
fn grid_areas(v: &str) -> Option<Option<GridAreas>> {
    if v.trim() == "none" {
        return Some(None);
    }
    let mut rows = Vec::new();
    let mut rest = v.trim();
    while !rest.is_empty() {
        let q = rest.chars().next()?;
        if q != '"' && q != '\'' {
            return None;
        }
        let end = rest.get(1..)?.find(q)? + 1;
        let row: Vec<String> = rest
            .get(1..end)?
            .split_whitespace()
            .map(str::to_owned)
            .collect();
        rest = rest.get(end + 1..)?.trim_start();
        rows.push(row);
    }
    let cols = rows.first()?.len();
    let ok = cols > 0
        && rows.iter().all(|r| r.len() == cols)
        && rows.len().saturating_mul(cols) <= MAX_AREA_CELLS;
    ok.then(|| Some(Rc::from(rows)))
}

fn grid_placement(v: &str) -> Option<GridPlacement> {
    let line = |t: &str| t.trim().parse::<i32>().ok().filter(|n| *n != 0);
    let span = |t: &str| {
        t.trim()
            .strip_prefix("span")
            .and_then(|n| n.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
    };
    let mut p = GridPlacement::default();
    let (a, b) = match v.split_once('/') {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (v.trim(), None),
    };
    match (span(a), a) {
        (Some(n), _) => p.span = n,
        (None, "auto") => {}
        (None, a) => p.start = Some(line(a)?),
    }
    match b.map(|b| (span(b), b)) {
        None | Some((None, "auto")) => {}
        Some((Some(n), _)) => p.span = n,
        Some((None, b)) => p.end = Some(line(b)?),
    }
    Some(p)
}

/// Longhands covered by a property name, for `inherit`.
fn longhands(name: &str) -> Vec<&'static str> {
    let matches = |f: &dyn Fn(&str) -> bool| LONGHANDS.iter().copied().filter(|l| f(l)).collect();
    match name {
        "margin" | "padding" | "border" => matches(&|l| l.starts_with(name) && l != name),
        "border-width" | "border-style" | "border-color" => {
            let suffix = &name[6..];
            matches(&|l| l.starts_with("border-") && l.ends_with(suffix))
        }
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            matches(&|l| l.starts_with(name) && l.len() > name.len())
        }
        "font" => vec![
            "font-style",
            "font-weight",
            "font-size",
            "line-height",
            "font-family",
        ],
        "background" => vec![
            "background-color",
            "background-image",
            "background-size",
            "background-position",
            "background-repeat",
        ],
        "list-style" => vec!["list-style-type", "list-style-position"],
        "page-break-before" => vec!["break-before"],
        "page-break-after" => vec!["break-after"],
        "page-break-inside" => vec!["break-inside"],
        _ => matches(&|l| l == name),
    }
}

/// Splits `margin-top`, `border-left-color` and the like into the
/// four-sided property name and the side index.
pub fn side_prop(name: &str) -> Option<(&'static str, usize)> {
    let side = |s: &str| SIDES.iter().position(|x| *x == s);
    if let Some(s) = name.strip_prefix("margin-") {
        return Some(("margin", side(s)?));
    }
    if let Some(s) = name.strip_prefix("padding-") {
        return Some(("padding", side(s)?));
    }
    let (s, what) = name.strip_prefix("border-")?.split_once('-')?;
    let prop = match what {
        "width" => "border-width",
        "style" => "border-style",
        "color" => "border-color",
        _ => return None,
    };
    Some((prop, side(s)?))
}

fn side_decl(prop: &str, side: usize, value: &str) -> Option<Decl> {
    Some(match prop {
        "margin" => Decl::Margin(side, length(value)?),
        "padding" => match non_negative(value)? {
            Length::Auto => return None,
            l => Decl::Padding(side, l),
        },
        "border-width" => Decl::BorderWidth(side, border_width(value)?),
        "border-style" => Decl::BorderStyle(side, border_style(value)?),
        "border-color" => Decl::BorderColor(side, border_color(value)?),
        _ => return None,
    })
}

/// `border` / `border-top` components: width, drawn, color. Missing ones reset to initial.
fn border(tokens: &[&str]) -> Option<(Length, BorderStyle, Option<Color>)> {
    let (mut w, mut s, mut c) = (None, None, None);
    for t in tokens {
        if let (None, Some(v)) = (s, border_style(t)) {
            s = Some(v);
        } else if let (None, Some(v)) = (w, border_width(t)) {
            w = Some(v);
        } else if let (None, Some(v)) = (c, border_color(t)) {
            c = Some(v);
        } else {
            return None;
        }
    }
    Some((
        w.unwrap_or(Length::Pt(2.25)),
        s.unwrap_or(BorderStyle::None),
        c.flatten(),
    ))
}

fn border_decls(side: usize, w: Length, s: BorderStyle, c: Option<Color>) -> [Decl; 3] {
    [
        Decl::BorderWidth(side, w),
        Decl::BorderStyle(side, s),
        Decl::BorderColor(side, c),
    ]
}

fn border_width(v: &str) -> Option<Length> {
    match v {
        "thin" => Some(Length::Pt(0.75)),
        "medium" => Some(Length::Pt(2.25)),
        "thick" => Some(Length::Pt(3.75)),
        _ => match non_negative(v)? {
            l @ (Length::Pt(_) | Length::Em(_) | Length::Rem(_)) => Some(l),
            _ => None,
        },
    }
}

fn border_style(v: &str) -> Option<BorderStyle> {
    Some(match v {
        "none" | "hidden" => BorderStyle::None,
        "dashed" => BorderStyle::Dashed,
        "dotted" => BorderStyle::Dotted,
        "solid" => BorderStyle::Solid,
        "double" => BorderStyle::Double,
        "groove" => BorderStyle::Groove,
        "ridge" => BorderStyle::Ridge,
        "inset" => BorderStyle::Inset,
        "outset" => BorderStyle::Outset,
        _ => return None,
    })
}

fn border_color(v: &str) -> Option<Option<Color>> {
    if v == "currentcolor" {
        Some(None)
    } else {
        color(v).map(Some)
    }
}

fn display(v: &str) -> Option<Display> {
    Some(match v {
        "inline" => Display::Inline,
        "block" | "flow-root" => Display::Block,
        // ponytail: inline-flex and inline-grid lay out block-level
        "flex" | "inline-flex" => Display::Flex,
        "grid" | "inline-grid" => Display::Grid,
        "inline-block" | "inline-table" => Display::InlineBlock,
        "list-item" => Display::ListItem,
        "table" => Display::Table,
        "table-row-group" => Display::TableRowGroup,
        "table-header-group" => Display::TableHeaderGroup,
        "table-footer-group" => Display::TableFooterGroup,
        "table-row" => Display::TableRow,
        "table-cell" => Display::TableCell,
        "table-caption" => Display::TableCaption,
        "none" | "table-column" | "table-column-group" => Display::None,
        _ => return None,
    })
}

fn break_value(v: &str) -> Option<Break> {
    match v {
        "auto" => Some(Break::Auto),
        "always" | "page" | "left" | "right" | "recto" | "verso" => Some(Break::Page),
        "avoid" | "avoid-page" => Some(Break::Avoid),
        "column" | "avoid-column" => Some(Break::Auto),
        _ => None,
    }
}

fn list_style(v: &str) -> Option<ListStyle> {
    Some(match v {
        "none" => ListStyle::None,
        "disc" => ListStyle::Disc,
        "circle" => ListStyle::Circle,
        "square" => ListStyle::Square,
        "decimal" | "decimal-leading-zero" => ListStyle::Decimal,
        "lower-alpha" | "lower-latin" => ListStyle::LowerAlpha,
        "upper-alpha" | "upper-latin" => ListStyle::UpperAlpha,
        "lower-roman" => ListStyle::LowerRoman,
        "upper-roman" => ListStyle::UpperRoman,
        _ => return None,
    })
}

fn font(tokens: &[&str]) -> Option<Vec<Decl>> {
    let mut italic = false;
    let mut weight = FontWeight::Abs(400);
    let mut i = 0;
    while let Some(t) = tokens.get(i) {
        match *t {
            "italic" | "oblique" => italic = true,
            "normal" | "small-caps" => {}
            t => match font_weight(t) {
                Some(w) => weight = w,
                None => break,
            },
        }
        i += 1;
    }
    // size[/line-height] family, with optional spaces around the slash.
    let rest = tokens.get(i..)?.join(" ");
    let end = rest
        .find(|c: char| c == '/' || c.is_whitespace())
        .unwrap_or(rest.len());
    let size = font_size(&rest[..end])?;
    let mut rest = rest[end..].trim_start();
    let mut lh = LineHeight::Normal;
    if let Some(r) = rest.strip_prefix('/') {
        let r = r.trim_start();
        let end = r.find(char::is_whitespace).unwrap_or(r.len());
        lh = line_height(&r[..end])?;
        rest = r[end..].trim_start();
    }
    Some(vec![
        Decl::Italic(italic),
        Decl::FontWeight(weight),
        Decl::FontSize(size),
        Decl::LineHeight(lh),
        Decl::FontFamily(families(rest)?),
    ])
}

fn families(v: &str) -> Option<Rc<[String]>> {
    let list: Vec<String> = split_top(v, |c| c == ',')
        .into_iter()
        .map(|f| {
            f.trim()
                .trim_matches(['"', '\''])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    (!list.is_empty() && list.iter().all(|f| !f.is_empty())).then(|| list.into())
}

fn font_size(v: &str) -> Option<Length> {
    let px = |n: f32| Some(Length::Pt(n * 0.75));
    match v {
        "xx-small" => px(9.0),
        "x-small" => px(10.0),
        "small" => px(13.0),
        "medium" => px(16.0),
        "large" => px(18.0),
        "x-large" => px(24.0),
        "xx-large" => px(32.0),
        "xxx-large" => px(48.0),
        "smaller" => Some(Length::Em(1.0 / 1.2)),
        "larger" => Some(Length::Em(1.2)),
        _ => match non_negative(v)? {
            Length::Auto => None,
            Length::Percent(p) => Some(Length::Em(p / 100.0)),
            l => Some(l),
        },
    }
}

fn font_weight(v: &str) -> Option<FontWeight> {
    Some(match v {
        "normal" => FontWeight::Abs(400),
        "bold" => FontWeight::Abs(700),
        "bolder" => FontWeight::Bolder,
        "lighter" => FontWeight::Lighter,
        n => match n.parse::<u16>() {
            Ok(n @ 1..=1000) => FontWeight::Abs(n),
            _ => return None,
        },
    })
}

fn line_height(v: &str) -> Option<LineHeight> {
    if v == "normal" {
        return Some(LineHeight::Normal);
    }
    if let Some((n, "")) = number(v) {
        return (n >= 0.0).then_some(LineHeight::Factor(n));
    }
    match non_negative(v)? {
        Length::Auto => None,
        Length::Percent(p) => Some(LineHeight::Len(Length::Em(p / 100.0))),
        l => Some(LineHeight::Len(l)),
    }
}

fn non_negative(v: &str) -> Option<Length> {
    match length(v)? {
        Length::Pt(n) | Length::Em(n) | Length::Rem(n) | Length::Percent(n) if n < 0.0 => None,
        l => Some(l),
    }
}

/// Parses a length, percentage or `auto`. `v` is lowercase.
pub fn length(v: &str) -> Option<Length> {
    if v == "auto" {
        return Some(Length::Auto);
    }
    if let Some(expr) = v.strip_prefix("calc(").and_then(|r| r.strip_suffix(')')) {
        return calc(expr);
    }
    let (n, unit) = number(v)?;
    Some(match unit {
        "" if n == 0.0 => Length::Pt(0.0),
        "px" => Length::Pt(n * 0.75),
        "pt" => Length::Pt(n),
        "pc" => Length::Pt(n * 12.0),
        "in" => Length::Pt(n * 72.0),
        "cm" => Length::Pt(n * 72.0 / 2.54),
        "mm" => Length::Pt(n * 72.0 / 25.4),
        "q" => Length::Pt(n * 18.0 / 25.4),
        "em" => Length::Em(n),
        "rem" => Length::Rem(n),
        "ex" | "ch" => Length::Em(n / 2.0),
        "%" => Length::Percent(n),
        _ => return None,
    })
}

/// Leading number and the rest of the string.
fn number(v: &str) -> Option<(f32, &str)> {
    let end = v
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_digit() || c == '.' || (i == 0 && (c == '-' || c == '+'))))
        .map_or(v.len(), |(i, _)| i);
    let n: f32 = v[..end].parse().ok()?;
    n.is_finite().then_some((n, &v[end..]))
}

/// Parses a color. `v` is lowercase.
pub fn color(v: &str) -> Option<Color> {
    if let Some(hex) = v.strip_prefix('#') {
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()?;
        let [r, g, b, a] = match digits.as_slice() {
            [r, g, b] => [r * 17, g * 17, b * 17, 255],
            [r, g, b, a] => [r * 17, g * 17, b * 17, a * 17],
            [r1, r2, g1, g2, b1, b2] => [r1 << 4 | r2, g1 << 4 | g2, b1 << 4 | b2, 255],
            [r1, r2, g1, g2, b1, b2, a1, a2] => {
                [r1 << 4 | r2, g1 << 4 | g2, b1 << 4 | b2, a1 << 4 | a2]
            }
            _ => return None,
        };
        return Some(Color { r, g, b, a });
    }
    if let Some(args) = v.strip_prefix("rgba(").or_else(|| v.strip_prefix("rgb(")) {
        let args = args.strip_suffix(')')?;
        let parts: Vec<&str> = args
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        let channel = |s: &str, max: f32| -> Option<u8> {
            let (n, unit) = number(s)?;
            let n = match unit {
                "%" => n / 100.0 * 255.0,
                "" => n * 255.0 / max,
                _ => return None,
            };
            Some(n.round().clamp(0.0, 255.0) as u8)
        };
        let [r, g, b, a] = match parts.as_slice() {
            [r, g, b] => [*r, *g, *b, "1"],
            [r, g, b, a] => [*r, *g, *b, *a],
            _ => return None,
        };
        return Some(Color {
            r: channel(r, 255.0)?,
            g: channel(g, 255.0)?,
            b: channel(b, 255.0)?,
            a: channel(a, 1.0)?,
        });
    }
    if let Some(args) = v.strip_prefix("hsla(").or_else(|| v.strip_prefix("hsl(")) {
        let parts: Vec<&str> = args
            .strip_suffix(')')?
            .split(|c: char| c == ',' || c == '/' || c.is_whitespace())
            .filter(|s| !s.is_empty())
            .collect();
        let (h, s, l, a) = match parts.as_slice() {
            [h, s, l] => (*h, *s, *l, "1"),
            [h, s, l, a] => (*h, *s, *l, *a),
            _ => return None,
        };
        let hue = match number(h)? {
            (n, "" | "deg") => n,
            (n, "turn") => n * 360.0,
            (n, "rad") => n.to_degrees(),
            _ => return None,
        };
        let pct = |p: &str| match number(p)? {
            (n, "%" | "") => Some((n / 100.0).clamp(0.0, 1.0)),
            _ => None,
        };
        let (sat, light) = (pct(s)?, pct(l)?);
        let alpha = match number(a)? {
            (n, "%") => n / 100.0,
            (n, "") => n,
            _ => return None,
        };
        // CSS Color 4 §7.1.
        let f = |n: f32| {
            let k = (n + hue.rem_euclid(360.0) / 30.0) % 12.0;
            let c = light - sat * light.min(1.0 - light) * (k - 3.0).min(9.0 - k).clamp(-1.0, 1.0);
            (c * 255.0).round().clamp(0.0, 255.0) as u8
        };
        return Some(Color {
            r: f(0.0),
            g: f(8.0),
            b: f(4.0),
            a: (alpha * 255.0).round().clamp(0.0, 255.0) as u8,
        });
    }
    if v == "transparent" {
        return Some(Color {
            r: 0,
            g: 0,
            b: 0,
            a: 0,
        });
    }
    NAMED_COLORS
        .iter()
        .find(|(n, _)| *n == v)
        .map(|&(_, c)| Color::rgb(c))
}

/// Folds a `calc()` expression into one length. Terms must share a unit
/// kind (absolute, em, rem or percent) so that the result needs no layout
/// context; `calc(100% - 20pt)` and the like are dropped.
// ponytail: no mixed percent and absolute terms; add a combined length kind if templates need them
fn calc(expr: &str) -> Option<Length> {
    #[derive(Clone, Copy, PartialEq)]
    enum Kind {
        Number,
        Pt,
        Em,
        Rem,
        Percent,
    }
    struct Parser<'a> {
        s: &'a str,
        pos: usize,
        depth: u8,
    }
    impl<'a> Parser<'a> {
        fn rest(&self) -> &'a str {
            self.s.get(self.pos..).unwrap_or("")
        }
        fn skip_ws(&mut self) {
            let trimmed = self.rest().trim_start();
            self.pos = self.s.len() - trimmed.len();
        }
        fn eat(&mut self, c: char) -> bool {
            self.skip_ws();
            if self.rest().starts_with(c) {
                self.pos += c.len_utf8();
                true
            } else {
                false
            }
        }
        fn sum(&mut self) -> Option<(Kind, f32)> {
            let (kind, mut v) = self.product()?;
            loop {
                self.skip_ws();
                let sign = if self.rest().starts_with("+ ") {
                    1.0
                } else if self.rest().starts_with("- ") {
                    -1.0
                } else {
                    return Some((kind, v));
                };
                self.pos += 1;
                let (k, w) = self.product()?;
                if k != kind {
                    return None;
                }
                v += sign * w;
            }
        }
        fn product(&mut self) -> Option<(Kind, f32)> {
            let (mut kind, mut v) = self.factor()?;
            loop {
                if self.eat('*') {
                    let (k, w) = self.factor()?;
                    match (kind, k) {
                        (_, Kind::Number) => v *= w,
                        (Kind::Number, k) => (kind, v) = (k, v * w),
                        _ => return None,
                    }
                } else if self.eat('/') {
                    let (k, w) = self.factor()?;
                    if k != Kind::Number || w == 0.0 {
                        return None;
                    }
                    v /= w;
                } else {
                    return Some((kind, v));
                }
            }
        }
        fn factor(&mut self) -> Option<(Kind, f32)> {
            self.skip_ws();
            if self.rest().starts_with("calc(") {
                self.pos += 4;
            }
            if self.eat('(') {
                self.depth = self.depth.checked_add(1).filter(|&d| d <= 32)?;
                let v = self.sum()?;
                self.depth -= 1;
                return self.eat(')').then_some(v);
            }
            let token_len = self
                .rest()
                .find(|c: char| c.is_whitespace() || matches!(c, '*' | '/' | '(' | ')'))
                .unwrap_or(self.rest().len());
            let token = self.rest().get(..token_len)?;
            self.pos += token_len;
            if let Ok(n) = token.parse::<f32>() {
                return Some((Kind::Number, n));
            }
            Some(match length(token)? {
                Length::Pt(v) => (Kind::Pt, v),
                Length::Em(v) => (Kind::Em, v),
                Length::Rem(v) => (Kind::Rem, v),
                Length::Percent(v) => (Kind::Percent, v),
                Length::Auto => return None,
            })
        }
    }
    let mut p = Parser {
        s: expr,
        pos: 0,
        depth: 0,
    };
    let (kind, v) = p.sum()?;
    p.skip_ws();
    if !p.rest().is_empty() || !v.is_finite() {
        return None;
    }
    Some(match kind {
        Kind::Pt => Length::Pt(v),
        Kind::Number if v == 0.0 => Length::Pt(0.0),
        Kind::Number => return None,
        Kind::Em => Length::Em(v),
        Kind::Rem => Length::Rem(v),
        Kind::Percent => Length::Percent(v),
    })
}

/// `url(...)` or `linear-gradient(...)`.
fn bg_image(v: &str) -> Option<BgImage> {
    if let Some(inner) = v.strip_prefix("url(").and_then(|r| r.strip_suffix(')')) {
        let inner = inner.trim();
        let url = inner
            .strip_prefix(['"', '\''])
            .and_then(|r| r.strip_suffix(['"', '\'']))
            .unwrap_or(inner);
        return (!url.is_empty()).then(|| BgImage::Url(url.to_owned()));
    }
    // ponytail: radial, conic and repeating gradients are unsupported and drop the declaration
    let args = v.strip_prefix("linear-gradient(")?.strip_suffix(')')?;
    let mut parts = split_top(args, |c| c == ',')
        .into_iter()
        .map(str::trim)
        .peekable();
    let first = parts.peek().copied().unwrap_or_default();
    let dir = if let Some(to) = first.strip_prefix("to ") {
        let (mut x, mut y) = (0.0f32, 0.0f32);
        for w in to.split_whitespace() {
            match w {
                "left" => x = -1.0,
                "right" => x = 1.0,
                "top" => y = -1.0,
                "bottom" => y = 1.0,
                _ => return None,
            }
        }
        parts.next();
        match (x, y) {
            (0.0, 0.0) => return None,
            (0.0, y) => GradientDir::Angle(if y < 0.0 { 0.0 } else { 180.0 }),
            (x, 0.0) => GradientDir::Angle(if x < 0.0 { 270.0 } else { 90.0 }),
            (x, y) => GradientDir::Corner(x, y),
        }
    } else if let Some(a) = angle(first) {
        parts.next();
        GradientDir::Angle(a)
    } else {
        GradientDir::Angle(180.0)
    };
    let mut stops = Vec::new();
    for p in parts {
        let tokens = split_ws(p);
        let (c, rest) = tokens.split_first()?;
        let c = color(c)?;
        if rest.is_empty() {
            stops.push((c, None));
        }
        // `red 10% 20%` is two stops of one color.
        for pos in rest.iter().take(2) {
            stops.push((c, Some(length(pos).filter(|l| *l != Length::Auto)?)));
        }
    }
    (stops.len() >= 2).then_some(BgImage::Linear { dir, stops })
}

/// An angle in degrees; `0` alone counts.
fn angle(v: &str) -> Option<f32> {
    let (n, unit) = number(v)?;
    match unit {
        "deg" => Some(n),
        "grad" => Some(n * 0.9),
        "rad" => Some(n.to_degrees()),
        "turn" => Some(n * 360.0),
        "" if n == 0.0 => Some(0.0),
        _ => None,
    }
}

fn bg_size(v: &str) -> Option<BgSize> {
    let size = |t: &str| match t {
        "auto" => Some(Length::Auto),
        t => non_negative(t),
    };
    match split_ws(v).as_slice() {
        ["cover"] => Some(BgSize::Cover),
        ["contain"] => Some(BgSize::Contain),
        [w] => Some(BgSize::Fixed(size(w)?, Length::Auto)),
        [w, h] => Some(BgSize::Fixed(size(w)?, size(h)?)),
        _ => None,
    }
}

/// `left top`, `center`, `20% 1em` and the like as offsets across and down.
/// ponytail: no edge offsets like `right 10px bottom 5px`
fn bg_position(tokens: &[&str]) -> Option<[Length; 2]> {
    let key = |t: &str| match t {
        "left" => Some((Length::Percent(0.0), 1)),
        "top" => Some((Length::Percent(0.0), 2)),
        "right" => Some((Length::Percent(100.0), 1)),
        "bottom" => Some((Length::Percent(100.0), 2)),
        "center" => Some((Length::Percent(50.0), 0)),
        _ => None,
    };
    let one = |t: &str| -> Option<(Length, u8)> {
        let (l, axis) = match key(t) {
            Some(k) => k,
            None => (length(t).filter(|l| *l != Length::Auto)?, 0),
        };
        // 1 across, 2 down, 0 either.
        Some((l, axis))
    };
    match tokens {
        [a] => {
            let (l, axis) = one(a)?;
            Some(if axis == 2 {
                [Length::Percent(50.0), l]
            } else {
                [l, Length::Percent(50.0)]
            })
        }
        [a, b] => {
            let ((la, xa), (lb, xb)) = (one(a)?, one(b)?);
            if xa == 2 || xb == 1 {
                (xa != 1 && xb != 2).then_some([lb, la])
            } else {
                Some([la, lb])
            }
        }
        _ => None,
    }
}

fn bg_repeat(v: &str) -> Option<[bool; 2]> {
    match split_ws(v).as_slice() {
        ["repeat"] => Some([true, true]),
        ["no-repeat"] => Some([false, false]),
        ["repeat-x"] => Some([true, false]),
        ["repeat-y"] => Some([false, true]),
        [a, b] => {
            let r = |t: &str| match t {
                "repeat" | "space" | "round" => Some(true),
                "no-repeat" => Some(false),
                _ => None,
            };
            Some([r(a)?, r(b)?])
        }
        _ => None,
    }
}

/// Parses the body of an `@font-face` rule; `None` without a family or a source.
fn font_face(body: &str) -> Option<FontFace> {
    let mut face = FontFace::default();
    let unquote = |v: &str| {
        let v = v.trim();
        v.strip_prefix(['"', '\''])
            .and_then(|r| r.strip_suffix(['"', '\'']))
            .unwrap_or(v)
            .to_owned()
    };
    for decl in split_top(body, |c| c == ';') {
        let Some((name, value)) = decl.split_once(':') else {
            continue;
        };
        let value = value.trim();
        let lower = value.to_ascii_lowercase();
        match name.trim().to_ascii_lowercase().as_str() {
            "font-family" => face.family = unquote(value).to_lowercase(),
            "src" => {
                for source in split_top(value, |c| c == ',') {
                    let source = source.trim();
                    let low = source.to_ascii_lowercase();
                    // Only TrueType files can be read.
                    if ["woff", "embedded-opentype", "svg"].iter().any(|f| {
                        low.contains(&format!("format(\"{f}"))
                            || low.contains(&format!("format('{f}"))
                    }) {
                        continue;
                    }
                    let Some(start) = low.find("url(") else {
                        continue;
                    };
                    let inner = source.get(start + 4..).unwrap_or_default();
                    let end = inner.find(')').unwrap_or(inner.len());
                    let url = unquote(inner.get(..end).unwrap_or_default());
                    if !url.is_empty() {
                        face.src.push(url);
                    }
                }
            }
            "font-weight" => {
                let first = lower.split_whitespace().next().unwrap_or_default();
                face.weight = match font_weight(first) {
                    Some(FontWeight::Abs(w)) => Some(w),
                    _ => None,
                };
            }
            "font-style" => face.italic = Some(lower != "normal"),
            _ => {}
        }
    }
    (!face.family.is_empty() && !face.src.is_empty()).then_some(face)
}

/// Columns past this many are dropped.
const MAX_COLUMNS: u32 = 1000;

fn column_count(v: &str) -> Option<u32> {
    let n: u32 = v.parse().ok()?;
    (n >= 1).then_some(n.min(MAX_COLUMNS))
}

fn decoration_style(v: &str) -> Option<DecorationStyle> {
    Some(match v {
        "solid" | "wavy" => DecorationStyle::Solid,
        "double" => DecorationStyle::Double,
        "dotted" => DecorationStyle::Dotted,
        "dashed" => DecorationStyle::Dashed,
        _ => return None,
    })
}

fn split_ws(v: &str) -> Vec<&str> {
    split_top(v, char::is_whitespace)
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits on characters matching `sep` outside quotes and brackets.
fn split_top(s: &str, sep: impl Fn(char) -> bool) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut scan = Scanner::default();
    for (i, c) in s.char_indices() {
        if scan.top(c) && sep(c) {
            out.push(&s[start..i]);
            start = i + c.len_utf8();
        }
    }
    out.push(&s[start..]);
    out
}

/// Index of the first top-level character matching `pred`.
fn find_top(s: &str, pred: impl Fn(char) -> bool) -> Option<usize> {
    let mut scan = Scanner::default();
    s.char_indices()
        .find(|&(_, c)| scan.top(c) && pred(c))
        .map(|(i, _)| i)
}

/// Index of the `}` closing the `{` at `open`, or the end of `s`.
fn block_end(s: &str, open: usize) -> usize {
    let mut scan = Scanner::default();
    let mut depth = 0usize;
    for (i, c) in s.char_indices().skip_while(|&(i, _)| i < open) {
        if !scan.top(c) {
            continue;
        }
        match c {
            '{' => depth += 1,
            '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            _ => {}
        }
    }
    s.len()
}

/// Tracks strings, escapes and `()`/`[]` nesting while scanning CSS.
#[derive(Default)]
struct Scanner {
    quote: Option<char>,
    escaped: bool,
    parens: usize,
}

impl Scanner {
    /// Feeds `c`; true when `c` is outside strings and parentheses.
    fn top(&mut self, c: char) -> bool {
        if self.escaped {
            self.escaped = false;
            return false;
        }
        match (self.quote, c) {
            (_, '\\') => {
                self.escaped = true;
                false
            }
            (Some(q), c) => {
                if c == q {
                    self.quote = None;
                }
                false
            }
            (None, '"' | '\'') => {
                self.quote = Some(c);
                false
            }
            (None, '(' | '[') => {
                self.parens += 1;
                false
            }
            (None, ')' | ']') => {
                self.parens = self.parens.saturating_sub(1);
                false
            }
            (None, _) => self.parens == 0,
        }
    }
}

const NAMED_COLORS: &[(&str, u32)] = &[
    ("aliceblue", 0xf0f8ff),
    ("antiquewhite", 0xfaebd7),
    ("aqua", 0x00ffff),
    ("aquamarine", 0x7fffd4),
    ("azure", 0xf0ffff),
    ("beige", 0xf5f5dc),
    ("bisque", 0xffe4c4),
    ("black", 0x000000),
    ("blanchedalmond", 0xffebcd),
    ("blue", 0x0000ff),
    ("blueviolet", 0x8a2be2),
    ("brown", 0xa52a2a),
    ("burlywood", 0xdeb887),
    ("cadetblue", 0x5f9ea0),
    ("chartreuse", 0x7fff00),
    ("chocolate", 0xd2691e),
    ("coral", 0xff7f50),
    ("cornflowerblue", 0x6495ed),
    ("cornsilk", 0xfff8dc),
    ("crimson", 0xdc143c),
    ("cyan", 0x00ffff),
    ("darkblue", 0x00008b),
    ("darkcyan", 0x008b8b),
    ("darkgoldenrod", 0xb8860b),
    ("darkgray", 0xa9a9a9),
    ("darkgreen", 0x006400),
    ("darkgrey", 0xa9a9a9),
    ("darkkhaki", 0xbdb76b),
    ("darkmagenta", 0x8b008b),
    ("darkolivegreen", 0x556b2f),
    ("darkorange", 0xff8c00),
    ("darkorchid", 0x9932cc),
    ("darkred", 0x8b0000),
    ("darksalmon", 0xe9967a),
    ("darkseagreen", 0x8fbc8f),
    ("darkslateblue", 0x483d8b),
    ("darkslategray", 0x2f4f4f),
    ("darkslategrey", 0x2f4f4f),
    ("darkturquoise", 0x00ced1),
    ("darkviolet", 0x9400d3),
    ("deeppink", 0xff1493),
    ("deepskyblue", 0x00bfff),
    ("dimgray", 0x696969),
    ("dimgrey", 0x696969),
    ("dodgerblue", 0x1e90ff),
    ("firebrick", 0xb22222),
    ("floralwhite", 0xfffaf0),
    ("forestgreen", 0x228b22),
    ("fuchsia", 0xff00ff),
    ("gainsboro", 0xdcdcdc),
    ("ghostwhite", 0xf8f8ff),
    ("gold", 0xffd700),
    ("goldenrod", 0xdaa520),
    ("gray", 0x808080),
    ("green", 0x008000),
    ("greenyellow", 0xadff2f),
    ("grey", 0x808080),
    ("honeydew", 0xf0fff0),
    ("hotpink", 0xff69b4),
    ("indianred", 0xcd5c5c),
    ("indigo", 0x4b0082),
    ("ivory", 0xfffff0),
    ("khaki", 0xf0e68c),
    ("lavender", 0xe6e6fa),
    ("lavenderblush", 0xfff0f5),
    ("lawngreen", 0x7cfc00),
    ("lemonchiffon", 0xfffacd),
    ("lightblue", 0xadd8e6),
    ("lightcoral", 0xf08080),
    ("lightcyan", 0xe0ffff),
    ("lightgoldenrodyellow", 0xfafad2),
    ("lightgray", 0xd3d3d3),
    ("lightgreen", 0x90ee90),
    ("lightgrey", 0xd3d3d3),
    ("lightpink", 0xffb6c1),
    ("lightsalmon", 0xffa07a),
    ("lightseagreen", 0x20b2aa),
    ("lightskyblue", 0x87cefa),
    ("lightslategray", 0x778899),
    ("lightslategrey", 0x778899),
    ("lightsteelblue", 0xb0c4de),
    ("lightyellow", 0xffffe0),
    ("lime", 0x00ff00),
    ("limegreen", 0x32cd32),
    ("linen", 0xfaf0e6),
    ("magenta", 0xff00ff),
    ("maroon", 0x800000),
    ("mediumaquamarine", 0x66cdaa),
    ("mediumblue", 0x0000cd),
    ("mediumorchid", 0xba55d3),
    ("mediumpurple", 0x9370db),
    ("mediumseagreen", 0x3cb371),
    ("mediumslateblue", 0x7b68ee),
    ("mediumspringgreen", 0x00fa9a),
    ("mediumturquoise", 0x48d1cc),
    ("mediumvioletred", 0xc71585),
    ("midnightblue", 0x191970),
    ("mintcream", 0xf5fffa),
    ("mistyrose", 0xffe4e1),
    ("moccasin", 0xffe4b5),
    ("navajowhite", 0xffdead),
    ("navy", 0x000080),
    ("oldlace", 0xfdf5e6),
    ("olive", 0x808000),
    ("olivedrab", 0x6b8e23),
    ("orange", 0xffa500),
    ("orangered", 0xff4500),
    ("orchid", 0xda70d6),
    ("palegoldenrod", 0xeee8aa),
    ("palegreen", 0x98fb98),
    ("paleturquoise", 0xafeeee),
    ("palevioletred", 0xdb7093),
    ("papayawhip", 0xffefd5),
    ("peachpuff", 0xffdab9),
    ("peru", 0xcd853f),
    ("pink", 0xffc0cb),
    ("plum", 0xdda0dd),
    ("powderblue", 0xb0e0e6),
    ("purple", 0x800080),
    ("rebeccapurple", 0x663399),
    ("red", 0xff0000),
    ("rosybrown", 0xbc8f8f),
    ("royalblue", 0x4169e1),
    ("saddlebrown", 0x8b4513),
    ("salmon", 0xfa8072),
    ("sandybrown", 0xf4a460),
    ("seagreen", 0x2e8b57),
    ("seashell", 0xfff5ee),
    ("sienna", 0xa0522d),
    ("silver", 0xc0c0c0),
    ("skyblue", 0x87ceeb),
    ("slateblue", 0x6a5acd),
    ("slategray", 0x708090),
    ("slategrey", 0x708090),
    ("snow", 0xfffafa),
    ("springgreen", 0x00ff7f),
    ("steelblue", 0x4682b4),
    ("tan", 0xd2b48c),
    ("teal", 0x008080),
    ("thistle", 0xd8bfd8),
    ("tomato", 0xff6347),
    ("turquoise", 0x40e0d0),
    ("violet", 0xee82ee),
    ("wheat", 0xf5deb3),
    ("white", 0xffffff),
    ("whitesmoke", 0xf5f5f5),
    ("yellow", 0xffff00),
    ("yellowgreen", 0x9acd32),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calc_folds_one_unit_kind() {
        assert_eq!(length("calc(10px + 2pt)"), Some(Length::Pt(9.5)));
        assert_eq!(length("calc(2 * (1em + 0.5em))"), Some(Length::Em(3.0)));
        assert_eq!(length("calc(100% / 3)"), Some(Length::Percent(100.0 / 3.0)));
        assert_eq!(length("calc(1in - 2 * 6pt)"), Some(Length::Pt(60.0)));
        for bad in [
            "calc(100% - 20pt)",
            "calc(1pt * 2pt)",
            "calc(1pt / 0)",
            "calc(1pt -2pt)",
            "calc(3)",
            "calc((((1pt)",
        ] {
            assert_eq!(length(bad), None, "{bad}");
        }
        let deep = format!("calc({}1pt{})", "(".repeat(100), ")".repeat(100));
        assert_eq!(length(&deep), None);
    }

    #[test]
    fn backgrounds() {
        let d = decls("background: #fff URL('Img/A.png') no-repeat right top / 50% auto");
        assert_eq!(
            d,
            [
                Decl::Background(Color {
                    r: 255,
                    g: 255,
                    b: 255,
                    a: 255
                }),
                Decl::BgImage(Some(Rc::new(BgImage::Url("Img/A.png".into())))),
                Decl::BgRepeat([false, false]),
                Decl::BgPosition([Length::Percent(100.0), Length::Percent(0.0)]),
                Decl::BgSize(BgSize::Fixed(Length::Percent(50.0), Length::Auto)),
            ]
        );
        assert_eq!(
            decls("background-position: bottom; background-size: cover"),
            [
                Decl::BgPosition([Length::Percent(50.0), Length::Percent(100.0)]),
                Decl::BgSize(BgSize::Cover)
            ]
        );
        let red = Color {
            r: 255,
            g: 0,
            b: 0,
            a: 255,
        };
        let Some(BgImage::Linear { dir, stops }) =
            bg_image("linear-gradient(to left top, red 10% 20%, rgb(0, 0, 255))")
        else {
            panic!()
        };
        assert_eq!(dir, GradientDir::Corner(-1.0, -1.0));
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[1], (red, Some(Length::Percent(20.0))));
        assert_eq!(
            bg_image("linear-gradient(.25turn, red, blue)").map(|b| match b {
                BgImage::Linear { dir, .. } => dir,
                BgImage::Url(_) => GradientDir::Angle(-1.0),
            }),
            Some(GradientDir::Angle(90.0))
        );
        for bad in [
            "linear-gradient(red)",
            "linear-gradient(to nowhere, red, blue)",
            "radial-gradient(red, blue)",
            "url()",
        ] {
            assert_eq!(bg_image(bad), None, "{bad}");
        }
        assert_eq!(
            decls("background-position: left left; background-repeat: sideways"),
            []
        );
    }

    fn decls(block: &str) -> Vec<Decl> {
        let mut out = Vec::new();
        parse_decls(block, &mut out);
        out.into_iter().map(|(d, _)| d).collect()
    }

    fn sheet(src: &str) -> Sheet {
        let mut s = Sheet::default();
        parse_sheet(src, &mut s);
        s
    }

    #[test]
    fn selectors() {
        let s = parse_selector("div.a.b > p #x").unwrap();
        assert_eq!(s.specificity, 1 << 16 | 2 << 8 | 2);
        assert_eq!(s.parts.len(), 3);
        assert_eq!(s.parts[1].0, Combinator::Child);
        assert_eq!(s.parts[2].0, Combinator::Descendant);
        assert_eq!(s.parts[0].1.classes, ["a", "b"]);
        assert_eq!(parse_selector("*").unwrap().specificity, 0);
        for bad in [
            "",
            ">",
            "a >",
            "a > > b",
            "a + ~ b",
            ".",
            "p::first-line",
            "p::before span",
            "p::before:first-child",
            "p:not(::before)",
            "p:bogus",
            "p:nth-child(2n1)",
            "p:not()",
            "p:not(a b)",
            "[]",
            "[a=b c]",
            "[a=\"x\" i]",
            "[a",
            ".a p",
        ] {
            assert_eq!(parse_selector(bad).is_some(), bad == ".a p", "{bad:?}");
        }
        for (s, want) in [
            ("p::before", Some(PseudoElement::Before)),
            ("p:after", Some(PseudoElement::After)),
            (".a > b::after", Some(PseudoElement::After)),
            ("p", None),
        ] {
            assert_eq!(parse_selector(s).unwrap().element, want, "{s}");
        }
        // Attributes and pseudo-classes count as classes; :not() as its argument.
        let spec = |s| parse_selector(s).unwrap().specificity;
        assert_eq!(spec("a[href]:first-child"), 2 << 8 | 1);
        assert_eq!(spec("li:not(#x.y)"), 1 << 16 | 1 << 8 | 1);
        assert_eq!(
            parse_selector("h1 + p ~ ul").unwrap().parts[2].0,
            Combinator::Sibling
        );
        let k = &parse_selector(r#"[data-x = "a]b"][lang|=en]"#)
            .unwrap()
            .parts[0]
            .1;
        assert_eq!(
            (k.attrs[0].op, k.attrs[0].value.as_str()),
            (AttrOp::Equals, "a]b")
        );
        assert_eq!(
            (k.attrs[1].op, k.attrs[1].value.as_str()),
            (AttrOp::Dash, "en")
        );
    }

    #[test]
    fn nth_arguments() {
        for (arg, want) in [
            ("odd", Some((2, 1))),
            ("EVEN", Some((2, 0))),
            ("3", Some((0, 3))),
            ("+5", Some((0, 5))),
            ("n", Some((1, 0))),
            ("-n+3", Some((-1, 3))),
            ("2n + 1", Some((2, 1))),
            ("-2n-1", Some((-2, -1))),
            ("n-", None),
            ("x", None),
            ("", None),
        ] {
            assert_eq!(nth(arg), want, "{arg:?}");
        }
    }

    #[test]
    fn rules_and_recovery() {
        let s = sheet(
            "/* c */ p, h1 { color: red; bogus: 1; margin: 1px 2px 3px } \
             a:hover, p { color: blue } \
             @import url(x.css); @font-face { src: url(a;b) } \
             @media screen { p { color: green } } @media print, x { i { color: red } } \
             @media (min-width: 1px) { b {} } \
             div { width: 10px ; } q { color: red",
        );
        let tags: Vec<_> = s
            .rules
            .iter()
            .map(|r| r.selectors[0].parts[0].1.tag.clone().unwrap_or_default())
            .collect();
        // `a:hover` never matches, but it is valid, so `p` keeps the rule.
        assert_eq!(tags, ["p", "a", "i", "div", "q"]);
        assert_eq!(s.rules[0].decls.len(), 5);
        assert_eq!(s.rules[0].decls[3].0, Decl::Margin(2, Length::Pt(2.25)));
        assert_eq!(s.rules[0].decls[4].0, Decl::Margin(3, Length::Pt(1.5)));
    }

    #[test]
    fn shorthands() {
        assert_eq!(
            decls("border: 2pt dashed #f00"),
            (0..4)
                .flat_map(|i| {
                    border_decls(
                        i,
                        Length::Pt(2.0),
                        BorderStyle::Dashed,
                        Some(Color {
                            r: 255,
                            g: 0,
                            b: 0,
                            a: 255,
                        }),
                    )
                })
                .collect::<Vec<_>>()
        );
        assert_eq!(
            decls("border-left: none")[1],
            Decl::BorderStyle(3, BorderStyle::None)
        );
        assert_eq!(decls("border: 1px solid red blue"), []);
        assert_eq!(
            decls("font: italic bold 12px / 1.5 'Times New Roman', serif"),
            [
                Decl::Italic(true),
                Decl::FontWeight(FontWeight::Abs(700)),
                Decl::FontSize(Length::Pt(9.0)),
                Decl::LineHeight(LineHeight::Factor(1.5)),
                Decl::FontFamily(Rc::from([
                    "times new roman".to_string(),
                    "serif".to_string()
                ])),
            ]
        );
        assert_eq!(
            decls("font: 10pt/12pt Arial")[3],
            Decl::LineHeight(LineHeight::Len(Length::Pt(12.0)))
        );
        assert_eq!(decls("font: bold"), []);
        // Negative padding and width are invalid, negative margins are fine.
        assert_eq!(
            decls("padding: -1px; width: -5%; margin: -1px"),
            (0..4)
                .map(|i| Decl::Margin(i, Length::Pt(-0.75)))
                .collect::<Vec<_>>()
        );
        assert_eq!(decls("margin: inherit").len(), 4);
        assert_eq!(
            decls("color: red !important; x: y"),
            [Decl::Color(Color {
                r: 255,
                g: 0,
                b: 0,
                a: 255
            })]
        );
        let mut out = Vec::new();
        parse_decls("color: red ! IMPORTANT", &mut out);
        assert!(out[0].1);
    }

    #[test]
    fn values() {
        assert_eq!(length("1in"), Some(Length::Pt(72.0)));
        assert_eq!(length("25.4mm"), Some(Length::Pt(72.0)));
        assert_eq!(length("-.5em"), Some(Length::Em(-0.5)));
        assert_eq!(length("12"), None);
        assert_eq!(length("1e3px"), None);
        let c = |r, g, b, a| Some(Color { r, g, b, a });
        assert_eq!(color("#abc"), c(0xaa, 0xbb, 0xcc, 255));
        assert_eq!(color("#11223380"), c(0x11, 0x22, 0x33, 0x80));
        assert_eq!(color("rgb(255, 0, 50%)"), c(255, 0, 128, 255));
        assert_eq!(color("hsl(0, 100%, 50%)"), c(255, 0, 0, 255));
        assert_eq!(color("hsl(120deg 100% 25%)"), c(0, 128, 0, 255));
        assert_eq!(color("hsla(240, 100%, 50%, .5)"), c(0, 0, 255, 128));
        assert_eq!(color("hsl(-.5turn 50% 50% / 25%)"), c(64, 191, 191, 64));
        assert_eq!(color("hsl(30, 0%, 100%)"), c(255, 255, 255, 255));
        assert_eq!(color("hsl(1x, 0%, 0%)"), None);
        assert_eq!(color("rgba(0 0 0 / 0.5)"), c(0, 0, 0, 128));
        assert_eq!(color("rebeccapurple"), c(0x66, 0x33, 0x99, 255));
        assert_eq!(color("#ab"), None);
        assert_eq!(color("#ффф"), None);
        assert_eq!(page_size("letter landscape"), Some(Some((792.0, 612.0))));
        assert_eq!(
            page_size("100mm 50mm"),
            Some(Some((100.0 * 72.0 / 25.4, 50.0 * 72.0 / 25.4)))
        );
        assert_eq!(page_size("a4 a5"), Some(Some((419.53, 595.28))));
    }

    #[test]
    fn never_panics() {
        let src = "@media print { p > .a, #b { margin: 1px 2em; font: bold 12px/1.2 \"Я\", serif } } \
                   @page { size: A4; @top-center { content: 'x' } margin: 1cm } \
                   td { border: 1px solid rgb(1,2,3); color: #fff !important; background: url('a;b') }";
        for end in (0..=src.len()).filter(|&e| src.is_char_boundary(e)) {
            sheet(&src[..end]);
        }
        for junk in [
            "{", "}", "@", "@media", "@media {", "a{b:", "a{:}", "\\", "'", "(", "/*",
        ] {
            sheet(junk);
            decls(junk);
        }
        let deep = "@media print {".repeat(10_000);
        sheet(&deep);
    }
}

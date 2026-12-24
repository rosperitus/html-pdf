//! HTML + CSS to paginated PDF.
//!
//! ```no_run
//! let data = std::fs::read("NotoSans-Regular.ttf")?;
//! let opts = html_pdf::Options::new(vec![html_pdf::Font::new(&data)?]);
//! let pdf = html_pdf::render("<h1>Привет</h1><p>Текст</p>", &opts)?;
//! std::fs::write("out.pdf", pdf)?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod bidi;
mod crypt;
mod css;
mod error;
mod font;
mod html;
mod hyphen;
mod image;
mod layout;
mod pdf;
mod style;
mod subset;
mod svg;
mod tags;
mod webp;

pub use error::{Error, Result};

/// Compiles the Rust examples in README.md as doctests.
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
pub struct ReadmeDoctests;
pub use font::Font;

use std::collections::HashMap;
use std::rc::Rc;

use css::Length;
use layout::Item;

/// Guards against runaway output from absurd lengths in the input.
const MAX_PAGES: usize = 100_000;
/// Items of `position: fixed` content copied onto pages, over all pages.
const MAX_FIXED_COPIES: usize = 200_000;

/// Returns the bytes behind a resource URL, or `None` if it is unavailable.
pub type Loader<'a> = Box<dyn Fn(&str) -> Option<Vec<u8>> + 'a>;

pub struct Options<'a> {
    /// Fonts to lay out with. CSS `font-family` picks among them by family
    /// name; families not found here, including generic ones like
    /// `sans-serif`, fall back to the family of the first font. A character
    /// the chosen font lacks comes from another font here that has it, and
    /// fonts that draw nothing are left out of the PDF.
    pub fonts: Vec<Font<'a>>,
    /// Page width and height in points, unless the document sets `@page { size }`.
    pub page_size: (f32, f32),
    /// Top, right, bottom, left page margins in points, unless the document sets `@page { margin }`.
    pub margin: [f32; 4],
    /// Loads `<img src>` values other than `data:` URIs and
    /// `<link rel="stylesheet" href>` files, for example from disk. The
    /// attribute value comes as written. JPEG, PNG, GIF, WebP and SVG are supported; images
    /// and stylesheets that fail to load or decode are left out.
    pub resources: Option<Loader<'a>>,
    /// Password protection: AES-128, PDF 1.6 and later readers.
    pub encryption: Option<Encryption>,
    /// Writes PDF/A-2b for archiving, or PDF/A-3b when the document has
    /// attachments: XMP metadata, an sRGB output intent, a file identifier.
    /// PDF/A forbids encryption: both together are [`Error::Options`].
    pub pdfa: bool,
    /// Writes a tagged PDF: headings, paragraphs, lists, tables, figures
    /// with their `alt` and links in a structure tree, for screen readers
    /// and reflow; backgrounds, borders and page-margin boxes as artifacts.
    pub tagged: bool,
}

/// Passwords and permissions of an encrypted PDF.
#[derive(Clone, Debug, Default)]
pub struct Encryption {
    /// Needed to open the document; empty opens it without asking.
    pub user_password: String,
    /// Lifts the restrictions below; empty means the user password.
    pub owner_password: String,
    pub allow_print: bool,
    pub allow_copy: bool,
    pub allow_modify: bool,
}

impl Encryption {
    /// The `/P` permission bits (ISO 32000-1 §7.6.3.2, Table 22).
    fn permissions(&self) -> u32 {
        let mut p = 0;
        if self.allow_print {
            p |= 1 << 2 | 1 << 11;
        }
        if self.allow_modify {
            p |= 1 << 3 | 1 << 5 | 1 << 8 | 1 << 10;
        }
        if self.allow_copy {
            p |= 1 << 4;
        }
        // Text extraction for accessibility stays allowed.
        p | 1 << 9
    }
}

impl<'a> Options<'a> {
    /// A4 with 1 cm margins.
    pub fn new(fonts: Vec<Font<'a>>) -> Self {
        let cm = 72.0 / 2.54;
        Options {
            fonts,
            page_size: (595.28, 841.89),
            margin: [cm; 4],
            resources: None,
            encryption: None,
            pdfa: false,
            tagged: false,
        }
    }
}

/// Items sorted onto pages, each page with the clips open around its items.
struct Pager {
    pages: Vec<Vec<Item>>,
    /// Ids of the clips open on each page so far, outermost first.
    clips: Vec<Vec<usize>>,
    /// Clips open at this point of the item stream: id and [`Item::Clip`].
    open: Vec<(usize, Item)>,
    next_clip: usize,
    /// Page-area origin on the page: left and top margins.
    offset: (f32, f32),
    /// Vertical shift of the first page's items.
    first_dy: f32,
    page_h: f32,
}

impl Pager {
    fn page(&self, y: f32) -> usize {
        (y / self.page_h).floor().max(0.0) as usize
    }

    /// Vertical shift from layout to page coordinates on page `p`.
    fn dy(&self, p: usize) -> f32 {
        if p == 0 {
            self.first_dy
        } else {
            self.offset.1 - p as f32 * self.page_h
        }
    }

    /// Whether clip `c` covers page `p`; an empty clip covers none.
    fn reaches(&self, c: &Item, p: usize) -> bool {
        match c {
            Item::Clip { y, h, .. } if *h > 0.0 => {
                (self.page(*y)..=self.page(y + h - 0.01)).contains(&p)
            }
            _ => false,
        }
    }

    /// Puts `item`, in page-area coordinates, on page `p`, inside the clips
    /// open now: those not yet open on the page open there first, cut to
    /// the page, and those no longer open close.
    fn put(&mut self, p: usize, item: Item) -> Result<()> {
        if p >= MAX_PAGES {
            return Err(Error::TooManyPages);
        }
        // Content on a page an open clip does not reach is clipped away;
        // link targets and outline entries draw nothing and stay.
        let ink = !matches!(
            item,
            Item::Anchor { .. } | Item::Heading { .. } | Item::Mark { .. }
        );
        if ink && self.open.iter().any(|(_, c)| !self.reaches(c, p)) {
            return Ok(());
        }
        if self.pages.len() <= p {
            self.pages.resize_with(p + 1, Vec::new);
            self.clips.resize_with(p + 1, Vec::new);
        }
        let ml = self.offset.0;
        let dy = self.dy(p);
        let cuts: Vec<Item> = self.open.iter().map(|(_, c)| self.cut(c, p)).collect();
        let (Some(list), Some(have)) = (self.pages.get_mut(p), self.clips.get_mut(p)) else {
            return Ok(());
        };
        let same = have
            .iter()
            .zip(&self.open)
            .take_while(|(a, (b, _))| *a == b)
            .count();
        while have.len() > same {
            have.pop();
            list.push(Item::Unclip);
        }
        for ((id, _), cut) in self.open.iter().zip(cuts).skip(same) {
            list.push(cut.shifted(ml, dy));
            have.push(*id);
        }
        list.push(item.shifted(ml, dy));
        Ok(())
    }

    /// The part of clip `c` on page `p`, square where a page edge cuts it.
    fn cut(&self, c: &Item, p: usize) -> Item {
        let Item::Clip { x, y, w, h, radii } = *c else {
            return c.clone();
        };
        let top = p as f32 * self.page_h;
        let (y0, y1) = (y.max(top), (y + h).min(top + self.page_h));
        let (first, last) = (y0 <= y + 0.01, y1 >= y + h - 0.01);
        let [tl, tr, br, bl] = radii;
        let keep = |r: [f32; 2], on: bool| if on { r } else { [0.0; 2] };
        Item::Clip {
            x,
            y: y0,
            w,
            h: (y1 - y0).max(0.0),
            radii: [
                keep(tl, first),
                keep(tr, first),
                keep(br, last),
                keep(bl, last),
            ],
        }
    }

    /// The pages, with every clip closed.
    fn finish(mut self) -> Vec<Vec<Item>> {
        for (list, have) in self.pages.iter_mut().zip(&self.clips) {
            list.extend(have.iter().map(|_| Item::Unclip));
        }
        self.pages
    }
}

/// A page margin in points; `along` is the page side it is a percentage of.
fn page_margin(len: Option<Length>, along: f32) -> Option<f32> {
    match len? {
        Length::Pt(v) => Some(v),
        Length::Em(v) | Length::Rem(v) => Some(v * 12.0),
        Length::Percent(p) => Some(p * along / 100.0),
        Length::Auto => None,
    }
}

/// Top and bottom margins of the first page: `base`, unless `@page :first`
/// sets them.
fn first_margins(rule: &css::PageRule, base: (f32, f32), ph: f32) -> (f32, f32) {
    rule.selected
        .iter()
        .filter(|(side, _)| *side == css::PageSide::First)
        .fold(base, |(t, b), (_, r)| {
            (
                page_margin(r.margin[0], ph).unwrap_or(t),
                page_margin(r.margin[2], ph).unwrap_or(b),
            )
        })
}

/// Left and right margins of page `index`: `base`, unless an `@page
/// :first`, `:left` or `:right` rule for it sets them.
fn side_margins(rule: &css::PageRule, index: usize, base: (f32, f32), pw: f32) -> (f32, f32) {
    rule.layers(index).skip(1).fold(base, |(l, r), layer| {
        (
            page_margin(layer.margin[3], pw).unwrap_or(l),
            page_margin(layer.margin[1], pw).unwrap_or(r),
        )
    })
}

/// Per position, the margin box of the strongest `@page` rule for page
/// `index` that has one there.
fn page_boxes(rule: &css::PageRule, index: usize) -> [Option<&css::MarginBox>; 6] {
    let mut shown = [None; 6];
    for layer in rule.layers(index) {
        for b in &layer.boxes {
            if let Some(slot) = shown.get_mut(b.at) {
                *slot = Some(b);
            }
        }
    }
    shown
}

/// Text of a page-margin box on page `page` of `pages`.
/// `strings` holds, per `string-set` name, its first and last value on the page.
fn margin_text(
    content: &[css::Content],
    page: usize,
    pages: usize,
    strings: &HashMap<String, [String; 2]>,
) -> String {
    content
        .iter()
        .map(|c| match c {
            css::Content::Text(t) => t.clone(),
            css::Content::Page => page.to_string(),
            css::Content::Pages => pages.to_string(),
            css::Content::Named { name, last } => strings
                .get(name)
                .and_then(|v| v.get(usize::from(*last)))
                .cloned()
                .unwrap_or_default(),
            css::Content::Attr(_)
            | css::Content::Counter { .. }
            | css::Content::TargetPage { .. }
            | css::Content::Leader(_)
            | css::Content::Own => String::new(),
        })
        .collect()
}

/// For each page, every `string-set` name with its first and last value
/// there: the last one set before the page, then the page's own.
fn running_strings(pages: &[Page]) -> Vec<HashMap<String, [String; 2]>> {
    let mut carried: HashMap<String, String> = HashMap::new();
    pages
        .iter()
        .map(|page| {
            let mut marks: Vec<(f32, &str, &str)> = page
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Mark { y, name, value } => Some((*y, name.as_str(), value.as_str())),
                    _ => None,
                })
                .collect();
            marks.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut strings: HashMap<String, [String; 2]> = carried
                .iter()
                .map(|(k, v)| (k.clone(), [v.clone(), v.clone()]))
                .collect();
            let mut seen = std::collections::HashSet::new();
            for &(_, name, value) in &marks {
                let entry = strings.entry(name.to_owned()).or_default();
                if seen.insert(name) {
                    entry[0] = value.to_owned();
                }
                entry[1] = value.to_owned();
                carried.insert(name.to_owned(), value.to_owned());
            }
            strings
        })
        .collect()
}

/// Where an `href` points: `#id` to an element on some page, anything else
/// to a URI. Empty, unknown `#id` and `javascript:` links go nowhere.
fn link_target(
    href: &str,
    anchors: &std::collections::HashMap<&str, (usize, f32)>,
) -> Option<pdf::Target> {
    let href = href.trim();
    if let Some(id) = href.strip_prefix('#') {
        return anchors.get(id).map(|&(p, y)| pdf::Target::Page(p, y));
    }
    let scheme = href.get(..11).unwrap_or("");
    if href.is_empty() || scheme.eq_ignore_ascii_case("javascript:") {
        return None;
    }
    Some(pdf::Target::Uri(href.to_owned()))
}

/// A document laid out and cut into pages, before it becomes PDF.
struct Paged {
    pages: Vec<Page>,
    images: Vec<image::Image>,
    styled: style::Styled,
    /// The `@page` rule of each named page in use, indexed by [`Page::rule`].
    rules: Vec<css::PageRule>,
    /// PDF document information from `<title>` and `<meta>`, and `<html lang>`.
    info: Vec<(&'static str, String)>,
    lang: Option<String>,
    attachments: Vec<pdf::Attachment>,
    dom: html::Dom,
}

/// Most bytes of attached files.
const MAX_ATTACHED: usize = 256 << 20;

/// Files named by `<link rel=attachment href>`, loaded through `resolve`,
/// as WeasyPrint does: name from the path, description from `title`.
fn attachments(dom: &html::Dom, resolve: layout::Resolve) -> Vec<pdf::Attachment> {
    let mut out: Vec<pdf::Attachment> = Vec::new();
    let mut total = 0usize;
    for id in 0..dom.nodes.len() {
        let Some(el) = dom.element(id).filter(|e| e.tag == "link") else {
            continue;
        };
        let rel = el.attr("rel").unwrap_or_default().to_ascii_lowercase();
        if !rel.split_whitespace().any(|r| r == "attachment") {
            continue;
        }
        let Some(href) = el.attr("href").map(str::trim).filter(|h| !h.is_empty()) else {
            continue;
        };
        let Some(data) = image::data_uri(href).or_else(|| resolve(href)) else {
            continue;
        };
        total = total.saturating_add(data.len());
        if total > MAX_ATTACHED {
            break;
        }
        let base = if href.starts_with("data:") {
            "attachment".to_owned()
        } else {
            href.rsplit(['/', '\\']).next().unwrap_or(href).to_owned()
        };
        // Names in the PDF name tree are unique.
        let mut name = base.clone();
        let mut n = 1;
        while out.iter().any(|a| a.name == name) {
            n += 1;
            name = format!("{n}-{base}");
        }
        let description = el.attr("title").map(str::to_owned);
        out.push(pdf::Attachment {
            name,
            description,
            data,
        });
    }
    out
}

/// `<title>` and `<meta name>` contents as PDF document information.
fn doc_info(dom: &html::Dom) -> Vec<(&'static str, String)> {
    let mut info: Vec<(&'static str, String)> = Vec::new();
    let clean = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    for (id, node) in dom.nodes.iter().enumerate() {
        let Some(el) = dom.element(id) else {
            continue;
        };
        let entry = match el.tag.as_str() {
            "title" => {
                let text: String = node
                    .children
                    .iter()
                    .filter_map(|&c| match &dom.nodes.get(c)?.data {
                        html::NodeData::Text(t) => Some(t.as_str()),
                        _ => None,
                    })
                    .collect();
                Some(("Title", text))
            }
            "meta" => {
                let key = match el.attr("name").map(str::to_ascii_lowercase).as_deref() {
                    Some("author") => Some("Author"),
                    Some("description") => Some("Subject"),
                    Some("keywords") => Some("Keywords"),
                    Some("generator") => Some("Creator"),
                    _ => None,
                };
                key.zip(el.attr("content").map(str::to_owned))
            }
            _ => None,
        };
        // The first of each wins, as browsers take the first <title>.
        if let Some((key, value)) = entry
            && !info.iter().any(|(k, _)| *k == key)
        {
            let value = clean(&value);
            if !value.is_empty() {
                info.push((key, value));
            }
        }
    }
    info
}

struct Page {
    /// Items in points from the page's top-left corner.
    items: Vec<Item>,
    size: (f32, f32),
    /// Top, right, bottom, left, as `:first`, `:left` and `:right` leave them.
    margin: [f32; 4],
    rule: usize,
}

/// Most runs of differently named pages laid out apart; later ones join the last.
const MAX_RUNS: usize = 1000;

/// Lays `html` out once, and again with the pages that `target-counter()`
/// found when it is used.
/// ponytail: page numbers of other widths may move targets; a third pass would settle them
#[cfg(test)]
fn paginate(html: &str, opts: &Options) -> Result<Paged> {
    paginate_in(html, opts, &opts.fonts)
}

fn paginate_in(html: &str, opts: &Options, fonts: &[Font]) -> Result<Paged> {
    let targets = style::Targets::default();
    let paged = paginate_with(html, opts, fonts, &targets)?;
    if !targets.used.get() {
        return Ok(paged);
    }
    let mut pages = std::collections::HashMap::new();
    for (p, page) in paged.pages.iter().enumerate() {
        for item in &page.items {
            if let Item::Anchor { id, .. } = item {
                let n = i64::try_from(p).unwrap_or(i64::MAX).saturating_add(1);
                pages.entry(id.clone()).or_insert(n);
            }
        }
    }
    let targets = style::Targets {
        pages,
        ..Default::default()
    };
    paginate_with(html, opts, fonts, &targets)
}

fn paginate_with(
    html: &str,
    opts: &Options,
    fonts: &[Font],
    targets: &style::Targets,
) -> Result<Paged> {
    if fonts.is_empty() {
        return Err(Error::Font("no fonts given".into()));
    }
    let mut dom = html::parse(html);
    let none = |_: &str| None;
    let resolve: layout::Resolve = opts.resources.as_deref().unwrap_or(&none);
    let mut styled = style::cascade(&dom, resolve);
    style::insert_pseudos(&mut dom, &mut styled, targets);

    // Each run of content on one named page is laid out on its own, with
    // the rest of the document left out: a change of page is a page break.
    let Runs {
        names: runs,
        of_run,
        mixed,
    } = page_runs(&dom, &styled.styles);
    let mut names: Vec<Option<Rc<str>>> = Vec::new();
    let mut rules = Vec::new();
    let mut pages: Vec<Page> = Vec::new();
    let mut images = Vec::new();
    let kept: Vec<(usize, Vec<usize>)> = mixed
        .iter()
        .filter_map(|&m| Some((m, dom.nodes.get(m)?.children.clone())))
        .collect();
    for (k, name) in runs.iter().enumerate() {
        if runs.len() > 1 {
            for (m, children) in &kept {
                if let Some(node) = dom.nodes.get_mut(*m) {
                    node.children = children
                        .iter()
                        .copied()
                        .filter(|&c| of_run.get(c).is_none_or(|r| r.is_none_or(|r| r == k)))
                        .collect();
                }
            }
        }
        let rule = match names.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                names.push(name.clone());
                rules.push(styled.page.named(name.as_deref()));
                rules.len() - 1
            }
        };
        let Some(page_rule) = rules.get(rule) else {
            continue;
        };
        let (run, run_images) = paginate_run(
            &dom,
            &styled.styles,
            (opts, fonts),
            resolve,
            (page_rule, rule),
            pages.len(),
        )?;
        // A run that draws nothing makes no page of its own.
        if runs.len() > 1 && run.iter().all(|p| p.items.is_empty()) {
            continue;
        }
        let base = images.len();
        images.extend(run_images);
        for mut page in run {
            for item in &mut page.items {
                if let Item::Image { image, .. } = item {
                    *image += base;
                }
            }
            if pages.len() >= MAX_PAGES {
                return Err(Error::TooManyPages);
            }
            pages.push(page);
        }
    }
    for (m, children) in kept {
        if let Some(node) = dom.nodes.get_mut(m) {
            node.children = children;
        }
    }
    if pages.is_empty() {
        let rule = styled.page.named(None);
        let (pw, ph) = rule.size.unwrap_or(opts.page_size);
        pages.push(Page {
            items: Vec::new(),
            size: (pw, ph),
            margin: opts.margin,
            rule: rules.len(),
        });
        rules.push(rule);
    }
    let lang = dom
        .element(html::HTML)
        .and_then(|e| e.attr("lang"))
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned);
    Ok(Paged {
        pages,
        images,
        styled,
        rules,
        info: doc_info(&dom),
        lang,
        attachments: attachments(&dom, resolve),
        dom,
    })
}

/// Which named page each part of the document goes on.
struct Runs {
    /// Page name of each run, in order.
    names: Vec<Option<Rc<str>>>,
    /// Run of each node whose subtree is on one page; `None` for nodes on
    /// every run's pages.
    of_run: Vec<Option<usize>>,
    /// Nodes whose children go on several runs; every run keeps them.
    /// ponytail: such a box is laid out again in each run, its margins,
    /// borders and padding repeated
    mixed: Vec<usize>,
}

fn page_runs(dom: &html::Dom, styles: &[style::Style]) -> Runs {
    #[derive(Clone, PartialEq)]
    enum On {
        /// Draws nothing, or nothing that needs a page.
        Any,
        One(Option<Rc<str>>),
        Several,
    }
    let n = dom.nodes.len();
    let mut on = vec![On::Any; n];
    // Children follow their parents in the arena.
    for id in (0..n).rev() {
        let (Some(node), Some(s)) = (dom.nodes.get(id), styles.get(id)) else {
            continue;
        };
        let own = match &node.data {
            html::NodeData::Element(_) if s.display == css::Display::None => continue,
            html::NodeData::Element(_) => On::One(s.page.clone()),
            html::NodeData::Text(t) if !t.trim().is_empty() => On::One(s.page.clone()),
            _ => On::Any,
        };
        let mut all = own;
        for c in &node.children {
            all = match (all, on.get(*c).cloned().unwrap_or(On::Any)) {
                (a, On::Any) => a,
                (On::Any, b) => b,
                (On::One(a), On::One(b)) if a == b => On::One(a),
                _ => On::Several,
            };
        }
        if let Some(slot) = on.get_mut(id) {
            *slot = all;
        }
    }
    let mut names = Vec::new();
    let mut of_run = vec![None; n];
    let mut mixed = Vec::new();
    let mut stack = vec![0];
    while let Some(id) = stack.pop() {
        match on.get(id) {
            Some(On::Several) => {
                mixed.push(id);
                if let Some(node) = dom.nodes.get(id) {
                    stack.extend(node.children.iter().rev());
                }
            }
            Some(On::One(name)) => {
                if names.last() != Some(name) && names.len() < MAX_RUNS {
                    names.push(name.clone());
                }
                if let Some(slot) = of_run.get_mut(id) {
                    *slot = Some(names.len().saturating_sub(1));
                }
            }
            _ => {}
        }
    }
    if names.is_empty() {
        names.push(None);
    }
    Runs {
        names,
        of_run,
        mixed,
    }
}

/// Lays out `dom` on pages of `rule` (number `index` in [`Paged::rules`]),
/// the first of them page `first` of the document.
fn paginate_run(
    dom: &html::Dom,
    styles: &[style::Style],
    (opts, fonts): (&Options, &[Font]),
    resolve: layout::Resolve,
    (rule, index): (&css::PageRule, usize),
    first: usize,
) -> Result<(Vec<Page>, Vec<image::Image>)> {
    let (pw, ph) = rule.size.unwrap_or(opts.page_size);
    let [mt, mr, mb, ml] = std::array::from_fn(|i| {
        let along = if i % 2 == 0 { ph } else { pw };
        page_margin(rule.margin[i], along).unwrap_or(opts.margin[i])
    });
    let page_h = (ph - mt - mb).max(1.0);
    // A first page with its own, larger top or bottom margin has a shorter
    // page area: its content starts that much further down the first page.
    // ponytail: a first page taller than the others leaves the extra room unused
    let (mt0, mb0) = if first == 0 {
        first_margins(rule, (mt, mb), ph)
    } else {
        (mt, mb)
    };
    let first_top = (page_h - (ph - mt0 - mb0)).clamp(0.0, page_h * 0.9);
    let lay = layout::layout_from(
        dom,
        styles,
        fonts,
        (pw - ml - mr).max(0.0),
        page_h,
        first_top,
        resolve,
    );

    // Items sorted onto pages; a rect crossing page boundaries is cut into pieces.
    let page = |y: f32| (y / page_h).floor().max(0.0) as usize;
    let mut pager = Pager {
        pages: Vec::new(),
        clips: Vec::new(),
        open: Vec::new(),
        next_clip: 0,
        offset: (ml, mt),
        first_dy: mt0 - first_top,
        page_h,
    };
    // Shadow pieces past the last page so far wait to see if content reaches it.
    let mut late = Vec::new();
    for item in lay.items {
        match item {
            Item::Rect { y, w, h, color, .. } | Item::Dashed { y, w, h, color, .. }
                if color.a > 0 && h > 0.0 && w > 0.0 =>
            {
                for p in page(y)..=page(y + h - 0.01) {
                    let top = p as f32 * page_h;
                    let (y0, y1) = (y.max(top), (y + h).min(top + page_h));
                    // A sliver left by rounding at a page edge would print as zero height.
                    if y1 - y0 < 0.01 {
                        continue;
                    }
                    let mut piece = item.clone();
                    if let Item::Rect { y, h, .. } | Item::Dashed { y, h, .. } = &mut piece {
                        (*y, *h) = (y0, y1 - y0);
                    }
                    pager.put(p, piece)?;
                }
            }
            Item::Round {
                x,
                y,
                w,
                h,
                radii,
                color,
                ring,
                shadow,
            } if color.a > 0 && h > 0.0 && w > 0.0 => {
                // Pieces cut at a page edge lose the corners and border there.
                let (first_page, last_page) = (page(y), page(y + h - 0.01));
                for p in first_page..=last_page {
                    let top = p as f32 * page_h;
                    // Only real page breaks cut: a shadow may reach above the first page.
                    let y0 = if p == first_page { y } else { y.max(top) };
                    let y1 = if p == last_page {
                        y + h
                    } else {
                        (y + h).min(top + page_h)
                    };
                    if y1 - y0 < 0.01 {
                        continue;
                    }
                    let first = y0 <= y + 0.01;
                    let last = y1 >= y + h - 0.01;
                    let [tl, tr, br, bl] = radii;
                    let piece = Item::Round {
                        x,
                        y: y0,
                        w,
                        h: y1 - y0,
                        radii: [
                            if first { tl } else { [0.0; 2] },
                            if first { tr } else { [0.0; 2] },
                            if last { br } else { [0.0; 2] },
                            if last { bl } else { [0.0; 2] },
                        ],
                        color,
                        ring: ring.map(|[t, r, b, l]| {
                            [
                                if first { t } else { 0.0 },
                                r,
                                if last { b } else { 0.0 },
                                l,
                            ]
                        }),
                        shadow,
                    };
                    if shadow && p >= pager.pages.len() {
                        late.push((p, piece));
                    } else {
                        pager.put(p, piece)?;
                    }
                }
            }
            Item::Background {
                x,
                y,
                w,
                h,
                radii,
                fill,
                alpha,
            } if alpha > 0 && h > 0.0 && w > 0.0 => {
                // Each page gets its part, square where a page edge cuts it.
                for p in page(y)..=page(y + h - 0.01) {
                    let top = p as f32 * page_h;
                    let (y0, y1) = (y.max(top), (y + h).min(top + page_h));
                    if y1 - y0 < 0.01 {
                        continue;
                    }
                    let (first, last) = (y0 <= y + 0.01, y1 >= y + h - 0.01);
                    let [tl, tr, br, bl] = radii;
                    let keep = |r: [f32; 2], on: bool| if on { r } else { [0.0; 2] };
                    let piece = Item::Background {
                        x,
                        y: y0,
                        w,
                        h: y1 - y0,
                        radii: [
                            keep(tl, first),
                            keep(tr, first),
                            keep(br, last),
                            keep(bl, last),
                        ],
                        fill: fill.clone(),
                        alpha,
                    };
                    pager.put(p, piece)?;
                }
            }
            Item::Text { y, color, .. } if color.a > 0 => pager.put(page(y), item)?,
            Item::Image { y, .. }
            | Item::Link { y, .. }
            | Item::Anchor { y, .. }
            | Item::Mark { y, .. }
            | Item::Heading { y, .. } => pager.put(page(y), item)?,
            Item::Clip { .. } => {
                pager.open.push((pager.next_clip, item));
                pager.next_clip += 1;
            }
            Item::Unclip => {
                pager.open.pop();
            }
            _ => {}
        }
    }
    for (p, piece) in late {
        let dy = pager.dy(p);
        if let Some(list) = pager.pages.get_mut(p) {
            // Under everything else on the page.
            list.insert(0, piece.shifted(ml, dy));
        }
    }
    let mut pages = pager.finish();
    if pages.is_empty() {
        pages.push(Vec::new());
    }
    // `position: fixed` repeats on every page, over the content; a cap on
    // the copies keeps thousands of fixed boxes on thousands of pages small.
    let per_page = MAX_FIXED_COPIES / pages.len().max(1);
    let fixed: Vec<Item> = lay
        .fixed
        .iter()
        .filter(|i| {
            !matches!(
                i,
                Item::Anchor { .. } | Item::Heading { .. } | Item::Mark { .. }
            )
        })
        .take(per_page)
        .map(|i| i.clone().shifted(ml, mt))
        .collect();
    if !fixed.is_empty() {
        for (p, page) in pages.iter_mut().enumerate() {
            // The first page's area may start lower.
            let dy = if p == 0 { mt0 - mt } else { 0.0 };
            page.extend(fixed.iter().map(|i| i.clone().shifted(0.0, dy)));
        }
    }
    // `@page :left` / `:right` / `:first` left margins move the page area.
    // ponytail: its width stays the one the plain @page margins give
    for (p, items) in pages.iter_mut().enumerate() {
        let dx = side_margins(rule, first + p, (ml, mr), pw).0 - ml;
        if dx != 0.0 {
            for item in items.iter_mut() {
                item.shift(dx, 0.0);
            }
        }
    }
    let pages = pages
        .into_iter()
        .enumerate()
        .map(|(p, items)| {
            let (l, r) = side_margins(rule, first + p, (ml, mr), pw);
            let (t, b) = if p == 0 { (mt0, mb0) } else { (mt, mb) };
            Page {
                items,
                size: (pw, ph),
                margin: [t, r, b, l],
                rule: index,
            }
        })
        .collect();
    Ok((pages, lay.images))
}

/// Font files named by `@font-face` rules, loaded through `resources`, with the rules.
fn font_face_data(html: &str, opts: &Options) -> Vec<(Vec<u8>, css::FontFace)> {
    let lower = html.to_ascii_lowercase();
    if !lower.contains("@font-face") && !lower.contains("<link") {
        return Vec::new();
    }
    let none = |_: &str| None;
    let resolve: layout::Resolve = opts.resources.as_deref().unwrap_or(&none);
    let styled = style::cascade(&html::parse(html), resolve);
    styled
        .font_faces
        .into_iter()
        .filter_map(|face| {
            // The first source that loads as a TrueType font.
            let data = face.src.iter().find_map(|src| {
                let bytes = image::data_uri(src).or_else(|| resolve(src))?;
                Font::new(&bytes).is_ok().then_some(bytes)
            })?;
            Some((data, face))
        })
        .collect()
}

pub fn render(html: &str, opts: &Options) -> Result<Vec<u8>> {
    if opts.pdfa && opts.encryption.is_some() {
        return Err(Error::Options("PDF/A forbids encryption"));
    }
    // Fonts from @font-face join the given ones, named as the rule says.
    let loaded = font_face_data(html, opts);
    let fonts: std::borrow::Cow<[Font]> = if loaded.is_empty() {
        std::borrow::Cow::Borrowed(&opts.fonts)
    } else {
        let mut fonts = opts.fonts.clone();
        for (data, face) in &loaded {
            let Ok(mut f) = Font::new(data) else {
                continue;
            };
            f.family.clone_from(&face.family);
            f.weight = face.weight.unwrap_or(f.weight);
            f.italic = face.italic.unwrap_or(f.italic);
            fonts.push(f);
        }
        std::borrow::Cow::Owned(fonts)
    };
    let fonts = &*fonts;
    let Paged {
        pages,
        images,
        styled,
        rules,
        info,
        lang,
        attachments,
        dom,
    } = paginate_in(html, opts, fonts)?;
    // `#id` targets; the first element with an id wins, as in a browser.
    let mut anchors: std::collections::HashMap<&str, (usize, f32)> = Default::default();
    for (p, page) in pages.iter().enumerate() {
        for item in &page.items {
            if let Item::Anchor { y, id } = item {
                anchors.entry(id.as_str()).or_insert((p, *y));
            }
        }
    }

    let mut doc = pdf::Document::new(fonts);
    doc.info = info;
    doc.lang = lang;
    doc.attachments = attachments;
    doc.pdfa = opts.pdfa;
    doc.tagged = opts.tagged;
    if let Some(e) = &opts.encryption {
        doc.encrypt(&e.user_password, &e.owner_password, e.permissions());
    }
    for img in images {
        doc.add_image(img);
    }
    let faces: Vec<_> = fonts
        .iter()
        .map(|f| (f.family.as_str(), f.weight, f.italic))
        .collect();
    let root = styled
        .styles
        .get(html::HTML)
        .cloned()
        .unwrap_or_else(style::Style::initial);
    // Every margin box of every @page rule, styled once.
    let boxes: Vec<_> = rules
        .iter()
        .flat_map(|r| std::iter::once(r).chain(r.selected.iter().map(|(_, r)| r)))
        .flat_map(|r| r.boxes.iter())
        .map(|b| {
            let s = style::margin_box(&root, &b.decls);
            let font = layout::pick(&faces, &s.font_family, s.font_weight, s.italic);
            (b, s, font)
        })
        .collect();
    let count = pages.len();
    let strings = running_strings(&pages);
    for (index, page) in pages.iter().enumerate() {
        let strings = strings.get(index).cloned().unwrap_or_default();
        let (pw, ph) = page.size;
        let [mt, mr, mb, ml] = page.margin;
        doc.add_page(pw, ph);
        let shown = rules
            .get(page.rule)
            .map(|r| page_boxes(r, index))
            .unwrap_or_default();
        let page_boxes = boxes
            .iter()
            .filter(|(b, _, _)| shown.iter().flatten().any(|s| std::ptr::eq(*s, *b)));
        for (b, s, font) in page_boxes {
            let text = margin_text(&b.content, index + 1, count, &strings);
            let Some(f) = fonts
                .get(*font)
                .filter(|_| !text.is_empty() && s.color.a > 0)
            else {
                continue;
            };
            let w = f.measure(&text, s.font_size);
            let x = match b.at % 3 {
                0 => ml,
                1 => (pw - w) / 2.0,
                _ => pw - mr - w,
            };
            // Centered vertically in the top or bottom margin.
            let (asc, desc, _) = f.vmetrics();
            let center = if b.at < 3 { mt / 2.0 } else { ph - mb / 2.0 };
            let baseline = center + (asc - desc) * s.font_size / 2000.0;
            let run = pdf::Text {
                font: *font,
                size: s.font_size,
                color: s.color,
                word_spacing: 0.0,
                char_spacing: 0.0,
                text: &text,
            };
            doc.mark(None);
            doc.text(x, baseline, &run);
        }
        for item in &page.items {
            // Tagged: content belongs to its element; the rest is an artifact.
            match item {
                Item::Text { node, .. } => doc.mark(*node),
                // An image with an empty `alt` is decoration.
                Item::Image { node, .. } => doc
                    .mark(node.filter(|&n| dom.element(n).and_then(|e| e.attr("alt")) != Some(""))),
                Item::Rect { .. }
                | Item::Round { .. }
                | Item::Dashed { .. }
                | Item::Background { .. } => doc.mark(None),
                _ => {}
            }
            match item {
                Item::Rect { x, y, w, h, color } => doc.rect(*x, *y, *w, *h, *color),
                Item::Round {
                    x,
                    y,
                    w,
                    h,
                    radii,
                    color,
                    ring,
                    ..
                } => doc.round_rect(*x, *y, *w, *h, *radii, *color, *ring),
                Item::Dashed {
                    x,
                    y,
                    w,
                    h,
                    color,
                    dotted,
                } => doc.dashed(*x, *y, *w, *h, *color, *dotted),
                Item::Image {
                    x,
                    y,
                    w,
                    h,
                    image,
                    radii,
                    alpha,
                    ..
                } => doc.image(*x, *y, *w, *h, *image, *radii, *alpha),
                Item::Clip { x, y, w, h, radii } => doc.clip(*x, *y, *w, *h, *radii),
                Item::Background {
                    x,
                    y,
                    w,
                    h,
                    radii,
                    fill,
                    alpha,
                } => doc.background((*x, *y, *w, *h), *radii, fill, *alpha),
                Item::Unclip => doc.unclip(),
                Item::Link {
                    x,
                    y,
                    w,
                    h,
                    href,
                    node,
                } => {
                    if let Some(target) = link_target(href, &anchors) {
                        doc.link(*x, *y, *w, *h, target, Some(*node));
                    }
                }
                Item::Heading { y, level, text } => doc.bookmark(*level, text, index, *y),
                Item::Anchor { .. } | Item::Mark { .. } | Item::Note { .. } => {}
                Item::Text {
                    x,
                    y,
                    font,
                    size,
                    color,
                    word_spacing,
                    letter_spacing,
                    text,
                    ..
                } => doc.text(
                    *x,
                    *y,
                    &pdf::Text {
                        font: *font,
                        size: *size,
                        color: *color,
                        word_spacing: *word_spacing,
                        char_spacing: *letter_spacing,
                        text,
                    },
                ),
            }
        }
    }
    if opts.tagged {
        doc.structure = tags::structure(&dom, &styled.styles, &doc.marks(), &doc.link_owners());
    }
    Ok(doc.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Text of a page in reading order, white space collapsed.
    fn page_text(items: &[Item]) -> String {
        let mut runs: Vec<(f32, f32, &str)> = items
            .iter()
            .filter_map(|i| match i {
                Item::Text { x, y, text, .. } => Some((*y, *x, text.as_str())),
                _ => None,
            })
            .collect();
        runs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let joined: Vec<&str> = runs.iter().map(|r| r.2).collect();
        joined
            .join(" ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Every `tests/fixtures/layout/*.html` states its expectation twice: in
    /// words in `<meta name="description">`, and for this test in
    /// `<meta name="pages">` (page count), `<meta name="page-N">` (text page
    /// N starts with), `<meta name="x" content="Word 130">` (the first run
    /// starting with Word is 130pt from the left of the content area) and
    /// `<meta name="row" content="A B">` (runs starting with A and B share a
    /// baseline).
    #[test]
    fn layout_fixtures() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/layout");
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "html"))
            .collect();
        files.sort();
        assert!(!files.is_empty());
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let src = std::fs::read_to_string(&path).unwrap();
            let dom = html::parse(&src);
            let metas: Vec<(&str, &str)> = (0..dom.nodes.len())
                .filter_map(|i| dom.element(i))
                .filter(|e| e.tag == "meta")
                .filter_map(|e| Some((e.attr("name")?, e.attr("content")?)))
                .collect();
            let meta = |key: &str| metas.iter().find(|m| m.0 == key).map(|m| m.1);
            assert!(meta("description").is_some(), "{name}: no description");
            let paged = paginate(&src, &opts).unwrap();
            let lefts: Vec<f32> = paged.pages.iter().map(|p| p.margin[3]).collect();
            let pages: Vec<Vec<Item>> = paged.pages.into_iter().map(|p| p.items).collect();
            // Page and position of the first run starting with `word`.
            let find = |word: &str| {
                pages.iter().enumerate().find_map(|(p, items)| {
                    items.iter().find_map(|i| match i {
                        Item::Text { x, y, text, .. } if text.trim_start().starts_with(word) => {
                            Some((p, x - lefts[p], *y))
                        }
                        _ => None,
                    })
                })
            };
            let want: usize = meta("pages")
                .and_then(|v| v.parse().ok())
                .unwrap_or_else(|| panic!("{name}: no pages meta"));
            assert_eq!(pages.len(), want, "{name}: page count");
            for (key, value) in &metas {
                match *key {
                    "x" => {
                        let (word, want) = value.rsplit_once(' ').unwrap();
                        let want: f32 = want.parse().unwrap();
                        let (_, x, _) = find(word).unwrap_or_else(|| panic!("{name}: no {word}"));
                        assert!(
                            (x - want).abs() < 0.5,
                            "{name}: {word} at x {x}, not {want}"
                        );
                    }
                    "row" => {
                        let at: Vec<_> = value
                            .split(' ')
                            .map(|w| find(w).unwrap_or_else(|| panic!("{name}: no {w}")))
                            .collect();
                        assert!(
                            at.iter()
                                .all(|a| a.0 == at[0].0 && (a.2 - at[0].2).abs() < 0.5),
                            "{name}: {value} not on one line: {at:?}"
                        );
                    }
                    _ => {}
                }
            }
            for (key, start) in &metas {
                let Some(n) = key.strip_prefix("page-") else {
                    continue;
                };
                let n: usize = n.parse().unwrap();
                let text = page_text(&pages[n - 1]);
                assert!(text.starts_with(start), "{name}: page {n} is {text:?}");
            }
        }
    }

    #[test]
    fn clips_balance_on_every_page() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let long = "word ".repeat(3000);
        let src = format!(
            "<div style='overflow: hidden; border-radius: 9pt'><div style='overflow: hidden'>{long}</div>\
             <div style='float: left'>f</div></div><p>after</p>"
        );
        let paged = paginate(&src, &opts).unwrap();
        assert!(paged.pages.len() > 2);
        for (i, page) in paged.pages.iter().enumerate() {
            let mut depth = 0i32;
            for item in &page.items {
                match item {
                    Item::Clip { .. } => depth += 1,
                    Item::Unclip => depth -= 1,
                    _ => {}
                }
                assert!(depth >= 0, "page {i}");
            }
            assert_eq!(depth, 0, "page {i}");
        }
        // Inner pages open both clips, square where the page cuts them.
        let clips: Vec<layout::Radii> = paged.pages[1]
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Clip { radii, .. } => Some(*radii),
                _ => None,
            })
            .collect();
        assert_eq!(clips, [[[0.0; 2]; 4], [[0.0; 2]; 4]]);
        let first = paged.pages[0].items.iter().find_map(|i| match i {
            Item::Clip { radii, .. } => Some(*radii),
            _ => None,
        });
        assert_eq!(first, Some([[9.0; 2], [9.0; 2], [0.0; 2], [0.0; 2]]));
    }

    #[test]
    fn first_page_margins() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let src = "<style>@page { size: 200pt 100pt; margin: 10pt } @page :first { margin: 50pt 10pt 20pt }
            body { margin: 0; line-height: 20pt } p { margin: 0 }
            .fix { position: fixed; top: 0 }</style><p>a</p><p>b</p><p>c</p><div class=fix>f</div>";
        let paged = paginate(src, &opts).unwrap();
        let [top, _, bottom, _] = paged.pages[0].margin;
        assert_eq!((top, bottom), (50.0, 20.0));
        let tops = |p: usize| -> Vec<(String, f32)> {
            paged.pages[p]
                .items
                .iter()
                .filter_map(|i| match i {
                    Item::Text { text, y, .. } => Some((text.clone(), *y)),
                    _ => None,
                })
                .collect()
        };
        // 30pt of page area on the first page: one 20pt line, starting 50pt down.
        let first = tops(0);
        assert_eq!(first.iter().filter(|t| t.0 != "f").count(), 1, "{first:?}");
        assert!(
            first.iter().any(|t| t.0 == "a" && t.1 > 50.0 && t.1 < 70.0),
            "{first:?}"
        );
        // Fixed boxes sit at the top of each page's own area.
        let fixed_y = |p: usize| tops(p).iter().find(|t| t.0 == "f").map(|t| t.1).unwrap();
        assert!((fixed_y(0) - fixed_y(1) - 40.0).abs() < 0.01);
        assert!(
            tops(1)
                .iter()
                .any(|t| t.0 == "b" && t.1 > 10.0 && t.1 < 30.0)
        );
    }

    #[test]
    fn named_pages() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        let jpeg = vec![
            0xFF, 0xD8, 0xFF, 0xC0, 0, 11, 8, 0, 20, 0, 40, 3, 1, 0x11, 0,
        ];
        opts.resources = Some(Box::new(move |src: &str| {
            (src != "x").then(|| jpeg.clone())
        }));
        let src = "<style>@page { size: 200pt 300pt; margin: 10pt; @top-left { content: 'base' } }
             @page Wide { size: 300pt 200pt; margin-left: 30pt; @top-left { content: 'wide' } }
             body { margin: 0 } .w { page: wide }</style>\
             <p>a<img src=a.jpg></p><div class=w>b<img src=b.jpg></div><p>c</p>";
        let paged = paginate(src, &opts).unwrap();
        let sizes: Vec<_> = paged.pages.iter().map(|p| (p.size, p.margin[3])).collect();
        assert_eq!(
            sizes,
            [
                ((200.0, 300.0), 10.0),
                ((300.0, 200.0), 30.0),
                ((200.0, 300.0), 10.0)
            ]
        );
        // Each run's images keep pointing at their own.
        let used: Vec<usize> = paged
            .pages
            .iter()
            .flat_map(|p| &p.items)
            .filter_map(|i| match i {
                Item::Image { image, .. } => Some(*image),
                _ => None,
            })
            .collect();
        assert_eq!((used, paged.images.len()), (vec![0, 1], 2));
        let wide = &paged.rules[paged.pages[1].rule];
        assert_eq!(
            page_boxes(wide, 1)[0].map(|b| b.content.clone()),
            Some(vec![css::Content::Text("wide".into())])
        );
        assert!(render(src, &opts).is_ok());
    }

    #[test]
    fn page_selectors() {
        let mut sheet = css::Sheet::default();
        css::parse_sheet(
            r#"@page { margin: 10pt 20pt; @bottom-center { content: counter(page) } @top-left { content: "Отчёт" } }
               @page :first { @bottom-center { content: none } @top-left { content: "Титул" } }
               @page :left { margin-left: 30pt; @bottom-left { content: "L" } }
               @page :right { @bottom-right { content: "R" } }
               @page chapter { margin: 0 } @page :blank { margin: 0 }"#,
            &mut sheet,
        );
        let page = &sheet.page;
        assert_eq!(page.selected.len(), 3);
        let texts = |index: usize| -> Vec<String> {
            page_boxes(page, index)
                .iter()
                .flatten()
                .map(|b| margin_text(&b.content, index + 1, 9, &HashMap::new()))
                .filter(|t| !t.is_empty())
                .collect()
        };
        // Pages count from 1, so the first is a right page.
        assert_eq!(texts(0), ["Титул", "R"]);
        assert_eq!(texts(1), ["Отчёт", "L", "2"]);
        assert_eq!(texts(2), ["Отчёт", "3", "R"]);
        assert_eq!(side_margins(page, 0, (20.0, 20.0), 100.0), (20.0, 20.0));
        assert_eq!(side_margins(page, 1, (20.0, 20.0), 100.0), (30.0, 20.0));
    }

    #[test]
    fn table_of_contents() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let src = "<style>@page { size: 200pt 300pt; margin: 10pt } body { margin: 0 }
             a { display: block } a::after { content: leader(dotted) target-counter(attr(href), page) }
             h1 { break-before: page }</style>
             <a href=#x>Start</a><a href=#nowhere>Lost</a><h1>a</h1><h1 id=x>b</h1>";
        let paged = paginate(src, &opts).unwrap();
        assert_eq!(paged.pages.len(), 3);
        let texts: Vec<(f32, &str)> = paged.pages[0]
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Text { x, text, .. } => Some((*x, text.as_str())),
                _ => None,
            })
            .collect();
        // Start, its dots, then 3 at the right edge; the unknown target shows no number.
        assert_eq!(texts[0].1, "Start");
        assert!(texts[1].1.starts_with(". . ."), "{texts:?}");
        assert_eq!(texts[2].1, "3");
        assert!(texts[2].0 > 175.0, "{texts:?}");
        assert!(texts.iter().all(|t| t.1 != "0"));
    }

    #[test]
    fn running_headers() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let src = "<style>@page { size: 200pt 300pt; margin: 10pt } body { margin: 0 }
             h1 { string-set: ch 'Ch. ' content() ' ' attr(title), none } h2 { string-set: s content(text) }
             .b { break-before: page }</style>
             <p>title</p><h1 class=b title=t>One</h1><h2>a</h2><h2>b</h2><p class=b>more</p><h1 class=b>Two</h1>";
        let paged = paginate(src, &opts).unwrap();
        let strings = running_strings(&paged.pages);
        let get = |p: usize, name: &str| strings[p].get(name).cloned();
        assert_eq!(get(0, "ch"), None);
        assert_eq!(get(1, "ch"), Some(["Ch. One t".into(), "Ch. One t".into()]));
        assert_eq!(get(1, "s"), Some(["a".into(), "b".into()]));
        // Carried over onto a page that sets nothing.
        assert_eq!(get(2, "s"), Some(["b".into(), "b".into()]));
        assert_eq!(get(3, "ch").map(|v| v[0].clone()), Some("Ch. Two".into()));
        let mut sheet = css::Sheet::default();
        css::parse_sheet(
            "@page { @top-left { content: string(ch) '|' string(s, last) } }",
            &mut sheet,
        );
        assert_eq!(
            margin_text(&sheet.page.boxes[0].content, 3, 4, &strings[1]),
            "Ch. One t|b"
        );
    }

    #[test]
    fn document_info() {
        let dom = html::parse(
            "<html lang=ru><title> Отчёт\n за год </title><title>second</title>\
             <meta name=Author content='Иван'><meta name=description content=''><meta name=keywords content='a, b'>",
        );
        assert_eq!(
            doc_info(&dom),
            [
                ("Title", "Отчёт за год".to_owned()),
                ("Author", "Иван".to_owned()),
                ("Keywords", "a, b".to_owned())
            ]
        );
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let opts = Options::new(vec![Font::new(noto).unwrap()]);
        let pdf = render("<html lang=ru><title>T</title><p>x", &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Lang <FEFF00720075>"), "{text}");
        assert!(text.contains("/DisplayDocTitle true"));
        assert!(text.contains("/Title <FEFF0054> /Producer (html_pdf) >>"));
        assert!(text.contains(" 0 R /Info "));
        let bare = render("<p>x", &opts).unwrap();
        assert!(!String::from_utf8_lossy(&bare).contains("/Info"));
    }

    #[test]
    fn tagged_output() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        let html = "<html lang=en><title>T</title><h1>A</h1><p><a href='https://e.com'>b</a>";
        let plain = String::from_utf8_lossy(&render(html, &opts).unwrap()).into_owned();
        assert!(!plain.contains("/StructTreeRoot") && !plain.contains("/ObjStm"));
        opts.tagged = true;
        let pdf = render(html, &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        for key in [
            "/MarkInfo << /Marked true >> /StructTreeRoot",
            "/StructParents 0",
            "/StructParent 1 /Contents",
            "/Tabs /S",
            "/Type /ObjStm",
            "/Type /XRef",
            "<pdfuaid:part>1<",
            "/DisplayDocTitle true",
        ] {
            assert!(text.contains(key), "{key}");
        }
        assert!(text.ends_with("%%EOF\n"));
    }

    #[test]
    fn pdfa_output() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        opts.pdfa = true;
        let html = "<title>A &amp; B</title><a href='https://example.com'>x</a>\u{10FFFF}";
        let pdf = render(html, &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        for key in [
            "/OutputIntents [",
            "/Metadata ",
            "/ID [<",
            "/F 4 ",
            "<pdfaid:part>2<",
        ] {
            assert!(text.contains(key), "{key}");
        }
        assert!(text.contains("<rdf:li xml:lang=\"x-default\">A &amp; B</rdf:li>"));
        // No .notdef glyph is shown for the character no font has.
        assert!(!text.contains("<0000"));
        opts.resources = Some(Box::new(|_: &str| Some(b"x".to_vec())));
        let pdf = render("<link rel=attachment href=a.txt>", &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(
            text.contains("<pdfaid:part>3<")
                && text.contains("/AFRelationship")
                && text.contains("/AF [")
        );
        opts.encryption = Some(Encryption::default());
        assert!(matches!(render("x", &opts), Err(Error::Options(_))));
    }

    #[test]
    fn encrypted_output() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        let html = "<title>Secret title</title><a href='https://example.com/x'>link</a>";
        let plain = render(html, &opts).unwrap();
        assert!(!plain.windows(8).any(|w| w == b"/Encrypt"));
        opts.encryption = Some(Encryption {
            user_password: "pw".into(),
            allow_print: true,
            ..Encryption::default()
        });
        let pdf = render(html, &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(
            text.contains("/Filter /Standard /V 4 /R 4") && text.contains("/CFM /AESV2"),
            "{text}"
        );
        assert!(text.contains("/Encrypt ") && text.contains("/ID [<"));
        // Strings and streams are unreadable: no title, no URI, no text operators.
        assert!(
            !text.contains("example.com") && !text.contains("FEFF0053") && !text.contains(" Tf")
        );
        // Print allowed: bits 3 and 12 with the fixed ones, copying not.
        assert!(
            text.contains(&format!(
                "/P {}",
                (0xFFFF_F0C0u32 | 1 << 2 | 1 << 11 | 1 << 9) as i32
            )),
            "{text}"
        );
        // The same document encrypts to the same bytes.
        assert_eq!(render(html, &opts).unwrap(), pdf);
    }

    #[test]
    fn attached_files() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        opts.resources = Some(Box::new(|src: &str| {
            (src == "dir/data.csv").then(|| b"a,b\n1,2\n".to_vec())
        }));
        let html = "<link rel=attachment href=dir/data.csv title='Raw data'>\
                    <link rel='Attachment' href=dir/data.csv><link rel=attachment href=missing.txt>\
                    <link rel=attachment href='data:text/plain;base64,aGk='><p>x";
        let pdf = render(html, &opts).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/EmbeddedFiles"), "{text}");
        assert_eq!(text.matches("/Type /Filespec").count(), 3);
        assert_eq!(text.matches("/Type /EmbeddedFile ").count(), 3);
        assert!(text.contains(&format!("/Desc {}", pdf::text_string_for_test("Raw data"))));
        // The second copy of a name is renamed.
        assert!(text.contains(&pdf::text_string_for_test("2-data.csv")));
        assert!(
            !render("<p>x", &opts)
                .unwrap()
                .windows(13)
                .any(|w| w == b"EmbeddedFiles")
        );
    }

    #[test]
    fn font_faces() {
        let noto = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");
        let mut opts = Options::new(vec![Font::new(noto).unwrap()]);
        let asked = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = asked.clone();
        opts.resources = Some(Box::new(move |src: &str| {
            log.borrow_mut().push(src.to_owned());
            (src == "Fonts/Brand.ttf").then(|| noto.to_vec())
        }));
        let html = "<style>@font-face { font-family: 'Brand Sans'; font-weight: 700;
               src: local(Brand), url(x.woff2) format('woff2'), url(none.ttf), url('Fonts/Brand.ttf') format('truetype') }
             @font-face { font-family: Broken; src: url(none.ttf) }
             b { font-family: 'brand sans' }</style><p>a <b>b</b>";
        let pdf = String::from_utf8_lossy(&render(html, &opts).unwrap()).into_owned();
        // The regular font and the @font-face one, both drawn.
        assert!(pdf.contains("/F0 ") && pdf.contains("/F1 "), "{pdf}");
        assert!(!asked.borrow().iter().any(|a| a.contains("woff")));
        assert!(asked.borrow().iter().any(|a| a == "Fonts/Brand.ttf"));
    }

    #[test]
    fn margin_box_text() {
        let mut sheet = css::Sheet::default();
        css::parse_sheet(
            r#"@page { margin: 2cm; @bottom-right { content: "Стр. " counter(page) " из " counter(pages); font-size: 8pt }
               @top-left { content: 'Отчёт \2116 5' } @top-left { content: "Итог" } @left-middle { content: "x" } }"#,
            &mut sheet,
        );
        let boxes = &sheet.page.boxes;
        assert_eq!(boxes.len(), 2);
        assert_eq!(boxes[0].at, 5);
        assert_eq!(
            margin_text(&boxes[0].content, 2, 7, &HashMap::new()),
            "Стр. 2 из 7"
        );
        assert_eq!(boxes[0].decls.len(), 1);
        assert_eq!(
            margin_text(&boxes[1].content, 1, 1, &HashMap::new()),
            "Итог"
        );
        assert_eq!(sheet.page.margin[0], Some(Length::Pt(72.0 * 2.0 / 2.54)));
        let mut escaped = css::Sheet::default();
        css::parse_sheet(
            r#"@page { @top-left { content: 'Отчёт \2116 5 \"x\"' } }"#,
            &mut escaped,
        );
        assert_eq!(
            margin_text(&escaped.page.boxes[0].content, 1, 1, &HashMap::new()),
            "Отчёт №5 \"x\""
        );
    }
}

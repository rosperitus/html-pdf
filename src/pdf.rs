//! Minimal PDF 1.7 writer: pages, text in embedded TrueType fonts.
//!
//! Fonts are written as Type0 / CIDFontType2 with Identity-H encoding, so text
//! is a sequence of 2-byte glyph ids. A ToUnicode CMap maps them back to
//! characters for search and copy.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use miniz_oxide::deflate::compress_to_vec_zlib;

use crate::css::Color;
use crate::font::{Font, KernCache};
use crate::image::Image;
use crate::layout::Fill;
use crate::subset;

pub struct Document<'f> {
    fonts: Vec<FontUse<'f>>,
    images: Vec<Image>,
    pages: Vec<Page>,
    outline: Vec<Bookmark>,
    /// Alpha values used; each becomes an ExtGState `/GA<alpha>`.
    alphas: BTreeSet<u8>,
    /// Image background tiles, `/P<n>`: image and pattern matrix.
    patterns: Vec<(usize, [f32; 6])>,
    /// Gradient shading dictionaries, `/Sh<n>`.
    shadings: Vec<String>,
    /// Document information: `/Title`, `/Author` and the like.
    pub info: Vec<(&'static str, String)>,
    /// Natural language of the text, as in `<html lang>`.
    pub lang: Option<String>,
    /// Files embedded in the document (§7.11.4).
    pub attachments: Vec<Attachment>,
    /// Passwords and permission bits, when the document is encrypted.
    encryption: Option<(String, String, u32)>,
    /// Writes PDF/A-2b, or PDF/A-3b with attachments: metadata, an sRGB
    /// output intent and the file identifier.
    pub pdfa: bool,
    /// Writes a tagged PDF: content in marked sequences, [`Document::structure`].
    pub tagged: bool,
    /// The structure tree of a tagged document.
    pub structure: Vec<StructElem>,
    kerns: KernCache,
}

/// Closes the open marked-content sequence.
fn close_mark(page: &mut Page) {
    if page.open.take().is_some() {
        page.content.push_str("EMC\n");
    }
}

/// An element of the logical structure (ISO 32000-1 §14.7).
pub struct StructElem {
    /// Standard structure type, such as `P` or `H1`.
    pub kind: &'static str,
    /// Index of the parent element; `None` under the structure tree root.
    pub parent: Option<usize>,
    pub kids: Vec<Kid>,
    /// Alternate description, for figures.
    pub alt: Option<String>,
    pub lang: Option<String>,
    /// Table attributes of a cell, `/O /Table` entries such as `/ColSpan 2`.
    pub table: Option<String>,
}

pub enum Kid {
    Elem(usize),
    /// Marked content: page index and MCID.
    Content(usize, usize),
    /// A link annotation, by its index in [`Document::link_owners`].
    Link(usize),
}

/// A file embedded in the PDF.
pub struct Attachment {
    pub name: String,
    pub description: Option<String>,
    pub data: Vec<u8>,
}

/// Where a link goes.
pub enum Target {
    Uri(String),
    /// A page index and a y measured from its top.
    Page(usize, f32),
}

struct Bookmark {
    level: u8,
    title: String,
    page: usize,
    y: f32,
}

struct FontUse<'f> {
    font: &'f Font<'f>,
    /// Glyphs drawn with this font and the character each one came from.
    used: BTreeMap<u16, char>,
    /// Some text was drawn with it, if only `.notdef`; unused fonts are left out.
    drawn: bool,
}

struct Page {
    width: f32,
    height: f32,
    content: String,
    fill: Option<Color>,
    /// Current fill and stroke alpha.
    alpha: u8,
    /// Link rectangles in PDF space: x0, y0, x1, y1, with the structure
    /// owner of each.
    links: Vec<([f32; 4], Target, Option<usize>)>,
    /// Owner of each marked-content sequence, indexed by MCID.
    marks: Vec<usize>,
    /// The open marked-content sequence: `Some(None)` an artifact.
    open: Option<Option<usize>>,
    /// Fill and alpha saved by each open clip's `q`, restored by its `Q`.
    saved: Vec<(Option<Color>, u8)>,
}

impl Page {
    fn set_fill(&mut self, c: Color, alphas: &mut BTreeSet<u8>) {
        if self.alpha != c.a {
            set_alpha(&mut self.content, c.a, alphas);
            self.alpha = c.a;
        }
        if self.fill != Some(c) {
            let ch = |v: u8| num(f32::from(v) / 255.0);
            let _ = writeln!(self.content, "{} {} {} rg", ch(c.r), ch(c.g), ch(c.b));
            self.fill = Some(c);
        }
    }
}

/// A run of text in one font, size and color.
pub struct Text<'a> {
    /// Index into the fonts in the order they were added.
    pub font: usize,
    pub size: f32,
    pub color: Color,
    /// Extra advance after each U+0020, in points.
    pub word_spacing: f32,
    /// Extra advance after each character, in points.
    pub char_spacing: f32,
    pub text: &'a str,
}

impl<'f> Document<'f> {
    pub fn new(fonts: &'f [Font<'f>]) -> Self {
        Document {
            fonts: fonts
                .iter()
                .map(|font| FontUse {
                    font,
                    used: BTreeMap::new(),
                    drawn: false,
                })
                .collect(),
            images: Vec::new(),
            pages: Vec::new(),
            outline: Vec::new(),
            alphas: BTreeSet::new(),
            patterns: Vec::new(),
            shadings: Vec::new(),
            info: Vec::new(),
            lang: None,
            attachments: Vec::new(),
            encryption: None,
            pdfa: false,
            tagged: false,
            structure: Vec::new(),
            kerns: KernCache::new(),
        }
    }

    /// Starts a new page; size in points.
    pub fn add_page(&mut self, width: f32, height: f32) {
        self.pages.push(Page {
            width,
            height,
            content: String::new(),
            fill: None,
            alpha: 255,
            links: Vec::new(),
            saved: Vec::new(),
            marks: Vec::new(),
            open: None,
        });
    }

    /// In a tagged document, puts what is drawn next into marked content
    /// owned by `owner`, an opaque id that [`Kid::Content`] refers back to
    /// through [`Document::marks`]; `None` marks it as an artifact.
    pub fn mark(&mut self, owner: Option<usize>) {
        if !self.tagged {
            return;
        }
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        if page.open == Some(owner) {
            return;
        }
        close_mark(page);
        match owner {
            Some(o) => {
                let _ = writeln!(page.content, "/Span << /MCID {} >> BDC", page.marks.len());
                page.marks.push(o);
            }
            None => page.content.push_str("/Artifact BMC\n"),
        }
        page.open = Some(owner);
    }

    /// Owners of each page's marked-content sequences, by MCID.
    pub fn marks(&self) -> Vec<&[usize]> {
        self.pages.iter().map(|p| p.marks.as_slice()).collect()
    }

    /// Owners of the links, in page order.
    pub fn link_owners(&self) -> Vec<Option<usize>> {
        self.pages
            .iter()
            .flat_map(|p| p.links.iter().map(|l| l.2))
            .collect()
    }

    /// Clips what follows, until [`Document::unclip`], to a rounded rectangle.
    pub fn clip(&mut self, x: f32, y: f32, w: f32, h: f32, radii: crate::layout::Radii) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        close_mark(page);
        page.saved.push((page.fill, page.alpha));
        page.content.push_str("q ");
        let height = page.height;
        rounded_path(&mut page.content, height, x, y, w, h, radii);
        page.content.push_str("W n\n");
    }

    /// Ends the innermost clip.
    pub fn unclip(&mut self) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        if let Some((fill, alpha)) = page.saved.pop() {
            close_mark(page);
            page.content.push_str("Q\n");
            (page.fill, page.alpha) = (fill, alpha);
        }
    }

    /// Draws a run on the last page with its baseline starting at (`x`, `y`),
    /// measured in points from the top-left corner.
    pub fn text(&mut self, x: f32, y: f32, run: &Text) {
        let (Some(page), Some(f)) = (self.pages.last_mut(), self.fonts.get_mut(run.font)) else {
            return;
        };
        page.set_fill(run.color, &mut self.alphas);
        f.drawn = true;
        // Tc stays in the graphics state after ET, so it is reset below.
        let spacing = if run.char_spacing == 0.0 {
            String::new()
        } else {
            format!("{} Tc ", num(run.char_spacing))
        };
        let _ = write!(
            page.content,
            "BT /F{} {} Tf {spacing}{} {} Td [<",
            run.font,
            num(run.size),
            num(x),
            num(page.height - y)
        );
        // TJ adjustments are in thousandths of text space, positive moves left.
        let adjust = num(-run.word_spacing * 1000.0 / run.size).to_string();
        let mut prev: Option<(char, u16)> = None;
        for c in run.text.chars() {
            if c == crate::hyphen::SHY {
                continue;
            }
            let gid = f.font.glyph(c);
            if gid != 0 {
                f.used.entry(gid).or_insert(c);
            }
            if let Some((pc, pg)) = prev.filter(|&(pc, _)| pc != ' ' && c != ' ') {
                let font = f.font;
                let kern = self
                    .kerns
                    .get(run.font, pg, gid, || font.pair_kern(pc, pg, c, gid));
                if kern != 0.0 {
                    let _ = write!(page.content, "> {} <", num(-kern));
                }
            }
            if gid == 0 && self.pdfa {
                // PDF/A forbids showing .notdef: its advance stays as a gap.
                let _ = write!(page.content, "> {} <", num(-f.font.advance(0)));
            } else {
                for shift in [12, 8, 4, 0] {
                    page.content.push(char::from(
                        b"0123456789ABCDEF"[usize::from(gid >> shift & 0xF)],
                    ));
                }
            }
            if c == ' ' && adjust != "0" {
                let _ = write!(page.content, "> {adjust} <");
            }
            prev = Some((c, gid));
        }
        page.content.push_str(">] TJ ET\n");
        if !spacing.is_empty() {
            page.content.push_str("0 Tc\n");
        }
    }

    /// Fills a rectangle given by its top-left corner.
    /// A rounded rectangle; with `ring` (widths top, right, bottom, left)
    /// only the band inside its edge, filled even-odd.
    #[allow(clippy::too_many_arguments)]
    pub fn round_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: crate::layout::Radii,
        color: Color,
        ring: Option<[f32; 4]>,
    ) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        page.set_fill(color, &mut self.alphas);
        let height = page.height;
        rounded_path(&mut page.content, height, x, y, w, h, radii);
        let op = match ring {
            Some([t, r, b, l]) => {
                let (iw, ih) = (w - l - r, h - t - b);
                if iw > 0.0 && ih > 0.0 {
                    let inner = crate::layout::inner_radii(radii, [t, r, b, l]);
                    rounded_path(&mut page.content, height, x + l, y + t, iw, ih, inner);
                }
                "f*"
            }
            None => "f",
        };
        page.content.push_str(op);
        page.content.push('\n');
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        page.set_fill(color, &mut self.alphas);
        let _ = writeln!(
            page.content,
            "{} {} {} {} re f",
            num(x),
            num(page.height - y - h),
            num(w),
            num(h)
        );
    }

    /// Strokes a dashed or dotted line through the long axis of the
    /// rectangle given by its top-left corner, as thick as its short side.
    pub fn dashed(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color, dotted: bool) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        let t = w.min(h);
        if t <= 0.0 {
            return;
        }
        // Dotted: round dots one thickness wide, inset so the first and last
        // stay inside. Dashed: butt-capped dashes three thicknesses long.
        let (inset, cap, pattern) = if dotted {
            (t / 2.0, 1, format!("[0 {}]", num(2.0 * t)))
        } else {
            (0.0, 0, format!("[{0} {0}]", num(3.0 * t)))
        };
        let top = page.height - y;
        let (x0, y0, x1, y1) = if w >= h {
            let mid = top - h / 2.0;
            (x + inset, mid, x + w - inset, mid)
        } else {
            let mid = x + w / 2.0;
            (mid, top - inset, mid, top - h + inset)
        };
        page.content.push_str("q ");
        if color.a != page.alpha {
            set_alpha(&mut page.content, color.a, &mut self.alphas);
        }
        let ch = |v: u8| num(f32::from(v) / 255.0);
        let _ = writeln!(
            page.content,
            "{} {} {} RG {} w {cap} J {pattern} 0 d {} {} m {} {} l S Q",
            ch(color.r),
            ch(color.g),
            ch(color.b),
            num(t),
            num(x0),
            num(y0),
            num(x1),
            num(y1)
        );
    }

    /// Makes the rectangle given by its top-left corner on the last page a link.
    /// Adds a link; `owner` places it in the structure as [`Kid::Link`] does.
    #[allow(clippy::too_many_arguments)]
    pub fn link(&mut self, x: f32, y: f32, w: f32, h: f32, target: Target, owner: Option<usize>) {
        if let Some(page) = self.pages.last_mut() {
            let bottom = page.height - y - h;
            page.links
                .push(([x, bottom, x + w, bottom + h], target, owner));
        }
    }

    /// Adds an outline entry pointing at `y` on page `page`; deeper `level`s
    /// nest under the preceding shallower entry.
    pub fn bookmark(&mut self, level: u8, title: &str, page: usize, y: f32) {
        self.outline.push(Bookmark {
            level,
            title: title.to_owned(),
            page,
            y,
        });
    }

    /// Registers an image; returns its index for [`image`](Self::image).
    pub fn add_image(&mut self, image: Image) -> usize {
        self.images.push(image);
        self.images.len() - 1
    }

    /// Draws image `index` into the rectangle given by its top-left corner.
    /// Draws image `index`, clipped to rounded corners when `radii` has
    /// any, at opacity `alpha`.
    #[allow(clippy::too_many_arguments)]
    pub fn image(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        index: usize,
        radii: crate::layout::Radii,
        alpha: u8,
    ) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        if index < self.images.len() {
            page.content.push_str("q ");
            // Images take the current alpha: set it, and Q restores it after.
            if alpha != page.alpha {
                set_alpha(&mut page.content, alpha, &mut self.alphas);
            }
            if radii.iter().flatten().any(|&r| r > 0.0) {
                let height = page.height;
                rounded_path(&mut page.content, height, x, y, w, h, radii);
                page.content.push_str("W n ");
            }
            let _ = writeln!(
                page.content,
                "{} 0 0 {} {} {} cm /Im{index} Do Q",
                num(w),
                num(h),
                num(x),
                num(page.height - y - h)
            );
        }
    }

    /// Paints a `background-image` inside the rounded rectangle `x, y, w, h`.
    pub fn background(
        &mut self,
        (x, y, w, h): (f32, f32, f32, f32),
        radii: crate::layout::Radii,
        fill: &Fill,
        alpha: u8,
    ) {
        let Some(page) = self.pages.last_mut() else {
            return;
        };
        let ph = page.height;
        let paint = match fill {
            Fill::Image {
                image,
                tile: [tx, ty, tw, th],
                repeat,
            } => {
                // The box, narrowed to the tile along an axis that does not repeat.
                let (mut x0, mut y0, mut x1, mut y1) = (x, y, x + w, y + h);
                if !repeat[0] {
                    (x0, x1) = (x0.max(*tx), x1.min(tx + tw));
                }
                if !repeat[1] {
                    (y0, y1) = (y0.max(*ty), y1.min(ty + th));
                }
                if *image >= self.images.len() || x1 <= x0 || y1 <= y0 {
                    return;
                }
                let n = self.patterns.len();
                self.patterns
                    .push((*image, [*tw, 0.0, 0.0, *th, *tx, ph - ty - th]));
                format!(
                    "/Pattern cs /P{n} scn {} {} {} {} re f",
                    num(x0),
                    num(ph - y1),
                    num(x1 - x0),
                    num(y1 - y0)
                )
            }
            Fill::Linear { line, stops } => {
                let n = self.shadings.len();
                let [x0, y0, x1, y1] = *line;
                self.shadings.push(format!(
                    "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [{} {} {} {}] /Domain [0 100] /Extend [true true] /Function {} >>",
                    num(x0),
                    num(ph - y0),
                    num(x1),
                    num(ph - y1),
                    gradient_function(stops)
                ));
                format!("/Sh{n} sh")
            }
        };
        page.content.push_str("q ");
        rounded_path(&mut page.content, ph, x, y, w, h, radii);
        page.content.push_str("W n ");
        if alpha != page.alpha {
            set_alpha(&mut page.content, alpha, &mut self.alphas);
        }
        let _ = writeln!(page.content, "{paint} Q");
    }

    /// Protects the document with passwords `user` and `owner`, allowing `permissions`.
    pub fn encrypt(&mut self, user: &str, owner: &str, permissions: u32) {
        self.encryption = Some((user.to_owned(), owner.to_owned(), permissions));
    }

    pub fn finish(mut self) -> Vec<u8> {
        for page in &mut self.pages {
            close_mark(page);
        }
        let mut w = Writer::default();
        // The file identifier: a digest of the content, the same for the same document.
        let id = (self.encryption.is_some() || self.pdfa).then(|| {
            let mut all = Vec::new();
            for p in &self.pages {
                all.extend_from_slice(p.content.as_bytes());
            }
            for (k, v) in &self.info {
                all.extend_from_slice(k.as_bytes());
                all.extend_from_slice(v.as_bytes());
            }
            crate::crypt::md5(&all)
        });
        if let (Some((user, owner, p)), Some(id)) = (&self.encryption, &id) {
            w.security = Some(crate::crypt::Security::new(user, owner, *p, id));
        }
        w.file_id = id;
        w.out.extend_from_slice(b"%PDF-1.7\n%\xE2\xE3\xCF\xD3\n");

        // Fixed object numbers: 1 catalog, 2 page tree, 3 shared resources,
        // then 5 per font, 2 per image (image, soft mask), 2 per page, one
        // per link, the outline root and one per outline entry.
        let font_base = 4;
        let image_base = font_base + 5 * self.fonts.len();
        let page_base = image_base + 2 * self.images.len();
        let page_id = |i: usize| page_base + 2 * i;
        let link_base = page_id(self.pages.len());
        let outline_root = link_base + self.pages.iter().map(|p| p.links.len()).sum::<usize>();
        // After the outline entries: patterns, the info dictionary, then two per attachment.
        let attach_base = outline_root + 1 + self.outline.len() + self.patterns.len() + 1;
        // `[page /XYZ left top zoom]`; null keeps the viewer's current value.
        let dest = |page: usize, y: f32| {
            self.pages.get(page).map(|p| {
                format!(
                    "[{} 0 R /XYZ null {} null]",
                    page_id(page),
                    num(p.height - y)
                )
            })
        };

        let mut catalog = String::from("<< /Type /Catalog /Pages 2 0 R");
        if !self.outline.is_empty() {
            let _ = write!(
                catalog,
                " /Outlines {outline_root} 0 R /PageMode /UseOutlines"
            );
        }
        if let Some(lang) = &self.lang {
            let _ = write!(catalog, " /Lang {}", text_string(lang));
        }
        if self.tagged || self.info.iter().any(|(k, _)| *k == "Title") {
            catalog.push_str(" /ViewerPreferences << /DisplayDocTitle true >>");
        }
        // PDF/A: the metadata stream and the output profile, after the attachments.
        let pdfa_base = attach_base + 2 * self.attachments.len();
        if self.tagged && !self.pdfa {
            let _ = write!(catalog, " /Metadata {pdfa_base} 0 R");
        }
        if self.pdfa {
            let _ = write!(
                catalog,
                " /Metadata {pdfa_base} 0 R /OutputIntents [<< /Type /OutputIntent /S /GTS_PDFA1 \
                 /OutputConditionIdentifier (sRGB IEC61966-2.1) /Info (sRGB IEC61966-2.1) /DestOutputProfile {} 0 R >>]",
                pdfa_base + 1
            );
            if !self.attachments.is_empty() {
                let refs: String = (0..self.attachments.len())
                    .map(|i| format!("{} 0 R ", attach_base + 2 * i))
                    .collect();
                let _ = write!(catalog, " /AF [{refs}]");
            }
        }
        // The structure tree, after the PDF/A objects: its root, the parent
        // tree, then the elements.
        let struct_base = pdfa_base + 2;
        if self.tagged {
            let _ = write!(
                catalog,
                " /MarkInfo << /Marked true >> /StructTreeRoot {struct_base} 0 R"
            );
        }
        // Attachments: a file specification and its stream each.
        if !self.attachments.is_empty() {
            let mut order: Vec<usize> = (0..self.attachments.len()).collect();
            // Name tree keys sort by bytes.
            order.sort_by(|&a, &b| {
                let key = |i: usize| self.attachments.get(i).map(|a| utf16(&a.name));
                key(a).cmp(&key(b))
            });
            let names: String = order
                .iter()
                .filter_map(|&i| {
                    let a = self.attachments.get(i)?;
                    Some(format!(
                        "{} {} 0 R ",
                        text_string(&a.name),
                        attach_base + 2 * i
                    ))
                })
                .collect();
            let _ = write!(
                catalog,
                " /Names << /EmbeddedFiles << /Names [{names}] >> >>"
            );
        }
        catalog.push_str(" >>");
        w.obj(1, &catalog);

        let kids: String = (0..self.pages.len())
            .map(|i| format!("{} 0 R ", page_id(i)))
            .collect();
        w.obj(
            2,
            &format!(
                "<< /Type /Pages /Kids [{kids}] /Count {} >>",
                self.pages.len()
            ),
        );

        let fonts: String = (0..self.fonts.len())
            .filter(|&i| self.fonts.get(i).is_some_and(|f| f.drawn))
            .map(|i| format!("/F{i} {} 0 R ", font_base + 5 * i))
            .collect();
        let images: String = (0..self.images.len())
            .map(|i| format!("/Im{i} {} 0 R ", image_base + 2 * i))
            .collect();
        let pattern_base = outline_root + 1 + self.outline.len();
        let patterns: String = (0..self.patterns.len())
            .map(|i| format!("/P{i} {} 0 R ", pattern_base + i))
            .collect();
        let shadings: String = self
            .shadings
            .iter()
            .enumerate()
            .map(|(i, d)| format!("/Sh{i} {d} "))
            .collect();
        let states: String = self
            .alphas
            .iter()
            .map(|&a| {
                let v = num(f32::from(a) / 255.0);
                format!("/GA{a} << /ca {v} /CA {v} >> ")
            })
            .collect();
        w.obj(
            3,
            &format!(
                "<< /Font << {fonts}>> /XObject << {images}>> /ExtGState << {states}>> {}{}>>",
                if patterns.is_empty() {
                    String::new()
                } else {
                    format!("/Pattern << {patterns}>> ")
                },
                if shadings.is_empty() {
                    String::new()
                } else {
                    format!("/Shading << {shadings}>> ")
                },
            ),
        );

        // Object numbers of unused fonts stay free in the xref table.
        for (i, f) in self.fonts.iter().enumerate().filter(|(_, f)| f.drawn) {
            write_font(&mut w, font_base + 5 * i, i, f);
        }

        for (i, img) in self.images.iter().enumerate() {
            let id = image_base + 2 * i;
            let mut dict = if img.form {
                format!("/Type /XObject /Subtype /Form {}", img.dict)
            } else {
                format!(
                    "/Type /XObject /Subtype /Image /Width {} /Height {} {}",
                    img.width, img.height, img.dict
                )
            };
            if let Some((mask_dict, mask)) = &img.smask {
                let _ = write!(dict, " /SMask {} 0 R", id + 1);
                w.raw_stream(
                    id + 1,
                    &format!(
                        "/Type /XObject /Subtype /Image /Width {} /Height {} {mask_dict}",
                        img.width, img.height
                    ),
                    mask,
                );
            }
            w.raw_stream(id, &dict, &img.data);
        }

        let mut link_id = link_base;
        for (i, page) in self.pages.iter().enumerate() {
            let id = page_id(i);
            let mut annots = String::new();
            for ([x0, y0, x1, y1], target, _) in &page.links {
                let action = match target {
                    Target::Uri(uri) => format!("/A << /S /URI /URI {} >>", uri_string(uri)),
                    Target::Page(p, y) => format!("/Dest {}", dest(*p, *y).unwrap_or_default()),
                };
                // Tagged: the link's place in the structure and a description.
                let tags = if self.tagged {
                    let what = match target {
                        Target::Uri(uri) => uri.clone(),
                        Target::Page(p, _) => format!("Page {}", p + 1),
                    };
                    format!(
                        " /StructParent {} /Contents {}",
                        self.pages.len() + link_id - link_base,
                        text_string(&what)
                    )
                } else {
                    String::new()
                };
                w.obj(
                    link_id,
                    &format!(
                        "<< /Type /Annot /Subtype /Link{}{tags} /Rect [{} {} {} {}] /Border [0 0 0] {action} >>",
                        // PDF/A wants annotations printed.
                        if self.pdfa { " /F 4" } else { "" },
                        num(*x0),
                        num(*y0),
                        num(*x1),
                        num(*y1)
                    ),
                );
                let _ = write!(annots, "{link_id} 0 R ");
                link_id += 1;
            }
            let mut annots = if annots.is_empty() {
                annots
            } else if self.tagged {
                // Tab order follows the structure.
                format!(" /Annots [{annots}] /Tabs /S")
            } else {
                format!(" /Annots [{annots}]")
            };
            if self.tagged {
                let _ = write!(annots, " /StructParents {i}");
            }
            w.obj(
                id,
                &format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {} {}] /Resources 3 0 R /Contents {} 0 R{annots} >>",
                    num(page.width),
                    num(page.height),
                    id + 1
                ),
            );
            w.stream(id + 1, "", page.content.as_bytes());
        }

        if !self.outline.is_empty() {
            write_outline(&mut w, outline_root, &self.outline, dest);
        }

        // Each tile is the image in a unit square, scaled and placed by the matrix.
        for (i, (image, m)) in self.patterns.iter().enumerate() {
            let m: Vec<String> = m.iter().map(|v| num(*v).to_string()).collect();
            w.stream(
                pattern_base + i,
                &format!(
                    "/Type /Pattern /PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [{}] /Resources << /XObject << /Im{image} {} 0 R >> >>",
                    m.join(" "),
                    image_base + 2 * image
                ),
                format!("/Im{image} Do").as_bytes(),
            );
        }

        let info = (!self.info.is_empty()).then(|| {
            let id = pattern_base + self.patterns.len();
            let mut dict = String::from("<<");
            for (k, v) in &self.info {
                let _ = write!(dict, " /{k} {}", text_string(v));
            }
            dict.push_str(" /Producer (html_pdf) >>");
            w.obj(id, &dict);
            id
        });
        for (i, a) in self.attachments.iter().enumerate() {
            let id = attach_base + 2 * i;
            let name = text_string(&a.name);
            let desc = a
                .description
                .as_deref()
                .map(|d| format!(" /Desc {}", text_string(d)))
                .unwrap_or_default();
            w.obj(
                id,
                &format!(
                    "<< /Type /Filespec /F {name} /UF {name}{desc}{} /EF << /F {} 0 R /UF {} 0 R >> >>",
                    if self.pdfa { " /AFRelationship /Unspecified" } else { "" },
                    id + 1,
                    id + 1
                ),
            );
            w.stream(
                id + 1,
                &format!(
                    "/Type /EmbeddedFile{} /Params << /Size {} >>",
                    if self.pdfa {
                        " /Subtype /application#2Foctet-stream"
                    } else {
                        ""
                    },
                    a.data.len()
                ),
                &a.data,
            );
        }
        if self.tagged {
            self.write_structure(&mut w, struct_base, &page_id, link_base);
        }
        if self.pdfa || self.tagged {
            let part = if !self.pdfa {
                None
            } else if self.attachments.is_empty() {
                Some(2)
            } else {
                Some(3)
            };
            let xmp = xmp(&self.info, part, self.tagged);
            w.raw_stream(pdfa_base, "/Type /Metadata /Subtype /XML", xmp.as_bytes());
        }
        if self.pdfa {
            w.stream(pdfa_base + 1, "/N 3", &srgb_profile());
        }
        w.finish(info)
    }
}

#[cfg(test)]
#[test]
fn srgb_profile_header() {
    let p = srgb_profile();
    assert_eq!(p.get(..4), Some(&(p.len() as u32).to_be_bytes()[..]));
    assert_eq!(p.get(36..40), Some(&b"acsp"[..]));
    assert_eq!(p.get(12..24), Some(&b"mntrRGB XYZ "[..]));
}

impl Document<'_> {
    /// Writes the structure tree root at `base`, the parent tree after it,
    /// then one object per [`StructElem`].
    fn write_structure(
        &self,
        w: &mut Writer,
        base: usize,
        page_id: &dyn Fn(usize) -> usize,
        link_base: usize,
    ) {
        let elem_id = |i: usize| base + 2 + i;
        // The element holding each MCID of each page, and each link.
        let mut parents: Vec<Vec<Option<usize>>> = self
            .pages
            .iter()
            .map(|p| vec![None; p.marks.len()])
            .collect();
        let mut link_parents: Vec<Option<usize>> = vec![None; self.link_owners().len()];
        for (e, el) in self.structure.iter().enumerate() {
            for kid in &el.kids {
                match *kid {
                    Kid::Content(p, m) => {
                        if let Some(slot) = parents.get_mut(p).and_then(|v| v.get_mut(m)) {
                            *slot = Some(e);
                        }
                    }
                    Kid::Link(l) => {
                        if let Some(slot) = link_parents.get_mut(l) {
                            *slot = Some(e);
                        }
                    }
                    Kid::Elem(_) => {}
                }
            }
        }
        let top: String = (0..self.structure.len())
            .filter(|&i| self.structure.get(i).is_some_and(|e| e.parent.is_none()))
            .map(|i| format!("{} 0 R ", elem_id(i)))
            .collect();
        let next_key = self.pages.len() + link_parents.len();
        w.obj(
            base,
            &format!("<< /Type /StructTreeRoot /K [{top}] /ParentTree {} 0 R /ParentTreeNextKey {next_key} >>", base + 1),
        );
        let reference =
            |e: Option<usize>| e.map_or("null ".to_owned(), |e| format!("{} 0 R ", elem_id(e)));
        let mut nums = String::new();
        for (p, mcids) in parents.iter().enumerate() {
            let refs: String = mcids.iter().map(|&e| reference(e)).collect();
            let _ = write!(nums, "{p} [{refs}] ");
        }
        for (l, &e) in link_parents.iter().enumerate() {
            let _ = write!(nums, "{} {}", self.pages.len() + l, reference(e));
        }
        w.obj(base + 1, &format!("<< /Nums [{nums}] >>"));
        for (i, el) in self.structure.iter().enumerate() {
            let parent = el.parent.map_or(base, elem_id);
            // Marked content on the element's page is a bare MCID.
            let page = el.kids.iter().find_map(|k| match *k {
                Kid::Content(p, _) => Some(p),
                _ => None,
            });
            let kids: String = el
                .kids
                .iter()
                .map(|kid| match *kid {
                    Kid::Elem(e) => format!("{} 0 R ", elem_id(e)),
                    Kid::Content(p, m) if Some(p) == page => format!("{m} "),
                    Kid::Content(p, m) => {
                        format!("<< /Type /MCR /Pg {} 0 R /MCID {m} >> ", page_id(p))
                    }
                    Kid::Link(l) => format!("<< /Type /OBJR /Obj {} 0 R >> ", link_base + l),
                })
                .collect();
            let mut dict = format!("<< /S /{} /P {parent} 0 R /K [{kids}]", el.kind);
            if let Some(p) = page {
                let _ = write!(dict, " /Pg {} 0 R", page_id(p));
            }
            if let Some(alt) = &el.alt {
                let _ = write!(dict, " /Alt {}", text_string(alt));
            }
            if let Some(lang) = &el.lang {
                let _ = write!(dict, " /Lang {}", text_string(lang));
            }
            // Notes need an identifier (ISO 14289-1 §7.9).
            if el.kind == "Note" {
                let _ = write!(dict, " /ID (note{i})");
            }
            if let Some(table) = &el.table {
                let _ = write!(dict, " /A << /O /Table {table} >>");
            }
            dict.push_str(" >>");
            w.pack(elem_id(i), dict);
        }
    }
}

/// XMP metadata mirroring the document information (ISO 19005-2 §6.6.2),
/// with the PDF/A `part` and, for tagged output, PDF/UA-1 identification.
fn xmp(info: &[(&'static str, String)], part: Option<u8>, ua: bool) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let mut props = String::new();
    for (k, v) in info {
        let v = esc(v);
        let _ = match *k {
            "Title" => write!(
                props,
                "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">{v}</rdf:li></rdf:Alt></dc:title>"
            ),
            "Author" => write!(
                props,
                "<dc:creator><rdf:Seq><rdf:li>{v}</rdf:li></rdf:Seq></dc:creator>"
            ),
            "Subject" => write!(
                props,
                "<dc:description><rdf:Alt><rdf:li xml:lang=\"x-default\">{v}</rdf:li></rdf:Alt></dc:description>"
            ),
            "Keywords" => write!(props, "<pdf:Keywords>{v}</pdf:Keywords>"),
            "Creator" => write!(props, "<xmp:CreatorTool>{v}</xmp:CreatorTool>"),
            _ => Ok(()),
        };
    }
    let mut ids = String::new();
    if let Some(part) = part {
        let _ = write!(
            ids,
            "<pdfaid:part>{part}</pdfaid:part><pdfaid:conformance>B</pdfaid:conformance>"
        );
    }
    if ua {
        ids.push_str("<pdfuaid:part>1</pdfuaid:part>");
    }
    // PDF/A accepts only the schemas it knows of, or those described here.
    let extension = if ua && part.is_some() {
        "<rdf:Description rdf:about=\"\" xmlns:pdfaExtension=\"http://www.aiim.org/pdfa/ns/extension/\" \
         xmlns:pdfaSchema=\"http://www.aiim.org/pdfa/ns/schema#\" xmlns:pdfaProperty=\"http://www.aiim.org/pdfa/ns/property#\">\
         <pdfaExtension:schemas><rdf:Bag><rdf:li rdf:parseType=\"Resource\">\
         <pdfaSchema:schema>PDF/UA Universal Accessibility Schema</pdfaSchema:schema>\
         <pdfaSchema:namespaceURI>http://www.aiim.org/pdfua/ns/id/</pdfaSchema:namespaceURI>\
         <pdfaSchema:prefix>pdfuaid</pdfaSchema:prefix><pdfaSchema:property><rdf:Seq><rdf:li rdf:parseType=\"Resource\">\
         <pdfaProperty:name>part</pdfaProperty:name><pdfaProperty:valueType>Integer</pdfaProperty:valueType>\
         <pdfaProperty:category>internal</pdfaProperty:category>\
         <pdfaProperty:description>Part of ISO 14289 followed</pdfaProperty:description>\
         </rdf:li></rdf:Seq></pdfaSchema:property></rdf:li></rdf:Bag></pdfaExtension:schemas></rdf:Description>"
    } else {
        ""
    };
    format!(
        "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n\
         <x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\
         <rdf:Description rdf:about=\"\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:pdf=\"http://ns.adobe.com/pdf/1.3/\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" \
         xmlns:pdfaid=\"http://www.aiim.org/pdfa/ns/id/\" xmlns:pdfuaid=\"http://www.aiim.org/pdfua/ns/id/\">\
         {ids}<pdf:Producer>html_pdf</pdf:Producer>{props}</rdf:Description>{extension}</rdf:RDF></x:xmpmeta>\n\
         <?xpacket end=\"w\"?>"
    )
}

/// A minimal ICC v2 display profile for sRGB: D50-adapted primaries and
/// the sRGB tone curve as a 1024-entry table (IEC 61966-2-1).
fn srgb_profile() -> Vec<u8> {
    let fixed = |v: f64| ((v * 65536.0).round() as i32).to_be_bytes();
    let xyz =
        |x: f64, y: f64, z: f64| [&b"XYZ \0\0\0\0"[..], &fixed(x), &fixed(y), &fixed(z)].concat();
    let mut desc = b"desc\0\0\0\0".to_vec();
    let name = b"sRGB IEC61966-2.1\0";
    desc.extend_from_slice(&(name.len() as u32).to_be_bytes());
    desc.extend_from_slice(name);
    // No Unicode or ScriptCode descriptions.
    desc.extend_from_slice(&[0; 4 + 4 + 2 + 1 + 67]);
    let mut curve = b"curv\0\0\0\0".to_vec();
    curve.extend_from_slice(&1024u32.to_be_bytes());
    for i in 0..1024 {
        let v = f64::from(i) / 1023.0;
        let lin = if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        };
        curve.extend_from_slice(&((lin * 65535.0).round() as u16).to_be_bytes());
    }
    let tags: [(&[u8; 4], Vec<u8>); 7] = [
        (b"desc", desc),
        (b"cprt", b"text\0\0\0\0No copyright, use freely\0".to_vec()),
        (b"wtpt", xyz(0.9642, 1.0, 0.8249)),
        (b"rXYZ", xyz(0.436_074_7, 0.222_504_5, 0.013_932_2)),
        (b"gXYZ", xyz(0.385_064_9, 0.716_878_6, 0.097_104_5)),
        (b"bXYZ", xyz(0.143_080_4, 0.060_616_9, 0.714_173_3)),
        (b"rTRC", curve),
    ];
    // The three tone curves share one table.
    let count = tags.len() + 2;
    let mut table = (count as u32).to_be_bytes().to_vec();
    let mut data = Vec::new();
    let mut offset = 128 + 4 + 12 * count;
    let mut trc = 0;
    for (sig, body) in &tags {
        table.extend_from_slice(*sig);
        table.extend_from_slice(&(offset as u32).to_be_bytes());
        table.extend_from_slice(&(body.len() as u32).to_be_bytes());
        trc = offset;
        data.extend_from_slice(body);
        offset += body.len();
        while data.len() % 4 != 0 {
            data.push(0);
            offset += 1;
        }
    }
    let trc_len = tags.last().map_or(0, |t| t.1.len());
    for sig in [b"gTRC", b"bTRC"] {
        table.extend_from_slice(sig);
        table.extend_from_slice(&(trc as u32).to_be_bytes());
        table.extend_from_slice(&(trc_len as u32).to_be_bytes());
    }
    let size = 128 + table.len() + data.len();
    let mut header = Vec::with_capacity(size);
    header.extend_from_slice(&(size as u32).to_be_bytes());
    header.extend_from_slice(&[0; 4]);
    header.extend_from_slice(&[2, 0x10, 0, 0]);
    header.extend_from_slice(b"mntrRGB XYZ ");
    // Creation date: 2026-01-01.
    for v in [2026u16, 1, 1, 0, 0, 0] {
        header.extend_from_slice(&v.to_be_bytes());
    }
    header.extend_from_slice(b"acsp");
    header.extend_from_slice(&[0; 24]);
    header.extend_from_slice(&[0; 4]);
    header.extend_from_slice(&[&fixed(0.9642)[..], &fixed(1.0), &fixed(0.8249)].concat());
    header.resize(128, 0);
    [header, table, data].concat()
}

/// A function over 0..100 through the gradient `stops` (positions 0..1):
/// a stitching of linear pieces, one per pair of stops apart.
fn gradient_function(stops: &[(f32, Color)]) -> String {
    let rgb = |c: Color| {
        let ch = |v: u8| num(f32::from(v) / 255.0);
        format!("[{} {} {}]", ch(c.r), ch(c.g), ch(c.b))
    };
    let mut points: Vec<(f32, Color)> = stops
        .iter()
        .map(|&(t, c)| ((t * 100.0).clamp(0.0, 100.0), c))
        .collect();
    let (Some(&(t0, c0)), Some(&(t1, c1))) = (points.first(), points.last()) else {
        return format!(
            "<< /FunctionType 2 /Domain [0 1] /C0 {0} /C1 {0} /N 1 >>",
            rgb(Color::BLACK)
        );
    };
    if t0 > 0.0 {
        points.insert(0, (0.0, c0));
    }
    if t1 < 100.0 {
        points.push((100.0, c1));
    }
    let pieces: Vec<(f32, Color, Color)> = points
        .windows(2)
        .filter_map(|p| match p {
            [(a, ca), (b, cb)] if b - a >= 0.01 => Some((*a, *ca, *cb)),
            _ => None,
        })
        .collect();
    if pieces.is_empty() {
        return format!(
            "<< /FunctionType 2 /Domain [0 1] /C0 {0} /C1 {0} /N 1 >>",
            rgb(c1)
        );
    }
    let functions: String = pieces
        .iter()
        .map(|(_, a, b)| {
            format!(
                "<< /FunctionType 2 /Domain [0 1] /C0 {} /C1 {} /N 1 >> ",
                rgb(*a),
                rgb(*b)
            )
        })
        .collect();
    let bounds: Vec<String> = pieces
        .iter()
        .skip(1)
        .map(|p| num(p.0).to_string())
        .collect();
    let encode = "0 1 ".repeat(pieces.len());
    format!(
        "<< /FunctionType 3 /Domain [0 100] /Functions [{functions}] /Bounds [{}] /Encode [{}] >>",
        bounds.join(" "),
        encode.trim_end()
    )
}

fn set_alpha(content: &mut String, a: u8, alphas: &mut BTreeSet<u8>) {
    let _ = writeln!(content, "/GA{a} gs");
    alphas.insert(a);
}

/// Writes the outline root at object `root` and its entries after it (§12.3.3).
/// Every entry is open, so each `/Count` is its number of descendants.
fn write_outline(
    w: &mut Writer,
    root: usize,
    entries: &[Bookmark],
    dest: impl Fn(usize, f32) -> Option<String>,
) {
    let n = entries.len();
    // Index `n` stands for the root.
    let mut parent = vec![n; n];
    let mut stack: Vec<usize> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        while stack
            .last()
            .is_some_and(|&t| entries.get(t).is_some_and(|p| p.level >= e.level))
        {
            stack.pop();
        }
        parent[i] = stack.last().copied().unwrap_or(n);
        stack.push(i);
    }
    let mut first: Vec<Option<usize>> = vec![None; n + 1];
    let mut last: Vec<Option<usize>> = vec![None; n + 1];
    let mut prev: Vec<Option<usize>> = vec![None; n];
    let mut next: Vec<Option<usize>> = vec![None; n];
    let mut count = vec![0usize; n + 1];
    for (i, &p) in parent.iter().enumerate() {
        if let Some(l) = last[p] {
            next[l] = Some(i);
            prev[i] = Some(l);
        } else {
            first[p] = Some(i);
        }
        last[p] = Some(i);
    }
    for (i, &p) in parent.iter().enumerate().rev() {
        count[p] += 1 + count[i];
    }
    let id = |i: usize| root + 1 + i;
    let refs = |out: &mut String, key: &str, v: Option<usize>| {
        if let Some(i) = v {
            let _ = write!(out, " /{key} {} 0 R", id(i));
        }
    };
    let mut body = format!("<< /Type /Outlines /Count {n}");
    refs(&mut body, "First", first[n]);
    refs(&mut body, "Last", last[n]);
    body.push_str(" >>");
    w.obj(root, &body);
    for (i, e) in entries.iter().enumerate() {
        let up = if parent[i] == n { root } else { id(parent[i]) };
        let mut body = format!("<< /Title {} /Parent {up} 0 R", text_string(&e.title));
        refs(&mut body, "Prev", prev[i]);
        refs(&mut body, "Next", next[i]);
        refs(&mut body, "First", first[i]);
        refs(&mut body, "Last", last[i]);
        if count[i] > 0 {
            let _ = write!(body, " /Count {}", count[i]);
        }
        if let Some(d) = dest(e.page, e.y) {
            let _ = write!(body, " /Dest {d}");
        }
        body.push_str(" >>");
        w.obj(id(i), &body);
    }
}

/// UTF-16BE hex string with a byte order mark (§7.9.2.2).
/// Appends a closed rounded-rectangle subpath; `y` grows down from the top
/// of a page `page_h` tall. Corners are cubic Béziers.
fn rounded_path(
    out: &mut String,
    page_h: f32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: crate::layout::Radii,
) {
    // Control point distance for a quarter circle, or ellipse.
    const K: f32 = 0.552_284_8;
    let [[tlx, tly], [trx, try_], [brx, bry], [blx, bly]] = r;
    let p = |x: f32, y: f32| format!("{} {}", num(x), num(page_h - y));
    // A corner from `a` to `b` around the box corner `c`.
    let corner = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| {
        let c1 = (a.0 + (c.0 - a.0) * K, a.1 + (c.1 - a.1) * K);
        let c2 = (b.0 + (c.0 - b.0) * K, b.1 + (c.1 - b.1) * K);
        format!("{} {} {} c ", p(c1.0, c1.1), p(c2.0, c2.1), p(b.0, b.1))
    };
    let (r, b) = (x + w, y + h);
    out.push_str(&format!("{} m ", p(x + tlx, y)));
    out.push_str(&format!("{} l ", p(r - trx, y)));
    out.push_str(&corner((r - trx, y), (r, y + try_), (r, y)));
    out.push_str(&format!("{} l ", p(r, b - bry)));
    out.push_str(&corner((r, b - bry), (r - brx, b), (r, b)));
    out.push_str(&format!("{} l ", p(x + blx, b)));
    out.push_str(&corner((x + blx, b), (x, b - bly), (x, b)));
    out.push_str(&format!("{} l ", p(x, y + tly)));
    out.push_str(&corner((x, y + tly), (x + tlx, y), (x, y)));
    out.push_str("h ");
}

/// UTF-16 code units of `s`, the order of name tree keys written by [`text_string`].
fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

#[cfg(test)]
pub fn text_string_for_test(s: &str) -> String {
    text_string(s)
}

fn text_string(s: &str) -> String {
    let mut out = String::from("<FEFF");
    for unit in s.encode_utf16() {
        let _ = write!(out, "{unit:04X}");
    }
    out.push('>');
    out
}

/// Literal string for a URI action: 7-bit ASCII (§12.6.4.7), so other bytes
/// are percent-encoded.
fn uri_string(uri: &str) -> String {
    let mut out = String::from("(");
    for b in uri.trim().bytes() {
        match b {
            b'(' | b')' | b'\\' => {
                out.push('\\');
                out.push(char::from(b));
            }
            0x21..=0x7e => out.push(char::from(b)),
            _ => {
                let _ = write!(out, "%{b:02X}");
            }
        }
    }
    out.push(')');
    out
}

/// Writes the five objects of one font starting at object `id`.
fn write_font(w: &mut Writer, id: usize, index: usize, f: &FontUse) {
    let font = f.font;
    let face = &font.face;
    let base = font
        .postscript_name()
        .unwrap_or_else(|| format!("Font{index}"));
    // A subset's name carries a six-letter tag unique to its glyph set (§9.6.4).
    let subset = face
        .is_subsetting_allowed()
        .then(|| subset::subset(font.data, f.used.keys().copied()))
        .flatten();
    let name = match subset {
        Some(_) => format!("{}+{base}", subset_tag(index, f.used.keys().copied())),
        None => base,
    };
    let data = subset.as_deref().unwrap_or(font.data);
    let [cid, descriptor, file, cmap] = [id + 1, id + 2, id + 3, id + 4];

    w.obj(
        id,
        &format!(
            "<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H \
             /DescendantFonts [{cid} 0 R] /ToUnicode {cmap} 0 R >>"
        ),
    );
    w.obj(
        cid,
        &format!(
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> \
             /FontDescriptor {descriptor} 0 R /CIDToGIDMap /Identity /W {} >>",
            widths(f)
        ),
    );

    let s = |v: i16| num(font.scale(v.into()));
    let bbox = face.global_bounding_box();
    let ascent = face.ascender();
    w.obj(
        descriptor,
        &format!(
            "<< /Type /FontDescriptor /FontName /{name} /Flags 4 /FontBBox [{} {} {} {}] \
             /ItalicAngle {} /Ascent {} /Descent {} /CapHeight {} /StemV 80 /FontFile2 {file} 0 R >>",
            s(bbox.x_min),
            s(bbox.y_min),
            s(bbox.x_max),
            s(bbox.y_max),
            num(face.italic_angle()),
            s(ascent),
            s(face.descender()),
            s(face.capital_height().unwrap_or(ascent)),
        ),
    );
    w.stream(file, &format!("/Length1 {}", data.len()), data);
    w.stream(cmap, "", to_unicode(&f.used).as_bytes());
}

/// Six uppercase letters from an FNV-1a hash of the font index and glyphs.
fn subset_tag(index: usize, glyphs: impl Iterator<Item = u16>) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for v in std::iter::once(index as u64).chain(glyphs.map(u64::from)) {
        h = (h ^ v).wrapping_mul(0x0100_0000_01b3);
    }
    (0..6)
        .map(|i| char::from(b'A' + ((h >> (i * 8)) % 26) as u8))
        .collect()
}

/// `/W` array for the used glyphs, consecutive ids grouped: `[0 [600] 3 [500 600]]`.
/// `.notdef` (0) is always listed: it is drawn for missing characters, and
/// without an entry viewers give it the default width of 1000, not the one
/// layout measured.
fn widths(f: &FontUse) -> String {
    let mut out = String::from("[");
    let mut prev: Option<u16> = None;
    for &gid in std::iter::once(&0).chain(f.used.keys().filter(|&&g| g != 0)) {
        if prev.and_then(|p| p.checked_add(1)) == Some(gid) {
            out.push(' ');
        } else {
            if prev.is_some() {
                out.push_str("] ");
            }
            let _ = write!(out, "{gid} [");
        }
        let _ = write!(out, "{}", num(f.font.advance(gid)));
        prev = Some(gid);
    }
    if prev.is_some() {
        out.push(']');
    }
    out.push(']');
    out
}

fn to_unicode(used: &BTreeMap<u16, char>) -> String {
    let mut out = String::from(
        "/CIDInit /ProcSet findresource begin\n12 dict begin\nbegincmap\n\
         /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
         /CMapName /Adobe-Identity-UCS def\n/CMapType 2 def\n\
         1 begincodespacerange\n<0000> <FFFF>\nendcodespacerange\n",
    );
    let entries: Vec<_> = used.iter().collect();
    // The CMap format caps a bfchar block at 100 entries.
    for chunk in entries.chunks(100) {
        let _ = writeln!(out, "{} beginbfchar", chunk.len());
        for (gid, c) in chunk {
            let _ = write!(out, "<{gid:04X}> <");
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "{unit:04X}");
            }
            out.push_str(">\n");
        }
        out.push_str("endbfchar\n");
    }
    out.push_str("endcmap\nCMapName currentdict /CMap defineresource pop\nend\nend\n");
    out
}

/// PDF number: at most two decimals, no exponent.
/// `v` to two decimals without trailing zeros, as PDF content wants it.
fn num(v: f32) -> Num {
    Num(v)
}

struct Num(f32);

impl std::fmt::Display for Num {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.0;
        if !v.is_finite() {
            return f.write_str("0");
        }
        // An f32 times 100 is exact in f64, so this rounds like `{:.2}`.
        let hundredths = (f64::from(v) * 100.0).round_ties_even();
        if hundredths.abs() >= 1e15 {
            let s = format!("{v:.2}");
            return f.write_str(s.trim_end_matches('0').trim_end_matches('.'));
        }
        let n = hundredths as i64;
        let (whole, frac) = (n.unsigned_abs() / 100, n.unsigned_abs() % 100);
        if n < 0 {
            f.write_str("-")?;
        }
        match frac {
            0 => write!(f, "{whole}"),
            _ if frac % 10 == 0 => write!(f, "{whole}.{}", frac / 10),
            _ => write!(f, "{whole}.{frac:02}"),
        }
    }
}

#[derive(Default)]
struct Writer {
    out: Vec<u8>,
    /// Byte offset of each object; index is object number - 1.
    offsets: Vec<usize>,
    /// Encryption keys, when encrypting.
    security: Option<crate::crypt::Security>,
    /// The file identifier, for encryption and PDF/A.
    file_id: Option<[u8; 16]>,
    /// Objects to compress together in object streams: number and body.
    packed: Vec<(usize, String)>,
}

impl Writer {
    fn start(&mut self, id: usize) {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.offsets[id - 1] = self.out.len();
        self.out
            .extend_from_slice(format!("{id} 0 obj\n").as_bytes());
    }

    /// An object stored in a compressed object stream (§7.5.7); its strings
    /// are encrypted with the stream.
    fn pack(&mut self, id: usize, body: String) {
        if self.offsets.len() < id {
            self.offsets.resize(id, 0);
        }
        self.packed.push((id, body));
    }

    fn obj(&mut self, id: usize, body: &str) {
        let body = match &self.security {
            Some(sec) => crate::crypt::encrypt_strings(sec, id, body),
            None => body.to_owned(),
        };
        self.start(id);
        self.out.extend_from_slice(body.as_bytes());
        self.out.extend_from_slice(b"\nendobj\n");
    }

    /// Stream data and dictionary entries as written: encrypted when encrypting.
    fn sealed(&self, id: usize, dict: &str, data: Vec<u8>) -> (String, Vec<u8>) {
        match &self.security {
            Some(sec) => (
                crate::crypt::encrypt_strings(sec, id, dict),
                // Strings in the dictionary take the first numbers; the data its own.
                sec.encrypt(id, usize::MAX, &data),
            ),
            None => (dict.to_owned(), data),
        }
    }

    /// Flate-compressed stream; `extra` goes into its dictionary.
    fn stream(&mut self, id: usize, extra: &str, data: &[u8]) {
        let (extra, data) = self.sealed(id, extra, compress_to_vec_zlib(data, 6));
        self.start(id);
        self.out.extend_from_slice(
            format!(
                "<< /Length {} /Filter /FlateDecode {extra} >>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        self.out.extend_from_slice(&data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    /// Stream whose data is already encoded as `dict` says.
    fn raw_stream(&mut self, id: usize, dict: &str, data: &[u8]) {
        let (dict, data) = self.sealed(id, dict, data.to_vec());
        let data = data.as_slice();
        self.start(id);
        self.out
            .extend_from_slice(format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes());
        self.out.extend_from_slice(data);
        self.out.extend_from_slice(b"\nendstream\nendobj\n");
    }

    fn finish(mut self, info: Option<usize>) -> Vec<u8> {
        // The encryption dictionary goes last, unencrypted itself.
        let mut info = info.map(|i| format!(" /Info {i} 0 R")).unwrap_or_default();
        if let Some(dict) = self.security.as_ref().map(crate::crypt::Security::dict) {
            let n = self.offsets.len() + 1;
            self.start(n);
            self.out.extend_from_slice(dict.as_bytes());
            self.out.extend_from_slice(b"\nendobj\n");
            let _ = write!(info, " /Encrypt {n} 0 R");
        }
        if let Some(id) = self.file_id {
            let hex: String = id.iter().map(|b| format!("{b:02X}")).collect();
            let _ = write!(info, " /ID [<{hex}> <{hex}>]");
        }
        if !self.packed.is_empty() {
            return self.finish_packed(&info);
        }
        let xref = self.out.len();
        let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", self.offsets.len() + 1);
        for off in &self.offsets {
            // Offset 0 is the header, so it marks an unused object number.
            if *off == 0 {
                table.push_str("0000000000 65535 f \n");
            } else {
                let _ = writeln!(table, "{off:010} 00000 n ");
            }
        }
        let _ = write!(
            table,
            "trailer\n<< /Size {} /Root 1 0 R{info} >>\nstartxref\n{xref}\n%%EOF\n",
            self.offsets.len() + 1
        );
        self.out.extend_from_slice(table.as_bytes());
        self.out
    }

    /// Writes the packed objects in object streams of up to 200, then a
    /// cross-reference stream in place of the table (§7.5.8).
    fn finish_packed(mut self, trailer: &str) -> Vec<u8> {
        let packed = std::mem::take(&mut self.packed);
        // Object number to (object stream, index in it).
        let mut inside = vec![None; self.offsets.len() + 1];
        for chunk in packed.chunks(200) {
            let stm = self.offsets.len() + 1;
            let (mut header, mut body) = (String::new(), String::new());
            for (i, (id, obj)) in chunk.iter().enumerate() {
                let _ = write!(header, "{id} {} ", body.len());
                body.push_str(obj);
                body.push('\n');
                if let Some(slot) = inside.get_mut(*id) {
                    *slot = Some((stm, i));
                }
            }
            let first = header.len();
            self.stream(
                stm,
                &format!("/Type /ObjStm /N {} /First {first}", chunk.len()),
                (header + &body).as_bytes(),
            );
        }
        let xref_id = self.offsets.len() + 1;
        let size = xref_id + 1;
        let mut rows = Vec::with_capacity(size * 7);
        let mut row = |kind: u8, a: usize, b: usize| {
            rows.push(kind);
            rows.extend_from_slice(&u32::try_from(a).unwrap_or(u32::MAX).to_be_bytes());
            rows.extend_from_slice(&u16::try_from(b).unwrap_or(u16::MAX).to_be_bytes());
        };
        row(0, 0, 0xffff);
        let xref = self.out.len();
        for id in 1..size {
            match (inside.get(id).copied().flatten(), self.offsets.get(id - 1)) {
                (Some((stm, i)), _) => row(2, stm, i),
                (None, Some(&off)) if off != 0 => row(1, off, 0),
                // The cross-reference stream itself, written next.
                _ if id == xref_id => row(1, xref, 0),
                _ => row(0, 0, 0xffff),
            }
        }
        // Not encrypted: cross-reference streams never are.
        let data = compress_to_vec_zlib(&rows, 6);
        self.out.extend_from_slice(
            format!(
                "{xref_id} 0 obj\n<< /Type /XRef /Size {size} /W [1 4 2] /Root 1 0 R{trailer} /Length {} /Filter /FlateDecode >>\nstream\n",
                data.len()
            )
            .as_bytes(),
        );
        self.out.extend_from_slice(&data);
        self.out.extend_from_slice(
            format!("\nendstream\nendobj\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO: &[u8] = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");

    fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
        hay.windows(needle.len()).position(|w| w == needle)
    }

    #[test]
    fn xref_points_at_objects() {
        let fonts = [Font::new(NOTO).unwrap()];
        let mut doc = Document::new(&fonts);
        let run = |text| Text {
            font: 0,
            size: 12.0,
            color: Color::BLACK,
            word_spacing: 0.0,
            char_spacing: 0.0,
            text,
        };
        doc.add_page(595.0, 842.0);
        doc.text(72.0, 72.0, &run("Привет, world"));
        doc.rect(72.0, 80.0, 100.0, 1.0, Color::BLACK);
        doc.add_page(595.0, 842.0);
        doc.text(72.0, 72.0, &run("second"));
        let pdf = doc.finish();

        let tail = &pdf[find(&pdf, b"startxref\n").unwrap() + 10..];
        let xref: usize = std::str::from_utf8(tail)
            .unwrap()
            .lines()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let table = std::str::from_utf8(&pdf[xref..]).unwrap();
        assert!(table.starts_with("xref\n0 13\n"));
        for (i, line) in table.lines().skip(3).take(12).enumerate() {
            let off: usize = line[..10].parse().unwrap();
            assert!(
                pdf[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()),
                "object {}",
                i + 1
            );
        }
    }

    #[test]
    fn gradients() {
        let c = |r| Color {
            r,
            g: 0,
            b: 0,
            a: 255,
        };
        // Stops inside 0..1 get flat ends; a repeated position makes a hard edge.
        let f = gradient_function(&[(0.2, c(0)), (0.5, c(255)), (0.5, c(0)), (0.8, c(255))]);
        assert_eq!(f.matches("/FunctionType 2").count(), 4, "{f}");
        assert!(f.contains("/Bounds [20 50 80]"), "{f}");
        assert!(gradient_function(&[(0.3, c(255)), (0.3, c(0))]).contains("/Bounds [30]"));
        // All stops at the end: one flat piece of the first color.
        let flat = gradient_function(&[(1.0, c(9)), (1.0, c(0))]);
        assert!(
            flat.contains("/Bounds []") && flat.matches("/FunctionType 2").count() == 1,
            "{flat}"
        );
    }

    #[test]
    fn alpha_and_dashes() {
        let fonts = [Font::new(NOTO).unwrap()];
        let mut doc = Document::new(&fonts);
        doc.add_page(100.0, 100.0);
        let half = Color {
            a: 128,
            ..Color::BLACK
        };
        doc.rect(0.0, 0.0, 10.0, 10.0, half);
        doc.rect(0.0, 0.0, 10.0, 10.0, half);
        doc.dashed(10.0, 20.0, 50.0, 2.0, half, false);
        doc.rect(0.0, 0.0, 10.0, 10.0, Color::BLACK);
        doc.dashed(10.0, 20.0, 2.0, 50.0, Color::BLACK, true);
        let page = &doc.pages[0];
        assert_eq!(
            page.content.matches("/GA128 gs").count(),
            1,
            "{}",
            page.content
        );
        assert!(
            page.content
                .contains("0 0 0 RG 2 w 0 J [6 6] 0 d 10 79 m 60 79 l S Q")
        );
        assert!(page.content.contains("/GA255 gs\n0 0 0 rg"));
        // Dots inset by half their width; the q/Q pair keeps the page alpha at 255.
        assert!(
            page.content
                .contains("q 0 0 0 RG 2 w 1 J [0 4] 0 d 11 79 m 11 31 l S Q")
        );
        let pdf = String::from_utf8_lossy(&doc.finish()).into_owned();
        assert!(
            pdf.contains("/ExtGState << /GA128 << /ca 0.5 /CA 0.5 >> /GA255 << /ca 1 /CA 1 >> >>")
        );
    }

    #[test]
    fn to_unicode_maps_glyphs() {
        let used = BTreeMap::from([(0x12, 'Я'), (0x13, '😀')]);
        let cmap = to_unicode(&used);
        assert!(cmap.contains("2 beginbfchar\n<0012> <042F>\n<0013> <D83DDE00>\n"));
    }

    #[test]
    fn widths_group_consecutive_ids() {
        let font = Font::new(NOTO).unwrap();
        let used = BTreeMap::from([(3, ' '), (4, '!'), (10, 'x')]);
        let w = widths(&FontUse {
            font: &font,
            used,
            drawn: true,
        });
        assert!(
            w.starts_with("[0 [")
                && w.contains("] 3 [")
                && w.contains("] 10 [")
                && w.ends_with("]]"),
            "{w}"
        );
    }

    #[test]
    fn numbers() {
        assert_eq!(num(12.0).to_string(), "12");
        assert_eq!(num(0.126).to_string(), "0.13");
        assert_eq!(num(-0.001).to_string(), "0");
        assert_eq!(num(f32::NAN).to_string(), "0");
        assert_eq!(num(1e20).to_string(), "100000002004087734272");
        // Matches the formatter, ties included.
        let reference = |v: f32| {
            let s = format!("{v:.2}");
            let s = s.trim_end_matches('0').trim_end_matches('.');
            if s == "-0" {
                "0".to_string()
            } else {
                s.to_string()
            }
        };
        for i in -30_000..30_000 {
            for v in [i as f32 / 8.0, i as f32 * 0.0137, i as f32 * 7.31] {
                assert_eq!(num(v).to_string(), reference(v), "{v}");
            }
        }
    }
}

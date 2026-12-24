# html_pdf

Renders HTML and CSS to a paginated PDF without a browser. The Rust library has two
dependencies, `ttf-parser` and `miniz_oxide`. The same code ships to npm as `@rosperitus/html-pdf`,
a 424 KB WebAssembly module (170 KB gzipped) for Node.js and browsers.

It targets documents: reports, invoices, articles. Text breaks into lines and pages, tables
repeat their header on every page, and fonts are embedded as subsets, so a four-font document
comes out at about 55 KB. Links stay clickable, `href="#id"` jumps to the element
with that id, and `h1`–`h6` become the PDF's bookmark outline. On one core the native build renders a 792-page report (3.3 MB of
HTML) in 360 ms, about 2200 pages per second (`examples/bench.rs`).

It is not a browser engine. There is no JavaScript, no floats or positioning, flexbox and
grid cover the common document layouts only, and nothing is fetched from the network. See [Limitations](#limitations).

## Rust

The crate is not on crates.io yet; add it by path or git:

```toml
[dependencies]
html_pdf = { path = "../html-pdf" }
```

```rust,no_run
use html_pdf::{Font, Options, render};

let regular = std::fs::read("NotoSans-Regular.ttf")?;
let bold = std::fs::read("NotoSans-Bold.ttf")?;
let opts = Options::new(vec![Font::new(&regular)?, Font::new(&bold)?]);

let pdf = render("<h1>Invoice 42</h1><p>Total: <b>1 250 ₽</b></p>", &opts)?;
std::fs::write("invoice.pdf", pdf)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

`Font` borrows the font bytes, so they have to outlive the `Options`. The caller always
supplies fonts: the library does not read system fonts.

### Page size, margins and images

`Options::new` gives A4 with 1 cm margins. Sizes are in points (1/72 inch). A `@page` rule in
the document overrides both.

```rust,no_run
use html_pdf::{Font, Options, render};

let font = std::fs::read("NotoSans-Regular.ttf")?;
let mut opts = Options::new(vec![Font::new(&font)?]);
opts.page_size = (612.0, 792.0); // US Letter
opts.margin = [36.0; 4]; // top, right, bottom, left: half an inch

// `<img src>` values other than data: URIs and `<link rel="stylesheet">` hrefs
// go through this loader.
let dir = std::path::PathBuf::from("assets");
opts.resources = Some(Box::new(move |src| std::fs::read(dir.join(src)).ok()));

let pdf = render(r#"<img src="logo.png" width="120"><p>Report</p>"#, &opts)?;
std::fs::write("report.pdf", pdf)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

An image that the loader cannot provide, or that is not a JPEG, PNG, GIF, WebP or SVG, is left out,
the way a browser leaves out a broken image.

### PDF/A

`opts.pdfa = true` writes PDF/A-2b, the archival profile, or PDF/A-3b when the document embeds
attachments. The PDF gets XMP metadata mirroring the document information, an sRGB output
intent and a file identifier. Characters no font has are left as gaps rather than drawn as
`.notdef` boxes. PDF/A forbids encryption, so `render` returns `Error::Options` when both are
set. The output passes veraPDF.

### Tagged PDF

`opts.tagged = true` adds the logical structure that screen readers and reflow use, and
declares PDF/UA-1. Elements map to standard structure types: `h1`–`h6` to `H1`–`H6`, `p`,
lists to `L`/`LI` with the marker as `Lbl`, tables to `Table`/`TR`/`TH`/`TD` with
`colspan`, `rowspan` and header scope, `img` and `svg` to `Figure` with their `alt`
(`aria-label`, or an SVG `<title>`), `a href` to `Link` with its annotation, footnotes to `Note`,
`lang` attributes to `/Lang`. Backgrounds, borders, text shadows, page-margin boxes and images
with an empty `alt` are marked as artifacts. The structure goes into compressed object streams.

Conformance also depends on the HTML. veraPDF accepts the output as PDF/UA-1 when the document
has a `<title>`, `<html lang>`, `alt` text for every image, and headings without skipped
levels. It combines with `pdfa` (PDF/A-2b and PDF/UA-1 at once) and with `encryption`.

### Passwords

`opts.encryption` encrypts the PDF with AES-128 (the standard security handler, revision 4,
read by PDF 1.6 and later viewers). The user password opens the document; an empty one opens
it without a prompt and only the permissions apply. Printing, copying and changes stay off
unless allowed; the owner password lifts these restrictions. Passwords take Latin-1 characters.

```rust,no_run
use html_pdf::{Encryption, Font, Options, render};

let font = std::fs::read("NotoSans-Regular.ttf")?;
let mut opts = Options::new(vec![Font::new(&font)?]);
opts.encryption = Some(Encryption {
    user_password: "open-me".into(),
    owner_password: "admin".into(),
    allow_print: true,
    ..Encryption::default()
});
std::fs::write("secret.pdf", render("<p>Salaries</p>", &opts)?)?;
# Ok::<(), Box<dyn std::error::Error>>(())
```

### Errors

`render` returns `Err(Error::Font)` when no fonts are given, and `Font::new` returns it for a
file that is not a TrueType font, uses CFF outlines (`.otf`), or forbids embedding in its
license flags. `Err(Error::TooManyPages)` stops documents that would exceed 100 000 pages,
which only happens with absurd lengths such as a 30-digit `margin-top`. Malformed HTML and CSS
never fail: they are recovered from the way a browser recovers.

## Node.js

```sh
npm install @rosperitus/html-pdf
```

```js
import { readFileSync, writeFileSync } from 'node:fs';
import { render } from '@rosperitus/html-pdf';

const pdf = render('<h1>Hello</h1><p>From Node.js.</p>', {
  fonts: [readFileSync('NotoSans-Regular.ttf'), readFileSync('NotoSans-Bold.ttf')],
});
writeFileSync('hello.pdf', pdf);
```

The Node.js build loads the WebAssembly module synchronously on import, so `render` is ready
to call. `require('@rosperitus/html-pdf')` works the same way from CommonJS.

All options:

```js
const pdf = render(html, {
  fonts: [regular, bold, italic],   // Uint8Array, Buffer or ArrayBuffer; required
  pageSize: [595.28, 841.89],       // points; A4 by default
  margin: 28.35,                    // points; one number or [top, right, bottom, left]
  resources: (src) => images.get(src), // bytes for <img src> or <link href>, or undefined to skip
  pdfa: true,                       // PDF/A-2b (3b with attachments); not with encryption
  tagged: true,                     // structure tree for screen readers, PDF/UA-1
  encryption: {                     // AES-128 passwords; restrictions apply without the owner password
    userPassword: 'open-me',        // '' opens without a prompt
    ownerPassword: 'admin',
    allowPrint: true,               // allowCopy, allowModify: false unless given
  },
});
```

`render` returns a `Uint8Array` and throws an `Error` with a message such as
`font: no fonts given` or `options.margin must be a number or [top, right, bottom, left]`.

## Browser

The browser build is an ES module. Call its default export once to load the `.wasm` file. By
default it is fetched from next to the JavaScript file through
`new URL('html_pdf_bg.wasm', import.meta.url)`; if your bundler does not copy it, serve the file
yourself and pass its URL: `await init({ module_or_path: '/assets/html_pdf_bg.wasm' })`.

```js
import init, { render } from '@rosperitus/html-pdf';

await init();
const font = await (await fetch('/fonts/NotoSans-Regular.ttf')).arrayBuffer();

const pdf = render(document.querySelector('#invoice').outerHTML, { fonts: [font] });

const link = document.createElement('a');
link.href = URL.createObjectURL(new Blob([pdf], { type: 'application/pdf' }));
link.download = 'invoice.pdf';
link.click();
```

`resources` is called synchronously, so fetch images and stylesheets first:

```js
const sources = [
  ...[...doc.querySelectorAll('img')].map((img) => img.getAttribute('src')),
  ...[...doc.querySelectorAll('link[rel~=stylesheet i]')].map((l) => l.getAttribute('href')),
];
const images = new Map(
  await Promise.all(sources.map(async (src) => [src, await (await fetch(src)).arrayBuffer()])),
);
const pdf = render(html, { fonts: [font], resources: (src) => images.get(src) });
```

`examples/browser/index.html` is a live editor: HTML on the left, the PDF on the right,
re-rendered on each keystroke. Serve the repository root (`python3 -m http.server`) and open
`/examples/browser/`.

## Building the npm package

Requires `wasm-pack` and the `wasm32-unknown-unknown` target.

```sh
sh npm/build.sh   # writes npm/node (CommonJS) and npm/web (ES module)
cd npm && npm test
npm publish       # from npm/
```

`package.json` sends Node.js to `node/` and everything else, bundlers and browsers, to `web/`
through its `exports` field.

## What is supported

**HTML.** Any tag parses; unknown tags lay out by their CSS `display`. Default styles follow
browsers for `h1`–`h6`, `p`, `div`, `span`, `b`, `strong`, `i`, `em`, `u`, `s`, `del`, `ins`,
`a`, `code`, `pre`, `kbd`, `blockquote`, `hr`, `br`, `ul`, `ol`, `li`, `dl`, `dt`, `dd`,
`table` and its parts, `img`, `figure`, `small`, `big`, `mark`, `q` (curly quotes, single
when nested), `fieldset` and `legend` (the legend does not cut the border), `menu`, and the
HTML5 sectioning elements; the `hidden` attribute hides an element. The parser
numbers lists by `start`, `value`, `reversed` and `type` (`1`, `a`, `A`, `i`, `I`), and
implies `html`, `body`, `tbody` and `tr`, closes `p`, `li` and table cells the way browsers do,
and decodes numeric and common named character references.

**CSS sources.** `<style>` elements, `style` attributes and `<link rel="stylesheet">` files
returned by `resources`, cascaded in document order. `@import` is not followed. `@media print`
and `@media all` apply, other media do not; the same goes for the `media` attribute of `<link>`.
Old presentational attributes act as author rules of lowest priority, as in browsers:
`bgcolor`, `align`, `valign`, `width`, `height` and `nowrap` on tables and cells, `border`,
`cellpadding` and `cellspacing` on tables, `align` on blocks and `<font color>`. That is
enough for HTML email templates and other old table layouts.

**Inline blocks.** `display: inline-block` lays its content out as a block, shrink-to-fit or
as wide as its `width`, and places it on the line as one unbreakable box aligned by the
baseline of its last line, as in browsers: badges, buttons, side-by-side columns.

**Inline boxes.** `padding`, `border`, horizontal `margin`, `background` and `border-radius`
on inline elements, for badges, `<kbd>` keys and highlighted code. Like in browsers, vertical
padding and borders paint above and below the text without moving lines apart. A box broken
across lines loses its border and corners where it breaks. Vertical margins of inline
elements are ignored.

**Generated content.** `::before` and `::after` (also with one colon) with `content` made of
strings, `attr(name)` and counters; they take any other property, so `content: ""; display:
block; clear: both` clears floats. `::marker` styles a list item's marker (color, font) and
replaces its text with `content`, counters included. `::first-letter` styles a block's first
letter and the punctuation before it; with `float: left` and a large `font-size` it makes a
drop cap. It inherits from the block, not from an inline element the letter sits in. Other
pseudo-elements (`::first-line`) drop their rules.

**Ruby.** `<ruby>` puts each `<rt>` annotation at half size, centered above its base, and hides
`<rp>`. `<rtc>` and `ruby-position` are not supported.

**Forms.** Controls print as they look in a browser at rest: `<input>` with its `value` or
grey `placeholder` (dots for `password`), checkboxes and radio buttons filled when `checked`,
buttons with their label, `<select>` with its `selected` (else first) option, and `<textarea>`
with its text. The UA sheet draws them, so CSS restyles them; `size`, `cols` and `rows` are
ignored.

**Footnotes.** `float: footnote` moves an element to the bottom of the page its call is on,
under a short rule; a superscript number takes its place in the text and `1. ` starts the
note. Lines move to the next page to leave the notes room. Notes called from table cells,
columns, flex or grid items do not reserve room, and a footnote inside another stays in its
text. `::footnote-call` and `::footnote-marker` cannot be styled.

**Tables of contents.** `target-counter(attr(href), page)` shows the page of the element a
`#id` link points to, and `leader('.')` (or `dotted`, `solid`, `space`) fills the rest of the
line with the pattern, so the number after it sits at the right edge:

```css
.toc a::after { content: leader('.') target-counter(attr(href), page) }
```

The document is laid out twice to learn the pages. A target that does not exist shows no
number. Only the `page` counter of the target is supported.

**Counters.** `counter-reset`, `counter-set` and `counter-increment` with `counter(name, style)`
and `counters(name, ".", style)` in `content`, scoped as in CSS Lists 3: numbered headings
(`h2::before { counter-increment: h2; content: counter(h2) ". " }`) and outline lists 1.2.3.
Styles are those of `list-style-type`. Lists still number their markers on their own: the
`list-item` counter is not exposed.

**Formatting contexts.** `overflow` other than `visible`, `display: flow-root`, floats, table
cells and flex items contain the floats inside them and keep their children's margins in, so
the usual clearfix tricks work. Such boxes, tables, flex and grid containers and block images
sit beside floats outside them, narrowed to the room left, or below them when the room is
narrower than their content. `overflow: hidden` (and `clip`, `auto`, `scroll`) clips the content
to the padding box, rounded by `border-radius`: images in rounded cards, long lines, and lines
below a set height, which then add no pages. Floats and positioned boxes inside paint later and
are not clipped. With `text-overflow: ellipsis` a line too wide for such a box ends in "…"
(or "..." when the font lacks it), usually with `white-space: nowrap`.

**Variables and calc.** Custom properties (`--brand: #1a4d8f`) inherit and are used with
`var(--brand)` or `var(--brand, fallback)` in any property, shorthands included; a variable
may refer to others, and cycles or missing variables without a fallback drop the
declaration. `calc()` works when its terms share a unit kind, such as `calc(var(--gap) * 2)`
or `calc(1in - 12pt)`; mixing percentages with absolute lengths (`calc(100% - 20pt)`) is not
supported and drops the declaration.

**Selectors.** Type, `.class`, `#id`, `*`, attributes (`[a]`, `=`, `~=`, `^=`, `$=`, `*=`,
`|=`), all four combinators (` `, `>`, `+`, `~`) and comma groups. Pseudo-classes:
`:first-child`, `:last-child`, `:only-child`, `:nth-child()`, `:nth-last-child()`, their
`-of-type` forms, `:not()` with a compound selector, `:root`, `:empty` and `:link`.
`:hover`, `:focus` and other interaction states never match. Specificity follows Selectors
Level 3; `!important` and `inherit` work as in CSS 2.1. A rule with any other selector (pseudo-elements like `::before`,
the `i` flag in `[a=b i]`) is dropped whole, as the CSS spec requires.

**Properties.** `display`, `margin`, `padding`, `border` (all styles: `double` as two lines,
`groove`, `ridge`, `inset` and `outset` shaded from the top left; corners are not mitered), `border-radius` (circular or elliptical with `/`, percentages of each side, on boxes and images; borders of several colors
or styles keep square corners), `box-shadow` (the first outer shadow, blur drawn as layers;
it shows through transparent backgrounds), `outline` and `outline-offset` (painted under the
content, not over it), `opacity` (on blocks and images; each part of a box
fades on its own, so overlapping parts show through each other), `width`,
`height`, `min-width`/`max-width`, `min-height`/`max-height` (not on images), `box-sizing`, `color`, `background-color`, `font` and `font-family/size/weight/style`,
`line-height`, `text-align` including `justify`, `text-indent`, `text-transform`, `letter-spacing`, `word-spacing`,
`overflow-wrap: anywhere | break-word` and `word-break: break-all` (words split anywhere, and
tables shrink around long URLs), `hyphens` (`manual` breaks at
`&shy;`, `auto` also hyphenates Russian and English words; the language comes from the
alphabet of the word), `text-decoration` (underline, line-through, overline; `solid`, `double`, `dotted`,
`dashed` and a color, also as `text-decoration-line/style/color`), `text-shadow` (sharp
copies: blur is ignored), `white-space`, `vertical-align` (table cells; `sub`, `super` and lengths inline, so `<sub>` and `<sup>` work), `list-style-type`, `list-style-position` (`inside` puts the marker on the first line),
`border-collapse`, `border-spacing`. Units: `px pt pc in cm mm Q em rem ex ch %`.

**Backgrounds.** `background-image` takes `url()` (JPEG or PNG through `resources`) or
`linear-gradient()` with an angle or `to` a side or corner and color stops with positions,
so `linear-gradient(45deg, red 0 30%, yellow 30%)` makes hard stripes. `background-size`
(`cover`, `contain`, lengths), `background-position` (keywords, lengths, percentages) and
`background-repeat` place images; the `background` shorthand sets them all. Backgrounds are
painted over the border box, clipped to its rounded corners, and continue across a page break.
One layer is drawn: in `background: a, b` only the last. Gradient stops with different alpha
draw opaque, and radial gradients are not supported.

**Flexbox and grid.** Flex rows: `flex-direction: row | row-reverse`, `flex-wrap`, `flex`,
`flex-grow/shrink/basis`, `flex-flow`, `justify-content`, `align-items`, `align-self`, `order`,
`gap`, and `auto` margins that push items apart. Grids: `grid-template-columns` with lengths,
`%`, `fr`, `auto`, `minmax()` and `repeat()` including `auto-fill`/`auto-fit`, `gap`, and
`grid-column` and `grid-row` with line numbers or `span`, `grid-template-areas` with `grid-area`
names or lines, and `grid-template-rows` whose lengths are row minimums (`fr` rows act as
`auto`). Items without a row fill free cells row by row. An item spanning rows sits in its
first row and leaves the cells below it empty. Each item lays out
in its own column, so a tall item breaks across pages line by line and a short one is stretched
to the height of its line. Flex columns (`column`, `column-reverse`) stack items in the page
flow with `gap`, uncollapsed margins and `align-items`/`align-self` across; items do not grow
or shrink along the column and `justify-content` has no effect there.

**Columns.** `columns`, `column-count`, `column-width`, `column-gap` (`1em` by default) and
`column-rule` split a block's content into columns of equal height, as in a newspaper. Content
longer than the room left on the page fills columns as tall as that room and goes on in sets
of columns on the next pages; the last set is not balanced and a box split between columns
paints its background in the first only.

**Floats.** `float: left | right` on blocks and images, with `clear`. A float is as wide as
its content or its `width`, sits beside earlier floats when there is room, and the lines of
following paragraphs wrap around it; it paints over the backgrounds of the blocks it overlaps,
as in browsers. A float inside a paragraph starts a new line. Line widths beside a float are
planned with the paragraph's line height, so lines much taller than that wrap a little off.

**Positioning.** `position: relative` shifts a block by `top`/`left` (or `bottom`/`right`)
without moving anything else. `position: absolute` takes a box out of the flow and places it
with `top`, `right`, `bottom`, `left` (and `inset`) in the padding box of the nearest positioned
block, or on the first page; without offsets it stays where it would have been. `position:
fixed` repeats the box on every page, placed in the page area: watermarks, stamps, running
footers made of HTML. Absolutely positioned boxes paint over everything else in `z-index` order,
then document order; a negative `z-index` puts a box under the page content. Relative boxes
ignore `z-index`, and `top` with `bottom` does not stretch an auto height. An inline
element with `position: relative` is not a containing block: offsets inside it count from the
nearest positioned block.

**Pages.** `@page { size; margin }` with named sizes (A3, A4, A5, A6, B4, B5, JIS-B4, JIS-B5,
letter, legal, ledger) and `landscape`. Headers and footers go in margin boxes:

```css
@page {
  margin: 2cm;
  @top-right { content: "Quarterly report"; font-size: 8pt; color: gray }
  @bottom-center { content: "Page " counter(page) " of " counter(pages) }
}
@page :first { @top-right { content: none } }  /* a title page without the header */
```

Running headers take text from the document: `string-set` on an element stores its text
(`content()`), strings and `attr()` under a name, and `string(name)` in a margin box shows
the first value set on the page, or the last one set before it. `string(name, last)` takes
the last one on the page instead:

```css
h1 { string-set: chapter content() }
@page { @top-center { content: string(chapter) } }
```

Only blocks set strings, and `counter()` inside `string-set` shows nothing; a number from an
`h1::before` counter is part of `content()`.

`@page :first`, `:left` and `:right` rules override the plain one on the pages they select;
the first page is a right page. Their margin boxes replace the plain rule's box at the same
position (`content: none` hides it), and their `margin-left` and `margin-right` move the page
area, for mirrored margins. `@page :first` may also set its own top and bottom margins, for a
title page that starts lower; a first page area taller than the others keeps their height. The
width of the page area comes from the plain `@page` (or the named one, below), and only `:first`
changes vertical margins; `:blank` is ignored.

Named pages put part of a document on pages of another size, such as a landscape table in a
portrait report:

```css
@page wide { size: A4 landscape; margin: 1cm; @top-center { content: "Appendix" } }
.appendix { page: wide }
```

A named rule overrides the plain one's size, margins and margin boxes; `:first`, `:left` and
`:right` still apply over it. A change of page starts a new page. Content between changes is
laid out on its own, so a box that holds content for several pages, like a wrapper `div`,
repeats its margins, borders and padding on each run. Page numbers run through the whole
document. Page names ignore case, `@page name:first` is ignored, and after 1000 changes the
rest of the document stays on the last page kind.

`break-before`, `break-after` and `break-inside` (and the older `page-break-*`) take `page`
(`always`, `left` and `right` act as `page`) and `avoid`. Forced breaks work on blocks, table
rows and row groups (`tbody`), and between items of a column flex container; as in browsers,
inline elements and items of a flex row do not break. `orphans` and `widows` default to 2.
Headings carry `break-after: avoid`: a heading that would end a page moves to the next one
together with the block after it. Table rows never split, and rows from `thead` repeat at the
top of each page.

**Tables.** Column widths follow the content, as in browsers' automatic table layout; cell
widths in points or percent are respected. A table too wide for the page even at its narrowest
does not run off it: its widest columns shrink and the long words in them split. `colspan`, `rowspan` and `caption` work.

**Images.** JPEG goes into the PDF unchanged. PNG without transparency is copied without
decoding; PNG with an alpha channel is decoded to split out a soft mask, and interlaced PNG is
decoded and stored row by row. `tRNS` transparency works: a color key for gray and RGB images,
alpha per palette entry for indexed ones. GIF shows its first frame, with its transparent color. WebP, lossless and lossy, with alpha,
is decoded; an animated one shows its first frame. Images are sized by
CSS, `width`/`height` attributes or their pixel size (1 px = 0.75 pt), and scaled down to fit
the line and the page. `srcset` and the `<source>`s of a `<picture>` are tried before `src`,
densest first, skipping `<source>`s whose `media` is not print or whose `type` is not PNG or
JPEG; a `2x` image shows at half its pixel size. `sizes` is ignored.

**Attachments.** `<link rel="attachment" href="data.csv" title="Raw data">` embeds the file,
loaded through `resources` or from a `data:` URI, as WeasyPrint does; viewers list it in their
attachments pane.

**SVG.** Inline `<svg>` and SVG files in `<img>` and `background-image` become vector
drawings: `rect`, `circle`, `ellipse`, `line`, `polyline`, `polygon` and `path` (arcs
included), `g` and `transform`, `viewBox` with `preserveAspectRatio`, `fill`, `stroke` and their
opacities, `fill-rule`, line caps, joins and dashes, from attributes or `style=""`. SVG text,
`<use>`, clip paths, masks and `<style>` rules are not drawn; a gradient paints with its first
stop's color.

**Document information.** The first `<title>` becomes the PDF title, which viewers show in
place of the file name, and `<meta name>` `author`, `description`, `keywords` and `generator`
fill Author, Subject, Keywords and Creator. `<html lang>` sets the document language.

**Fonts.** TrueType (`.ttf`) only. `@font-face` rules add fonts loaded through `resources`
(or `data:` URIs) under their `font-family`, `font-weight` and `font-style`; `local()` and
WOFF sources are skipped, and the first source that loads as TrueType is used. `font-family` picks a font by the family name stored in
the file, then by italic and closest weight. Families that match nothing, generic ones such
as `monospace` included, use the first font. Each font is embedded as a subset of the glyphs
the document uses, with a ToUnicode map, so text can be searched and copied.

## Limitations

- No transforms or JavaScript. `justify-items` is not supported in grids. `inline-flex` and
  `inline-grid` are block-level.
- Nothing is fetched by the library itself: images and stylesheets come only through
  `resources`, which gets the URL as written (`file://` and relative paths are up to it).
- A character missing from the chosen font is drawn from another of the given fonts that has
  it, closest in weight and style; only when none has it does it draw as an empty box. Color
  emoji fonts (CBDT, COLR) are not supported. Fonts that end up drawing nothing are not
  embedded, so it costs nothing to pass a symbol font just in case.
- Pair kerning from the font's GPOS `kern` feature (or its old `kern` table) is applied, but
  there is no other text shaping: no ligatures and no complex scripts such as Devanagari.
  Latin, Cyrillic, Greek and Hebrew render correctly; Arabic letters are joined through their
  presentation forms (the font needs them), without OpenType marks or ligatures beyond lam-alef.
- Right-to-left text follows a reduced bidi algorithm: `dir`/`direction`, `<bdo>` and
  `unicode-bidi: bidi-override`, words reordered on each line with numbers and Latin kept in
  order, `text-align: start`/`end` by direction. Words mixing directions keep the first one,
  and inline boxes around right-to-left words may lose their borders and padding.
- Hyphenation covers Russian and English only, by built-in rules rather than dictionaries.
  Russian rules split syllables well; English rules are conservative: they find points at
  common suffixes and prefixes and between two consonants, and miss many others. Other
  languages break at spaces and soft hyphens only.

## Repository

| Path | Contents |
|---|---|
| `src/` | The library: `html.rs`, `css.rs`, `style.rs`, `layout.rs`, `layout/table.rs`, `pdf.rs`, `subset.rs`, `image.rs`, `font.rs` |
| `wasm/` | WebAssembly bindings (`wasm-bindgen`) |
| `npm/` | npm package: `package.json`, build script, Node.js test |
| `examples/render.rs` | `cargo run --release --example render -- in.html out.pdf font.ttf...` |
| `examples/bench.rs` | Synthetic report benchmark |
| `examples/browser/` | In-browser live editor |
| `tests/showcase.html` | A page that uses every supported feature, with its PDF |

```sh
cargo test
cargo clippy --all-targets -- -D warnings
```

## License

MIT, see [LICENSE](LICENSE).

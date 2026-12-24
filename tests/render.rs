use html_pdf::{Font, Options, render};

const NOTO: &[u8] = include_bytes!("fixtures/NotoSans-Regular.ttf");

fn find(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn renders_document() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let pdf = render(
        "<h1>Заголовок</h1><p style='background: #eee'>Текст</p>",
        &opts,
    )
    .unwrap();
    assert!(pdf.starts_with(b"%PDF-1.7"));
    assert!(pdf.ends_with(b"%%EOF\n"));
    assert!(find(&pdf, b"+NotoSans-Regular /Encoding /Identity-H"));
    assert!(find(&pdf, b"/MediaBox [0 0 595.28 841.89]"));
    // The embedded font is a subset, far below the 600 KB original.
    assert!(pdf.len() < 30_000, "{} bytes", pdf.len());
}

#[test]
fn page_rule_sets_size() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let pdf = render("<style>@page { size: letter landscape }</style>x", &opts).unwrap();
    assert!(find(&pdf, b"/MediaBox [0 0 792 612]"));
}

#[test]
fn requires_a_font() {
    assert!(render("x", &Options::new(Vec::new())).is_err());
}

#[test]
fn survives_hostile_input() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let deep = "<div style='padding: 1pt; border: 1pt solid'>".repeat(2000);
    let nested_avoid = format!(
        "{}{}",
        "<div style='break-inside: avoid; padding-top: 3pt'>".repeat(300),
        "<p>x</p>".repeat(100)
    );
    let keep_chain = "<h2>h</h2>".repeat(3000);
    let deep_flex = format!(
        "{}x",
        "<div style='display: flex; padding: 1pt'><div style='flex: 1'>".repeat(120)
    );
    let many_items = format!(
        "<div style='display: flex; flex-wrap: wrap'>{}</div>",
        "<span style='width: 1pt'>a</span>".repeat(3000)
    );
    let deep_absolute = format!(
        "{}x",
        "<div style='position: absolute; left: 1pt; top: 1pt'>".repeat(500)
    );
    let fixed_everywhere = format!(
        "{}{}",
        "<div style='position: fixed; top: 0'>w</div>".repeat(2000),
        "<p style='break-after: page'>p</p>".repeat(300)
    );
    let floats = format!(
        "{}<p>{}</p>",
        "<div style='float: left; width: 1pt; height: 500pt'>f</div>".repeat(3000),
        "word ".repeat(500)
    );
    let laughs = format!(
        "<style>:root {{ --a0: xx; {} }} p {{ font-family: var(--a39); color: var(--c, var(--d, var(--e))) }}</style><p>x</p>",
        (1..40)
            .map(|i| format!("--a{i}: var(--a{p}) var(--a{p}) var(--a{p});", p = i - 1))
            .collect::<String>()
    );
    let scoped_vars = format!(
        "<style>:root {{ {} }}</style>{}",
        (0..2000)
            .map(|i| format!("--v{i}: {i}pt;"))
            .collect::<String>(),
        "<div style='--a: 1pt; padding: var(--v7) var('>x</div>".repeat(5000)
    );
    let grid = "<div style='display: grid; grid-template-columns: repeat(100000, 1fr) \
                repeat(auto-fill, minmax(0, 1fr)); gap: -5pt'>\
                <i style='grid-column: 99999 / -99999'>a</i><i style='grid-column: span 4000000000'>b</i>\
                <i style='grid-column: -1 / 1'>c</i></div>";
    // Selectors that backtrack exponentially without match restarts.
    let inline_blocks = format!(
        "{}x{}",
        "<span style='display: inline-block; padding: 1pt; border: 1pt solid; width: 99%'>"
            .repeat(250),
        "<i style='display: inline-block; width: 1pt; float: left'>a b</i> ".repeat(500)
    );
    let siblings = format!(
        "<style>q ~ p ~ p ~ p ~ p ~ p {{ color: red }}</style>{}",
        "<p>x</p>".repeat(3000)
    );
    let ancestors = format!(
        "<style>q div div div div div div {{ color: red }}</style>{}x",
        "<div>".repeat(250)
    );
    for src in [
        deep.as_str(),
        nested_avoid.as_str(),
        keep_chain.as_str(),
        siblings.as_str(),
        inline_blocks.as_str(),
        deep_flex.as_str(),
        many_items.as_str(),
        deep_absolute.as_str(),
        laughs.as_str(),
        "<style>@page w { size: 1e30pt 0.0001pt; margin: -1e30pt } @page W { size: landscape } .w { page: w } .n { page: 9x }</style>\
         <div class=w style='position: fixed'>f</div><p class=w>a</p><p class=n style='display: none'>b</p><table><tr><td class=w>c</td><td>d</td></tr></table><span class=w>e</span>g",
        "<style>a::after{content: leader('') target-counter(attr(href)) target-counter(attr(href, page) leader(((( 'x' }\
         b::before{content: leader(' ') leader('.') target-counter(attr(id), page, nonsense); display:block; font-size: 0}\
         i::after{content: leader('.'); font-size: 300pt; letter-spacing: -1e30pt; display: block}</style>\
         <a href='#'>x</a><b id=q>y</b><i>z</i><table><tr><td><a href='#q'>c</a></td></tr></table>",
        "<style>@page { @top-left { content: string() string(x, last) string(, ) } } h1 { string-set: x content(before) attr(), , none, y \"a } \
         p { string-set: x content(), x 'b' } span { string-set: z content() }</style><h1 title=t>a</h1><p>b<span>c</span></p>",
        "<div style='height: 1e6pt; background: url(x.png) 0 0 / 0.0001pt 1e30pt, red'>a</div>\
         <div style='background: linear-gradient(1e30deg, red -1e30%, blue 1e30%, lime, red 0) url(\\'q\\'); border-radius: 50%; padding: 1e9pt'>b</div>\
         <span style='background-image: linear-gradient(to left, transparent, red); background-size: 0 0; padding: 1pt'>c</span>\
         <div style='background: URL(  ) no-repeat; background-position: 1e30pt -1e30pt; background-size: contain'>d</div>",
        "<p style='outline: 1e38pt solid; outline-offset: -1e38pt; border-radius: 9pt'>a <span style='outline: thick dotted red; outline-offset: -3em'>b</span></p>",
        "<style>@page { size: 100pt 100pt; margin: 0 } @page :first { margin: 1e30pt 0 -1e30pt }</style>\
         <p style='break-before: page'>a</p><div style='position: absolute; bottom: 0'>b</div><div style='position: fixed'>c</div>",
        "<div style='overflow:hidden;text-overflow:ellipsis;text-overflow:\"x\";white-space:nowrap;width:0'>a<img src=x>b c</div>\
         <div style='overflow:hidden;text-overflow:ellipsis;width:1pt;padding:0 1e9pt'><span style='padding:0 5pt;border:1pt solid'>wordwordword</span></div>",
        "<div style='overflow:hidden;height:-5pt;border-radius:1e30pt'><div style='overflow:clip;position:absolute'>a</div>\
         <table><tr><td style='overflow:hidden;height:0'>b<div style='overflow:hidden;float:left'>c</div></td></tr></table></div>",
        "<div style='opacity:-1;opacity:NaN;opacity:1e40'><span style='opacity:.5'>a</span>\
         <img src=x style='opacity:0'><div style='position:fixed;opacity:.01'>b</div></div>",
        "<div style='box-shadow: 1e30pt -1e30pt 1e30pt -1e30pt rgba(0,0,0,.5); border-radius: 50%'>a</div>\
         <span style='box-shadow: 0 0 1e9pt red, inset 1pt 1pt; padding: 1pt'>b</span>\
         <p style='box-shadow: 1pt; box-shadow: 1pt 2pt 3pt 4pt 5pt; box-shadow: red red 1pt 1pt'>c</p>",
        "<table><tr><td><div style='float:left;height:1e30pt;position:relative'><span style='position:absolute'>a</span></div>\
         <div style='overflow:hidden;display:flow-root'><i style='float:right;width:1e9pt'>b</i></div></td></tr></table>",
        "<p>a<sup style='vertical-align:1e30pt'>b<sub style='vertical-align:-1e30pt'>c</sub></sup>\
         <span style='vertical-align:-400%;font-size:1e9pt'>d</span><sup><sup><sup><img src=x></sup></sup></sup></p>",
        "<style>* { counter-reset: a 2147483647 b; counter-increment: a 2147483647 a -2147483648 }
         *::before { content: counters(a, '.', upper-roman) counter(b, bogus) counter() counters(a) counter(a,; }
         *::after { counter-reset: a; content: counters(a, \"\\\")\") }</style>
         <div><div><p>x<p>y</div></div><ol><li><li><ol><li></ol></ol>",
        "<p style='width:1pt'><span style='padding:0 1e30pt;border:9pt solid red;border-radius:50%;margin:-1e9pt'>\
         <b style='padding:inherit;border:inherit'><i style='padding:7%'>x</i></b> y</span></p>",
        "<style>*::before, *::after { content: attr(title) '\\' counter(x) attr(; display: table; float: left }
         ::before::after, :not(::before) {} </style><p title=t>a<br>b</p><table><tr><td>c</td></tr></table>",
        scoped_vars.as_str(),
        fixed_everywhere.as_str(),
        floats.as_str(),
        "<div style='position: absolute; inset: -1e9pt 50% nan auto; width: -5%'>a</div>",
        grid,
        ancestors.as_str(),
        "<p style='font-size: 0'>x y z</p>",
        "<div style='width: 1pt'>abc def</div>",
        "<pre>\t\t\r\n\r\n</pre><br><br>",
    ] {
        render(src, &opts).unwrap();
    }
    let huge = "100000000000000000000000000000pt";
    let src = format!("<p style='margin-top: {huge}; font-size: {huge}; width: -{huge}'>x</p>");
    assert!(matches!(
        render(&src, &opts),
        Err(html_pdf::Error::TooManyPages)
    ));
}

#[test]
fn paginates() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let body = "<p>Строка текста</p>".repeat(200);
    let pdf = render(&body, &opts).unwrap();
    let pages = pdf.windows(12).filter(|w| w == b"/Type /Page ").count();
    assert!(pages > 3, "{pages}");
    let pdf = render(
        "<style>@page { size: A5 }</style>a<div style='break-before: page'>b</div>",
        &opts,
    )
    .unwrap();
    assert_eq!(pdf.windows(12).filter(|w| w == b"/Type /Page ").count(), 2);
}

/// 2x2 half-transparent red PNG.
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAEUlEQVR4nGP4z8DQAMIMMAYAOOgF/REzMMkAAAAASUVORK5CYII=";

#[test]
fn embeds_images() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let pdf = render(
        &format!("<p>x <img src='{PNG}' width=20> <img src='{PNG}'></p><img src=nope.png>"),
        &opts,
    )
    .unwrap();
    assert!(find(&pdf, b"/XObject << /Im0 "));
    assert!(!find(&pdf, b"/Im1"), "one image, drawn twice");
    // The image and its soft mask.
    assert_eq!(
        pdf.windows(16).filter(|w| w == b"/Subtype /Image ").count(),
        2
    );
    assert!(find(&pdf, b"/SMask"));
    let mut opts = opts;
    opts.resources = Some(Box::new(|src| (src == "logo.png").then(Vec::new)));
    render("<img src=logo.png>", &opts).unwrap();
}

#[test]
fn survives_hostile_tables() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let nested = format!(
        "{}x{}",
        "<table><tr><td>".repeat(200),
        "</td></tr></table>".repeat(200)
    );
    let rows = "<tr><td>a<td>b</tr>".repeat(5000);
    for src in [
        "<table><tr><td colspan=99999999 rowspan=99999999>x</table>".to_string(),
        "<table><tr><td colspan=1000>a<td>b</table>".to_string(),
        "<table></table><table><tr></tr></table><table><caption>c</caption></table>".to_string(),
        "<td>stray cell<tr>stray row".to_string(),
        nested,
        format!("<table><thead><tr><th>h</thead>{rows}</table>"),
    ] {
        render(&src, &opts).unwrap();
    }
}

#[test]
fn links_and_outline() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let src = r##"<h1>Отчёт</h1><p><a href="#end">to end</a> <a href=" https://example.com/я (1) ">ext</a>
        <a href="javascript:alert(1)">js</a> <a href="#missing">missing</a></p>
        <h2>Часть</h2><h3>Деталь</h3><h1 style="break-before: page" id="end">Конец</h1>"##;
    let pdf = render(src, &opts).unwrap();
    let text = String::from_utf8_lossy(&pdf);
    assert_eq!(text.matches("/Subtype /Link").count(), 2, "{text}");
    assert!(text.contains("/URI (https://example.com/%D1%8F%20\\(1\\))"));
    // "#end" goes to page 2, to the top of the h1 below its 0.67em margin.
    assert!(text.contains("/Dest [11 0 R /XYZ null 797.46 null]"));
    assert!(text.contains("/PageMode /UseOutlines"));
    assert!(text.contains("<< /Type /Outlines /Count 4"));
    // Отчёт holds Часть, which holds Деталь.
    assert!(text.contains("/Title <FEFF041E0442044704510442>") && text.contains("/Count 2"));
}

#[test]
fn no_outline_without_headings() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    let pdf = render("<p>x</p>", &opts).unwrap();
    assert!(!find(&pdf, b"/Outlines") && !find(&pdf, b"/Annots"));
}

#[test]
fn renders_templates() {
    let opts = Options::new(vec![Font::new(NOTO).unwrap()]);
    for (name, pages) in [("invoice", 1), ("report", 3)] {
        let path = format!(
            "{}/tests/fixtures/templates/{name}.html",
            env!("CARGO_MANIFEST_DIR")
        );
        let pdf = render(&std::fs::read_to_string(path).unwrap(), &opts).unwrap();
        let count = format!("/Count {pages} >>");
        assert!(
            find(&pdf, count.as_bytes()),
            "{name}: expected {pages} pages"
        );
    }
}

#[test]
fn unused_fonts_are_not_embedded() {
    let fonts = vec![Font::new(NOTO).unwrap(), Font::new(NOTO).unwrap()];
    let pdf = render("<p>x</p>", &Options::new(fonts)).unwrap();
    let text = String::from_utf8_lossy(&pdf);
    assert_eq!(text.matches("/Subtype /Type0").count(), 1);
    assert!(text.contains("/Font << /F0 ") && !text.contains("/F1 "));
}

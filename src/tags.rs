//! The logical structure of a tagged PDF, built from the DOM with the
//! standard structure types (ISO 32000-1 §14.8.4).

use std::collections::HashMap;

use crate::css::Display;
use crate::html::{Dom, Element, NodeData};
use crate::pdf::{Kid, StructElem};
use crate::style::Style;

/// Structure elements over the content drawn: `marks` names the DOM node
/// owning each MCID of each page, `links` the `<a>` of each link annotation.
pub fn structure(
    dom: &Dom,
    styles: &[Style],
    marks: &[&[usize]],
    links: &[Option<usize>],
) -> Vec<StructElem> {
    let mut owned: HashMap<usize, Vec<Kid>> = HashMap::new();
    for (p, page) in marks.iter().enumerate() {
        for (m, &node) in page.iter().enumerate() {
            owned.entry(node).or_default().push(Kid::Content(p, m));
        }
    }
    for (l, node) in links.iter().enumerate() {
        if let Some(n) = node {
            owned.entry(*n).or_default().push(Kid::Link(l));
        }
    }
    let mut b = Builder {
        dom,
        styles,
        owned,
        elems: Vec::new(),
    };
    let kids = b.node(crate::html::HTML);
    let root = match kids.as_slice() {
        [Kid::Elem(e)] if b.elems.get(*e).is_some_and(|e| e.kind == "Document") => *e,
        _ => b.push("Document", kids, None, None),
    };
    // Content of nodes the walk did not reach stays in the tree, under the root.
    let mut rest: Vec<Kid> = b.owned.drain().flat_map(|(_, k)| k).collect();
    rest.sort_by_key(|k| match *k {
        Kid::Content(p, m) => (0, p, m),
        Kid::Link(l) => (1, l, 0),
        Kid::Elem(e) => (2, e, 0),
    });
    if let Some(r) = b.elems.get_mut(root) {
        r.kids.extend(rest);
    }
    b.elems
}

struct Builder<'a> {
    dom: &'a Dom,
    styles: &'a [Style],
    owned: HashMap<usize, Vec<Kid>>,
    elems: Vec<StructElem>,
}

impl Builder<'_> {
    fn push(
        &mut self,
        kind: &'static str,
        kids: Vec<Kid>,
        alt: Option<String>,
        lang: Option<String>,
    ) -> usize {
        self.push_with(kind, kids, alt, lang, None)
    }

    fn push_with(
        &mut self,
        kind: &'static str,
        kids: Vec<Kid>,
        alt: Option<String>,
        lang: Option<String>,
        table: Option<String>,
    ) -> usize {
        let id = self.elems.len();
        for kid in &kids {
            if let Kid::Elem(c) = *kid
                && let Some(c) = self.elems.get_mut(c)
            {
                c.parent = Some(id);
            }
        }
        self.elems.push(StructElem {
            kind,
            parent: None,
            kids,
            alt,
            lang,
            table,
        });
        id
    }

    /// The structure kids that node `id` contributes to its parent.
    fn node(&mut self, id: usize) -> Vec<Kid> {
        let mut kids = self.owned.remove(&id).unwrap_or_default();
        let dom = self.dom;
        let Some(node) = dom.nodes.get(id) else {
            return kids;
        };
        let NodeData::Element(el) = &node.data else {
            return kids;
        };
        let Some(kind) = self.role(id, el) else {
            for &c in &node.children {
                kids.extend(self.node(c));
            }
            return kids;
        };
        if kind == "LI" {
            // The marker is the label, the rest the body.
            let mut body = Vec::new();
            for &c in &node.children {
                let k = self.node(c);
                if dom.element(c).is_some_and(|e| e.tag == "::marker") {
                    kids.extend(k);
                } else {
                    body.extend(k);
                }
            }
            let mut li = Vec::new();
            if !kids.is_empty() {
                li.push(Kid::Elem(self.push("Lbl", kids, None, None)));
            }
            if !body.is_empty() {
                li.push(Kid::Elem(self.push("LBody", body, None, None)));
            }
            kids = li;
        } else {
            // A link's annotation follows its text.
            let (annots, mut content): (Vec<Kid>, Vec<Kid>) =
                kids.into_iter().partition(|k| matches!(k, Kid::Link(_)));
            for &c in &node.children {
                content.extend(self.node(c));
            }
            content.extend(annots);
            kids = content;
        }
        if kids.is_empty() && kind != "Document" {
            return kids;
        }
        let alt = (kind == "Figure").then(|| alt_text(dom, id, el)).flatten();
        let lang = el
            .attr("lang")
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_owned);
        let table = matches!(kind, "TH" | "TD").then(|| self.cell(id, el, kind));
        vec![Kid::Elem(self.push_with(kind, kids, alt, lang, table))]
    }

    /// Spans of a table cell and, for a header, what it heads.
    fn cell(&self, id: usize, el: &Element, kind: &str) -> String {
        let mut a = String::new();
        let span = |name: &str| {
            el.attr(name)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|&n| n > 1)
        };
        if let Some(n) = span("rowspan") {
            a.push_str(&format!("/RowSpan {n} "));
        }
        if let Some(n) = span("colspan") {
            a.push_str(&format!("/ColSpan {n} "));
        }
        if kind == "TH" {
            let dom = self.dom;
            let row = dom.nodes.get(id).and_then(|n| n.parent);
            let group = row
                .and_then(|r| dom.nodes.get(r)?.parent)
                .and_then(|g| dom.element(g));
            // A header in the head or in a row of headers heads its column.
            let all_headers = row.and_then(|r| dom.nodes.get(r)).is_some_and(|r| {
                r.children
                    .iter()
                    .filter_map(|&c| dom.element(c))
                    .all(|e| e.tag == "th")
            });
            let scope = match el.attr("scope").map(str::to_ascii_lowercase).as_deref() {
                Some("col" | "colgroup") => "Column",
                Some("row" | "rowgroup") => "Row",
                _ if group.is_some_and(|g| g.tag == "thead") || all_headers => "Column",
                _ => "Row",
            };
            a.push_str(&format!("/Scope /{scope} "));
        }
        a.trim_end().to_owned()
    }

    /// The structure type of an element; `None` passes its content to the parent.
    fn role(&self, id: usize, el: &Element) -> Option<&'static str> {
        let style = self.styles.get(id);
        if style.is_some_and(|s| s.footnote) {
            return Some("Note");
        }
        let parent_tag = self
            .dom
            .nodes
            .get(id)
            .and_then(|n| n.parent)
            .and_then(|p| self.dom.element(p))
            .map(|e| e.tag.as_str());
        Some(match el.tag.as_str() {
            "html" => "Document",
            "body" => return None,
            "h1" => "H1",
            "h2" => "H2",
            "h3" => "H3",
            "h4" => "H4",
            "h5" => "H5",
            "h6" => "H6",
            "p" | "pre" => "P",
            "ul" | "ol" => "L",
            // A list item outside a list is not one in the structure.
            "li" if matches!(parent_tag, Some("ul" | "ol")) => "LI",
            "table" => "Table",
            "caption" | "figcaption" => "Caption",
            "thead" => "THead",
            "tbody" => "TBody",
            "tfoot" => "TFoot",
            "tr" => "TR",
            "th" => "TH",
            "td" => "TD",
            "img" | "svg" => "Figure",
            "a" if el.attr("href").is_some() => "Link",
            "blockquote" => "BlockQuote",
            "q" => "Quote",
            "code" | "kbd" | "samp" | "var" => "Code",
            "section" | "article" => "Sect",
            "ruby" => "Ruby",
            "rt" => "RT",
            tag if tag.starts_with("::") => return None,
            _ => match style.map(|s| s.display) {
                Some(Display::Inline | Display::InlineBlock) => "Span",
                _ => "Div",
            },
        })
    }
}

/// A figure's alternate description: `alt`, `aria-label`, or an SVG `<title>`.
fn alt_text(dom: &Dom, id: usize, el: &Element) -> Option<String> {
    if let Some(a) = el.attr("alt").or_else(|| el.attr("aria-label")) {
        return Some(a.to_owned());
    }
    let title = dom
        .nodes
        .get(id)?
        .children
        .iter()
        .find(|&&c| dom.element(c).is_some_and(|e| e.tag == "title"))?;
    let text: String = dom
        .nodes
        .get(*title)?
        .children
        .iter()
        .filter_map(|&c| match &dom.nodes.get(c)?.data {
            NodeData::Text(t) => Some(t.as_str()),
            _ => None,
        })
        .collect();
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tree as `Kind(kids)`: marked content shows its text or tag, links `@`.
    fn show(dom: &Dom, elems: &[StructElem], marks: &[usize], e: usize) -> String {
        let el = &elems[e];
        let kids: Vec<String> = el
            .kids
            .iter()
            .map(|k| match *k {
                Kid::Elem(c) => show(dom, elems, marks, c),
                Kid::Content(_, m) => match &dom.nodes[marks[m]].data {
                    NodeData::Text(t) => format!("'{t}'"),
                    _ => dom
                        .element(marks[m])
                        .map_or(String::new(), |e| e.tag.clone()),
                },
                Kid::Link(_) => "@".to_owned(),
            })
            .collect();
        let alt = el
            .alt
            .as_deref()
            .map(|a| format!("[{a}]"))
            .unwrap_or_default();
        format!("{}{alt}({})", el.kind, kids.join(" "))
    }

    #[test]
    fn structure_from_dom() {
        let mut dom = crate::html::parse(
            "<h1>T</h1><p>a <b>b</b> <a href=x>c</a></p><ul><li>i</li></ul><img alt=Pic><div></div>\
             <table><tr><th>h<th colspan=2>g</tr></table>",
        );
        let targets = crate::style::Targets::default();
        let mut styled = crate::style::cascade(&dom, &|_| None);
        crate::style::insert_pseudos(&mut dom, &mut styled, &targets);
        // Every text node and the image drawn once, in document order.
        let marks: Vec<usize> = (0..dom.nodes.len())
            .filter(|&n| {
                matches!(dom.nodes[n].data, NodeData::Text(_))
                    || dom.element(n).is_some_and(|e| e.tag == "img")
            })
            .collect();
        let link = (0..dom.nodes.len()).find(|&n| dom.element(n).is_some_and(|e| e.tag == "a"));
        let elems = structure(&dom, &styled.styles, &[&marks], &[link]);
        let root = elems.iter().position(|e| e.parent.is_none()).unwrap();
        assert_eq!(
            show(&dom, &elems, &marks, root),
            "Document(H1('T') P('a ' Span('b') ' ' Link('c' @)) L(LI(LBody('i'))) Figure[Pic](img) \
             Table(TBody(TR(TH('h') TH('g')))))"
        );
        let cells: Vec<_> = elems.iter().filter_map(|e| e.table.as_deref()).collect();
        assert_eq!(cells, ["/Scope /Column", "/ColSpan 2 /Scope /Column"]);
    }
}

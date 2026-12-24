//! SVG drawings to PDF form XObjects (SVG 1.1 shapes, paths, transforms
//! and painting; ISO 32000-1 §8.10).
//!
//! The drawing becomes a form in the unit square, so layout, pagination
//! and the writer handle it as an image.
//! ponytail: no text, no clip paths, masks, markers, patterns or `<use>`;
//! a gradient paints with its first stop's color; group opacity applies to
//! each shape apart; `<style>` rules are ignored, `style=""` attributes apply

use crate::css::{self, Color};
use crate::html::Dom;
use crate::image::Image;
use std::fmt::Write;

/// Shapes and path commands past these are dropped.
const MAX_SHAPES: usize = 20_000;
const MAX_COMMANDS: usize = 200_000;

/// Painting properties, inherited from group to shape.
#[derive(Clone)]
struct Paint {
    fill: Option<Color>,
    stroke: Option<Color>,
    stroke_width: f32,
    fill_opacity: f32,
    stroke_opacity: f32,
    opacity: f32,
    evenodd: bool,
    cap: u8,
    join: u8,
    dash: Option<Vec<f32>>,
    color: Color,
}

impl Default for Paint {
    fn default() -> Self {
        Paint {
            fill: Some(Color::BLACK),
            stroke: None,
            stroke_width: 1.0,
            fill_opacity: 1.0,
            stroke_opacity: 1.0,
            opacity: 1.0,
            evenodd: false,
            cap: 0,
            join: 0,
            dash: None,
            color: Color::BLACK,
        }
    }
}

type Matrix = [f32; 6];

fn multiply(a: Matrix, b: Matrix) -> Matrix {
    // `b` applied first, then `a`.
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

/// Numbers in an SVG attribute: `1.5.5`, `-1-2` and `1e-3` included.
fn numbers(s: &str) -> Vec<f32> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if !(c.is_ascii_digit() || c == b'.' || c == b'-' || c == b'+') {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        let mut dot = c == b'.';
        while let Some(&c) = b.get(i) {
            match c {
                b'0'..=b'9' => {}
                b'.' if !dot => dot = true,
                b'e' | b'E' => {
                    if matches!(b.get(i + 1), Some(b'-' | b'+')) {
                        i += 1;
                    }
                }
                _ => break,
            }
            i += 1;
        }
        if let Some(v) = s
            .get(start..i)
            .and_then(|t| t.parse::<f32>().ok())
            .filter(|v| v.is_finite())
        {
            out.push(v);
        }
    }
    out
}

/// `transform` attribute: a list of matrix, translate, scale, rotate, skewX, skewY.
fn transform(s: &str) -> Matrix {
    let mut m = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
    let mut rest = s;
    while let Some(open) = rest.find('(') {
        let name = rest[..open].trim_matches(|c: char| c.is_whitespace() || c == ',');
        let Some(close) = rest[open..].find(')').map(|c| c + open) else {
            break;
        };
        let a = numbers(&rest[open + 1..close]);
        let n = |i: usize, d: f32| a.get(i).copied().unwrap_or(d);
        let t = match name {
            "matrix" if a.len() >= 6 => [a[0], a[1], a[2], a[3], a[4], a[5]],
            "translate" => [1.0, 0.0, 0.0, 1.0, n(0, 0.0), n(1, 0.0)],
            "scale" => [n(0, 1.0), 0.0, 0.0, n(1, n(0, 1.0)), 0.0, 0.0],
            "rotate" => {
                let (s, c) = n(0, 0.0).to_radians().sin_cos();
                let (cx, cy) = (n(1, 0.0), n(2, 0.0));
                let r = [c, s, -s, c, 0.0, 0.0];
                multiply(
                    multiply([1.0, 0.0, 0.0, 1.0, cx, cy], r),
                    [1.0, 0.0, 0.0, 1.0, -cx, -cy],
                )
            }
            "skewX" | "skewx" => [1.0, 0.0, n(0, 0.0).to_radians().tan(), 1.0, 0.0, 0.0],
            "skewY" | "skewy" => [1.0, n(0, 0.0).to_radians().tan(), 0.0, 1.0, 0.0, 0.0],
            _ => [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        };
        m = multiply(m, t);
        rest = &rest[close + 1..];
    }
    if m.iter().all(|v| v.is_finite()) {
        m
    } else {
        [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
    }
}

fn num(v: f32) -> String {
    let v = if v.is_finite() { v } else { 0.0 };
    let s = format!("{v:.3}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.into() }
}

/// A path in PDF operators: `m`, `l`, `c`, `h`.
#[derive(Default)]
struct Path {
    ops: String,
    count: usize,
}

impl Path {
    fn op(&mut self, pts: &[(f32, f32)], op: &str) {
        for &(x, y) in pts {
            let _ = write!(self.ops, "{} {} ", num(x), num(y));
        }
        self.ops.push_str(op);
        self.ops.push('\n');
        self.count += 1;
    }
}

/// Appends the cubic Béziers of an SVG elliptical arc (SVG 1.1 §F.6.5).
fn arc(
    path: &mut Path,
    from: (f32, f32),
    radii: (f32, f32),
    angle: f32,
    large: bool,
    sweep: bool,
    to: (f32, f32),
) {
    let (mut rx, mut ry) = (radii.0.abs(), radii.1.abs());
    if rx == 0.0 || ry == 0.0 || from == to {
        path.op(&[to], "l");
        return;
    }
    let (s, c) = angle.to_radians().sin_cos();
    let (dx, dy) = ((from.0 - to.0) / 2.0, (from.1 - to.1) / 2.0);
    let (x1, y1) = (c * dx + s * dy, -s * dx + c * dy);
    let lambda = (x1 / rx).powi(2) + (y1 / ry).powi(2);
    if lambda > 1.0 {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let num_ = (rx * ry).powi(2) - (rx * y1).powi(2) - (ry * x1).powi(2);
    let den = (rx * y1).powi(2) + (ry * x1).powi(2);
    let mut k = (num_ / den).max(0.0).sqrt();
    if large == sweep {
        k = -k;
    }
    let (cx1, cy1) = (k * rx * y1 / ry, -k * ry * x1 / rx);
    let (cx, cy) = (
        c * cx1 - s * cy1 + (from.0 + to.0) / 2.0,
        s * cx1 + c * cy1 + (from.1 + to.1) / 2.0,
    );
    let angle_of = |ux: f32, uy: f32| uy.atan2(ux);
    let t1 = angle_of((x1 - cx1) / rx, (y1 - cy1) / ry);
    let mut dt = angle_of((-x1 - cx1) / rx, (-y1 - cy1) / ry) - t1;
    let tau = std::f32::consts::TAU;
    if sweep && dt < 0.0 {
        dt += tau;
    } else if !sweep && dt > 0.0 {
        dt -= tau;
    }
    let segments = (dt.abs() / (tau / 4.0)).ceil().clamp(1.0, 8.0) as usize;
    let step = dt / segments as f32;
    let kappa = 4.0 / 3.0 * (step / 4.0).tan();
    let point = |t: f32| {
        let (st, ct) = t.sin_cos();
        (
            cx + rx * ct * c - ry * st * s,
            cy + rx * ct * s + ry * st * c,
        )
    };
    let deriv = |t: f32| {
        let (st, ct) = t.sin_cos();
        (-rx * st * c - ry * ct * s, -rx * st * s + ry * ct * c)
    };
    let mut t = t1;
    for i in 0..segments {
        let t2 = t + step;
        let (p1, p2) = (point(t), if i + 1 == segments { to } else { point(t2) });
        let (d1, d2) = (deriv(t), deriv(t2));
        path.op(
            &[
                (p1.0 + kappa * d1.0, p1.1 + kappa * d1.1),
                (p2.0 - kappa * d2.0, p2.1 - kappa * d2.1),
                p2,
            ],
            "c",
        );
        t = t2;
    }
}

/// The `d` attribute of a `<path>`.
fn path_data(d: &str, limit: usize) -> Path {
    let mut path = Path::default();
    let (mut cur, mut start) = ((0.0f32, 0.0f32), (0.0f32, 0.0f32));
    // The last control point, for the smooth commands S and T.
    let mut last_cubic: Option<(f32, f32)> = None;
    let mut last_quad: Option<(f32, f32)> = None;
    let bytes = d.as_bytes();
    let mut i = 0;
    while i < bytes.len() && path.count < limit {
        let cmd = bytes[i];
        if !cmd.is_ascii_alphabetic() {
            i += 1;
            continue;
        }
        let end = (i + 1..bytes.len())
            .find(|&j| bytes[j].is_ascii_alphabetic() && !matches!(bytes[j], b'e' | b'E'))
            .unwrap_or(bytes.len());
        let args = numbers(d.get(i + 1..end).unwrap_or_default());
        i = end;
        let rel = cmd.is_ascii_lowercase();
        let at = |p: (f32, f32), cur: (f32, f32)| if rel { (p.0 + cur.0, p.1 + cur.1) } else { p };
        let arity = match cmd.to_ascii_uppercase() {
            b'M' | b'L' | b'T' => 2,
            b'H' | b'V' => 1,
            b'C' => 6,
            b'S' | b'Q' => 4,
            b'A' => 7,
            b'Z' => 0,
            _ => continue,
        };
        if arity == 0 {
            path.op(&[], "h");
            cur = start;
            last_cubic = None;
            last_quad = None;
            continue;
        }
        for (n, a) in args.chunks_exact(arity).enumerate() {
            if path.count >= limit {
                break;
            }
            let (mut cubic, mut quad) = (None, None);
            match cmd.to_ascii_uppercase() {
                // Pairs after the first moveto are linetos.
                b'M' => {
                    cur = at((a[0], a[1]), cur);
                    if n == 0 {
                        start = cur;
                        path.op(&[cur], "m");
                    } else {
                        path.op(&[cur], "l");
                    }
                }
                b'L' => {
                    cur = at((a[0], a[1]), cur);
                    path.op(&[cur], "l");
                }
                b'H' => {
                    cur.0 = if rel { cur.0 + a[0] } else { a[0] };
                    path.op(&[cur], "l");
                }
                b'V' => {
                    cur.1 = if rel { cur.1 + a[0] } else { a[0] };
                    path.op(&[cur], "l");
                }
                b'C' | b'S' => {
                    let (c1, c2, p) = if cmd.eq_ignore_ascii_case(&b'C') {
                        (
                            at((a[0], a[1]), cur),
                            at((a[2], a[3]), cur),
                            at((a[4], a[5]), cur),
                        )
                    } else {
                        let c1 = last_cubic.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1));
                        (c1, at((a[0], a[1]), cur), at((a[2], a[3]), cur))
                    };
                    path.op(&[c1, c2, p], "c");
                    cubic = Some(c2);
                    cur = p;
                }
                b'Q' | b'T' => {
                    let (q, p) = if cmd.eq_ignore_ascii_case(&b'Q') {
                        (at((a[0], a[1]), cur), at((a[2], a[3]), cur))
                    } else {
                        let q = last_quad.map_or(cur, |c| (2.0 * cur.0 - c.0, 2.0 * cur.1 - c.1));
                        (q, at((a[0], a[1]), cur))
                    };
                    // A quadratic as a cubic: controls two thirds toward q.
                    let c1 = (
                        cur.0 + 2.0 / 3.0 * (q.0 - cur.0),
                        cur.1 + 2.0 / 3.0 * (q.1 - cur.1),
                    );
                    let c2 = (p.0 + 2.0 / 3.0 * (q.0 - p.0), p.1 + 2.0 / 3.0 * (q.1 - p.1));
                    path.op(&[c1, c2, p], "c");
                    quad = Some(q);
                    cur = p;
                }
                b'A' => {
                    let p = at((a[5], a[6]), cur);
                    arc(
                        &mut path,
                        cur,
                        (a[0], a[1]),
                        a[2],
                        a[3] != 0.0,
                        a[4] != 0.0,
                        p,
                    );
                    cur = p;
                }
                _ => {}
            }
            last_cubic = cubic;
            last_quad = quad;
        }
    }
    path
}

/// An ellipse at `(cx, cy)` as four Béziers.
fn ellipse(path: &mut Path, cx: f32, cy: f32, rx: f32, ry: f32) {
    const K: f32 = 0.552_284_8;
    let (kx, ky) = (rx * K, ry * K);
    path.op(&[(cx + rx, cy)], "m");
    path.op(
        &[(cx + rx, cy + ky), (cx + kx, cy + ry), (cx, cy + ry)],
        "c",
    );
    path.op(
        &[(cx - kx, cy + ry), (cx - rx, cy + ky), (cx - rx, cy)],
        "c",
    );
    path.op(
        &[(cx - rx, cy - ky), (cx - kx, cy - ry), (cx, cy - ry)],
        "c",
    );
    path.op(
        &[(cx + kx, cy - ry), (cx + rx, cy - ky), (cx + rx, cy)],
        "c",
    );
    path.op(&[], "h");
}

/// Length in user units: numbers, px, pt, and percentages of `of`.
fn length(v: &str, of: f32) -> Option<f32> {
    let v = v.trim();
    let (n, scale) = if let Some(p) = v.strip_suffix('%') {
        (p, of / 100.0)
    } else if let Some(p) = v.strip_suffix("pt") {
        (p, 4.0 / 3.0)
    } else if let Some(p) = v.strip_suffix("mm") {
        (p, 96.0 / 25.4)
    } else if let Some(p) = v.strip_suffix("cm") {
        (p, 96.0 / 2.54)
    } else if let Some(p) = v.strip_suffix("in") {
        (p, 96.0)
    } else {
        (v.strip_suffix("px").unwrap_or(v), 1.0)
    };
    n.trim()
        .parse::<f32>()
        .ok()
        .map(|n| n * scale)
        .filter(|n| n.is_finite())
}

struct Builder<'a> {
    dom: &'a Dom,
    out: String,
    /// Fill and stroke alpha pairs, by ExtGState index.
    states: Vec<(u8, u8)>,
    shapes: usize,
    commands: usize,
}

impl Builder<'_> {
    /// `name`'s value on element `id`: its `style` declaration, else its attribute.
    fn prop(&self, id: usize, name: &str) -> Option<String> {
        let el = self.dom.element(id)?;
        if let Some(style) = el.attr("style") {
            for decl in style.split(';') {
                if let Some((n, v)) = decl.split_once(':')
                    && n.trim().eq_ignore_ascii_case(name)
                {
                    return Some(v.trim().to_owned());
                }
            }
        }
        el.attr(name).map(|v| v.trim().to_owned())
    }

    /// A paint value: none, a color, currentColor, or a gradient reference.
    fn paint(&self, v: &str, current: Color) -> Option<Option<Color>> {
        let v = v.trim();
        match v.to_ascii_lowercase().as_str() {
            "none" | "transparent" => return Some(None),
            "currentcolor" => return Some(Some(current)),
            _ => {}
        }
        if let Some(id) = v.strip_prefix("url(").and_then(|r| r.split(')').next()) {
            let id = id.trim().trim_matches(['"', '\'']).trim_start_matches('#');
            return Some(self.gradient_color(id));
        }
        css::color(v).map(Some)
    }

    /// The first stop color of gradient `#id`.
    fn gradient_color(&self, id: &str) -> Option<Color> {
        let grad = (0..self.dom.nodes.len()).find(|&n| {
            self.dom
                .element(n)
                .is_some_and(|e| e.attr("id") == Some(id) && e.tag.ends_with("gradient"))
        })?;
        let stop = self
            .dom
            .nodes
            .get(grad)?
            .children
            .iter()
            .copied()
            .find(|&c| self.dom.element(c).is_some_and(|e| e.tag == "stop"))?;
        let color = self
            .prop(stop, "stop-color")
            .and_then(|c| css::color(&c))
            .unwrap_or(Color::BLACK);
        let opacity = self
            .prop(stop, "stop-opacity")
            .and_then(|o| o.parse::<f32>().ok())
            .unwrap_or(1.0);
        Some(Color {
            a: (f32::from(color.a) * opacity.clamp(0.0, 1.0)).round() as u8,
            ..color
        })
    }

    fn styled(&self, id: usize, parent: &Paint) -> Paint {
        let mut p = parent.clone();
        let float = |v: Option<String>| {
            v.and_then(|v| v.trim_end_matches("px").trim().parse::<f32>().ok())
                .filter(|v| v.is_finite())
        };
        if let Some(c) = self.prop(id, "color").and_then(|c| css::color(&c)) {
            p.color = c;
        }
        if let Some(f) = self.prop(id, "fill").and_then(|v| self.paint(&v, p.color)) {
            p.fill = f;
        }
        if let Some(s) = self
            .prop(id, "stroke")
            .and_then(|v| self.paint(&v, p.color))
        {
            p.stroke = s;
        }
        if let Some(w) = float(self.prop(id, "stroke-width")) {
            p.stroke_width = w.max(0.0);
        }
        if let Some(o) = float(self.prop(id, "fill-opacity")) {
            p.fill_opacity = o.clamp(0.0, 1.0);
        }
        if let Some(o) = float(self.prop(id, "stroke-opacity")) {
            p.stroke_opacity = o.clamp(0.0, 1.0);
        }
        // Opacity is not inherited but multiplies down the tree.
        p.opacity =
            parent.opacity * float(self.prop(id, "opacity")).map_or(1.0, |o| o.clamp(0.0, 1.0));
        if let Some(r) = self.prop(id, "fill-rule") {
            p.evenodd = r == "evenodd";
        }
        if let Some(c) = self.prop(id, "stroke-linecap") {
            p.cap = match c.as_str() {
                "round" => 1,
                "square" => 2,
                _ => 0,
            };
        }
        if let Some(j) = self.prop(id, "stroke-linejoin") {
            p.join = match j.as_str() {
                "round" => 1,
                "bevel" => 2,
                _ => 0,
            };
        }
        if let Some(d) = self.prop(id, "stroke-dasharray") {
            let n: Vec<f32> = numbers(&d)
                .into_iter()
                .filter(|v| *v >= 0.0)
                .take(32)
                .collect();
            p.dash = (n.iter().sum::<f32>() > 0.0).then_some(n);
        }
        p
    }

    fn shape(&mut self, id: usize, tag: &str, paint: &Paint, m: Matrix) {
        let attr = |n: &str| {
            self.dom
                .element(id)
                .and_then(|e| e.attr(n))
                .and_then(|v| length(v, 0.0))
        };
        let get = |n: &str| attr(n).unwrap_or(0.0);
        let mut path = Path::default();
        match tag {
            "rect" => {
                let (x, y, w, h) = (get("x"), get("y"), get("width"), get("height"));
                if w <= 0.0 || h <= 0.0 {
                    return;
                }
                let (rx, ry) = match (attr("rx"), attr("ry")) {
                    (Some(rx), None) => (rx, rx),
                    (None, Some(ry)) => (ry, ry),
                    (Some(rx), Some(ry)) => (rx, ry),
                    (None, None) => (0.0, 0.0),
                };
                let (rx, ry) = (rx.clamp(0.0, w / 2.0), ry.clamp(0.0, h / 2.0));
                if rx > 0.0 && ry > 0.0 {
                    const K: f32 = 0.552_284_8;
                    let (kx, ky) = (rx * K, ry * K);
                    path.op(&[(x + rx, y)], "m");
                    path.op(&[(x + w - rx, y)], "l");
                    path.op(
                        &[(x + w - rx + kx, y), (x + w, y + ry - ky), (x + w, y + ry)],
                        "c",
                    );
                    path.op(&[(x + w, y + h - ry)], "l");
                    path.op(
                        &[
                            (x + w, y + h - ry + ky),
                            (x + w - rx + kx, y + h),
                            (x + w - rx, y + h),
                        ],
                        "c",
                    );
                    path.op(&[(x + rx, y + h)], "l");
                    path.op(
                        &[(x + rx - kx, y + h), (x, y + h - ry + ky), (x, y + h - ry)],
                        "c",
                    );
                    path.op(&[(x, y + ry)], "l");
                    path.op(&[(x, y + ry - ky), (x + rx - kx, y), (x + rx, y)], "c");
                    path.op(&[], "h");
                } else {
                    path.op(&[(x, y)], "m");
                    path.op(&[(x + w, y)], "l");
                    path.op(&[(x + w, y + h)], "l");
                    path.op(&[(x, y + h)], "l");
                    path.op(&[], "h");
                }
            }
            "circle" => {
                let r = get("r");
                if r <= 0.0 {
                    return;
                }
                ellipse(&mut path, get("cx"), get("cy"), r, r);
            }
            "ellipse" => {
                let (rx, ry) = (get("rx"), get("ry"));
                if rx <= 0.0 || ry <= 0.0 {
                    return;
                }
                ellipse(&mut path, get("cx"), get("cy"), rx, ry);
            }
            "line" => {
                path.op(&[(get("x1"), get("y1"))], "m");
                path.op(&[(get("x2"), get("y2"))], "l");
            }
            "polyline" | "polygon" => {
                let pts = self
                    .dom
                    .element(id)
                    .and_then(|e| e.attr("points"))
                    .map(numbers)
                    .unwrap_or_default();
                for (n, [x, y]) in pts.as_chunks::<2>().0.iter().enumerate().take(MAX_COMMANDS) {
                    path.op(&[(*x, *y)], if n == 0 { "m" } else { "l" });
                }
                if tag == "polygon" {
                    path.op(&[], "h");
                }
            }
            "path" => {
                let d = self
                    .dom
                    .element(id)
                    .and_then(|e| e.attr("d"))
                    .unwrap_or_default();
                path = path_data(d, MAX_COMMANDS.saturating_sub(self.commands));
            }
            _ => return,
        }
        if path.count == 0 {
            return;
        }
        self.commands += path.count;
        let fill = paint.fill.filter(|c| c.a > 0 && tag != "line");
        let stroke = paint.stroke.filter(|c| c.a > 0 && paint.stroke_width > 0.0);
        if fill.is_none() && stroke.is_none() {
            return;
        }
        let alpha = |c: Option<Color>, o: f32| {
            c.map_or(255, |c| {
                (f32::from(c.a) * o * paint.opacity)
                    .round()
                    .clamp(0.0, 255.0) as u8
            })
        };
        let (fa, sa) = (
            alpha(fill, paint.fill_opacity),
            alpha(stroke, paint.stroke_opacity),
        );
        let out = &mut self.out;
        out.push_str("q\n");
        if (fa, sa) != (255, 255) {
            let k = match self.states.iter().position(|&s| s == (fa, sa)) {
                Some(k) => k,
                None => {
                    self.states.push((fa, sa));
                    self.states.len() - 1
                }
            };
            let _ = writeln!(out, "/G{k} gs");
        }
        let _ = writeln!(out, "{} cm", m.map(num).join(" "));
        let rgb = |c: Color| {
            format!(
                "{} {} {}",
                num(f32::from(c.r) / 255.0),
                num(f32::from(c.g) / 255.0),
                num(f32::from(c.b) / 255.0)
            )
        };
        if let Some(c) = fill {
            let _ = writeln!(out, "{} rg", rgb(c));
        }
        if let Some(c) = stroke {
            let _ = writeln!(
                out,
                "{} RG {} w {} J {} j",
                rgb(c),
                num(paint.stroke_width),
                paint.cap,
                paint.join
            );
            if let Some(d) = &paint.dash {
                let _ = writeln!(
                    out,
                    "[{}] 0 d",
                    d.iter().map(|v| num(*v)).collect::<Vec<_>>().join(" ")
                );
            }
        }
        out.push_str(&path.ops);
        let star = if paint.evenodd { "*" } else { "" };
        out.push_str(match (fill.is_some(), stroke.is_some()) {
            (true, true) => {
                if star.is_empty() {
                    "B"
                } else {
                    "B*"
                }
            }
            (true, false) => {
                if star.is_empty() {
                    "f"
                } else {
                    "f*"
                }
            }
            _ => "S",
        });
        out.push_str("\nQ\n");
    }

    /// Draws `id` and what it holds, depth-first, with inherited paint.
    fn walk(&mut self, root: usize, paint: Paint, m: Matrix) {
        let mut stack = vec![(root, paint, m)];
        while let Some((id, paint, m)) = stack.pop() {
            if self.shapes >= MAX_SHAPES || self.commands >= MAX_COMMANDS {
                return;
            }
            let Some(el) = self.dom.element(id) else {
                continue;
            };
            let tag = el.tag.as_str();
            if matches!(
                tag,
                "defs"
                    | "symbol"
                    | "clippath"
                    | "mask"
                    | "marker"
                    | "pattern"
                    | "style"
                    | "title"
                    | "desc"
                    | "metadata"
                    | "text"
                    | "lineargradient"
                    | "radialgradient"
            ) || self.prop(id, "display").as_deref() == Some("none")
                || self.prop(id, "visibility").as_deref() == Some("hidden")
            {
                continue;
            }
            let paint = self.styled(id, &paint);
            let m = match (id == root, el.attr("transform")) {
                (false, Some(t)) => multiply(m, transform(t)),
                _ => m,
            };
            if matches!(tag, "svg" | "g" | "a" | "switch") {
                if let Some(node) = self.dom.nodes.get(id) {
                    for &c in node.children.iter().rev() {
                        stack.push((c, paint.clone(), m));
                    }
                }
            } else {
                self.shapes += 1;
                self.shape(id, tag, &paint, m);
            }
        }
    }
}

/// Draws `<svg>` element `root` of `dom` as a form XObject whose size in
/// pixels is the drawing's.
pub fn image(dom: &Dom, root: usize) -> Option<Image> {
    let el = dom.element(root)?;
    let view = el
        .attr("viewbox")
        .map(numbers)
        .filter(|v| v.len() == 4 && v[2] > 0.0 && v[3] > 0.0);
    // Without width and height, the viewBox gives the size, else 300 by 150.
    let ratio = view.as_ref().map_or(0.5, |v| v[3] / v[2]);
    // ponytail: percentages on the root are taken as unset, not of the container
    let size = |n: &str| {
        el.attr(n)
            .filter(|v| !v.trim().ends_with('%'))
            .and_then(|v| length(v, 0.0))
    };
    let (w, h) = (size("width"), size("height"));
    // A zero or negative size draws nothing (SVG 1.1 §7.7).
    if w.is_some_and(|w| w <= 0.0) || h.is_some_and(|h| h <= 0.0) {
        return None;
    }
    let (w, h) = match (w, h, &view) {
        (Some(w), Some(h), _) => (w, h),
        (Some(w), None, _) => (w, w * ratio),
        (None, Some(h), _) => (h / ratio, h),
        (None, None, Some(v)) => (v[2], v[3]),
        (None, None, None) => (300.0, 150.0),
    };
    if !(w.is_finite() && h.is_finite() && w >= 0.5 && h >= 0.5) {
        return None;
    }
    // Viewport to the unit square, y up; then the viewBox into the viewport.
    let mut m: Matrix = [1.0 / w, 0.0, 0.0, -1.0 / h, 0.0, 1.0];
    if let Some(v) = &view {
        let (sx, sy) = (w / v[2], h / v[3]);
        let aspect = el.attr("preserveaspectratio").unwrap_or("xMidYMid meet");
        let vb = if aspect.trim() == "none" {
            [sx, 0.0, 0.0, sy, -v[0] * sx, -v[1] * sy]
        } else {
            let s = if aspect.contains("slice") {
                sx.max(sy)
            } else {
                sx.min(sy)
            };
            let align = |a: &str, room: f32| {
                if aspect.contains(&format!("{a}Min")) {
                    0.0
                } else if aspect.contains(&format!("{a}Max")) {
                    room
                } else {
                    room / 2.0
                }
            };
            let (tx, ty) = (align("x", w - v[2] * s), align("Y", h - v[3] * s));
            [s, 0.0, 0.0, s, tx - v[0] * s, ty - v[1] * s]
        };
        m = multiply(m, vb);
    }
    let mut b = Builder {
        dom,
        out: "0 0 1 1 re W n\n".to_owned(),
        states: Vec::new(),
        shapes: 0,
        commands: 0,
    };
    b.walk(root, Paint::default(), m);
    let states: String = b
        .states
        .iter()
        .enumerate()
        .map(|(k, (f, s))| {
            format!(
                "/G{k} << /ca {} /CA {} >> ",
                num(f32::from(*f) / 255.0),
                num(f32::from(*s) / 255.0)
            )
        })
        .collect();
    Some(Image {
        width: w.round().max(1.0) as u32,
        height: h.round().max(1.0) as u32,
        dict: format!(
            "/BBox [0 0 1 1] /Resources << /ExtGState << {states}>> >> /Filter /FlateDecode"
        ),
        data: miniz_oxide::deflate::compress_to_vec_zlib(b.out.as_bytes(), 6),
        smask: None,
        form: true,
    })
}

/// An SVG file: its first `<svg>` element.
pub fn from_bytes(bytes: &[u8]) -> Option<Image> {
    let text = std::str::from_utf8(bytes).ok()?;
    let dom = crate::html::parse(text);
    let root = (0..dom.nodes.len()).find(|&n| dom.element(n).is_some_and(|e| e.tag == "svg"))?;
    image(&dom, root)
}

/// Whether `bytes` look like an SVG file.
pub fn sniff(bytes: &[u8]) -> bool {
    let head = bytes.get(..bytes.len().min(1024)).unwrap_or_default();
    let head = String::from_utf8_lossy(head).to_ascii_lowercase();
    head.contains("<svg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_lists() {
        assert_eq!(numbers("1.5.5-2e1,3"), [1.5, 0.5, -20.0, 3.0]);
        assert_eq!(numbers("M10-20"), [10.0, -20.0]);
        assert!(numbers("1e40 nan").is_empty());
    }

    #[test]
    fn transforms() {
        assert_eq!(
            transform("translate(10 20) scale(2)"),
            [2.0, 0.0, 0.0, 2.0, 10.0, 20.0]
        );
        let r = transform("rotate(90 10 0)");
        // (0, 0) turns about (10, 0) to (10, -10).
        let p = (r[4], r[5]);
        assert!(
            (p.0 - 10.0).abs() < 1e-4 && (p.1 + 10.0).abs() < 1e-4,
            "{r:?}"
        );
        assert_eq!(
            transform("bogus(1) matrix(1 2 3)"),
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
        );
    }

    #[test]
    fn paths() {
        let p = path_data("M0 0 h10 v10 H0 z m5 5 l1 1 2 2", 100);
        assert_eq!(
            p.ops,
            "0 0 m\n10 0 l\n10 10 l\n0 10 l\nh\n5 5 m\n6 6 l\n8 8 l\n"
        );
        // A quadratic becomes a cubic with controls two thirds along.
        let q = path_data("M0 0 Q30 30 60 0", 100);
        assert_eq!(q.ops, "0 0 m\n20 20 40 20 60 0 c\n");
        // A half circle arc ends where it should, in two quarter curves.
        let a = path_data("M0 0 A10 10 0 0 1 20 0", 100);
        assert_eq!(a.count, 3);
        assert!(a.ops.ends_with("20 0 c\n"), "{}", a.ops);
        // Command limits hold.
        assert_eq!(path_data(&"L1 1 ".repeat(1000), 10).count, 10);
    }

    #[test]
    fn drawings() {
        let dom = crate::html::parse(
            "<svg viewBox='0 0 20 10' width=40><rect width=20 height=10 fill=red opacity='.5'/>\
             <g fill=none stroke=blue><circle r=3 cx=5 cy='5'/></g><text>no</text></svg>",
        );
        let root = (0..dom.nodes.len())
            .find(|&n| dom.element(n).is_some_and(|e| e.tag == "svg"))
            .unwrap();
        let img = image(&dom, root).unwrap();
        assert!(img.form && (img.width, img.height) == (40, 20));
        assert!(
            img.dict.contains("/G0 << /ca 0.502 /CA 1 >>"),
            "{}",
            img.dict
        );
        let content = miniz_oxide::inflate::decompress_to_vec_zlib(&img.data).unwrap();
        let content = String::from_utf8(content).unwrap();
        assert!(
            content.contains("1 0 0 rg") && content.contains("\nf\n"),
            "{content}"
        );
        assert!(
            content.contains("0 0 1 RG 1 w") && content.contains("\nS\n"),
            "{content}"
        );
        // Files are sniffed and parsed too.
        assert!(sniff(b"<?xml version='1.0'?><svg/>") && !sniff(b"\x89PNG"));
        assert!(from_bytes(b"<svg width='10' height='10'><path d='M0 0L5 5'/></svg>").is_some());
        assert!(from_bytes(b"<svg width=0 height=0></svg>").is_none());
        let wide = from_bytes(b"<svg width='100%' viewBox='0 0 8 4'></svg>").unwrap();
        assert_eq!((wide.width, wide.height), (8, 4));
    }
}

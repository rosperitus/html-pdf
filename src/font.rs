use std::cell::Cell;

use ttf_parser::gpos::{PairAdjustment, PositioningSubtable};
use ttf_parser::{Face, GlyphId, Permissions, Tag, name_id};

use crate::error::{Error, Result};

/// A TrueType font borrowed from caller-owned bytes.
#[derive(Clone)]
pub struct Font<'a> {
    pub(crate) data: &'a [u8],
    pub(crate) face: Face<'a>,
    /// Lowercase family name, matched against CSS `font-family`.
    pub(crate) family: String,
    pub(crate) weight: u16,
    pub(crate) italic: bool,
    /// Every glyph has the same advance.
    pub(crate) monospace: bool,
    /// Glyphs for U+0000..U+07FF (Latin, Greek, Cyrillic): a cmap lookup
    /// scans subtables and dominated layout time.
    low: Vec<u16>,
    /// Pair adjustments of the GPOS `kern` feature, in lookup order.
    kern: Vec<PairAdjustment<'a>>,
}

const LOW: u32 = 0x800;

impl<'a> Font<'a> {
    /// Parses the first face in `data`. Only TrueType (`glyf`) outlines are accepted.
    pub fn new(data: &'a [u8]) -> Result<Self> {
        let face = Face::parse(data, 0).map_err(|e| Error::Font(e.to_string()))?;
        if face.tables().glyf.is_none() {
            // ponytail: CFF outlines need FontFile3 + CIDFontType0, add when someone passes an .otf
            return Err(Error::Font("only TrueType outlines are supported".into()));
        }
        if face.permissions() == Some(Permissions::Restricted) {
            return Err(Error::Font("font license forbids embedding".into()));
        }
        let family = [name_id::TYPOGRAPHIC_FAMILY, name_id::FAMILY]
            .iter()
            .find_map(|&id| {
                face.names()
                    .into_iter()
                    .filter(|n| n.name_id == id)
                    .find_map(|n| n.to_string())
            })
            .unwrap_or_default()
            .to_lowercase();
        let weight = face.weight().to_number();
        let italic = face.is_italic() || face.is_oblique();
        let low = (0..LOW)
            .map(|c| {
                char::from_u32(c)
                    .and_then(|c| face.glyph_index(c))
                    .map_or(0, |g| g.0)
            })
            .collect();
        let kern = kern_subtables(&face);
        // Many monospace fonts leave post.isFixedPitch unset; equal
        // advances of 'i' and 'M' give them away.
        let advance = |c: char| {
            let g = face.glyph_index(c)?;
            face.glyph_hor_advance(g)
        };
        let monospace = face.is_monospaced()
            || matches!((advance('i'), advance('M')), (Some(a), Some(b)) if a == b && a > 0);
        Ok(Font {
            data,
            face,
            family,
            weight,
            italic,
            monospace,
            low,
            kern,
        })
    }

    /// Width of `text` in points at `size`, kerning included.
    pub(crate) fn measure(&self, text: &str, size: f32) -> f32 {
        self.measure_by(text, size, |a, ga, b, gb| self.pair_kern(a, ga, b, gb))
    }

    /// [`measure`](Self::measure) with kerning from `kern`, which may cache
    /// [`pair_kern`](Self::pair_kern).
    pub(crate) fn measure_by(
        &self,
        text: &str,
        size: f32,
        mut kern: impl FnMut(char, u16, char, u16) -> f32,
    ) -> f32 {
        let mut total = 0.0;
        let mut prev: Option<(char, u16)> = None;
        for c in text.chars() {
            // A soft hyphen shows only where a line breaks; layout adds that hyphen.
            if c == crate::hyphen::SHY {
                continue;
            }
            let g = self.glyph(c);
            if let Some((pc, pg)) = prev {
                total += kern(pc, pg, c, g);
            }
            total += self.advance(g);
            prev = Some((c, g));
        }
        total * size / 1000.0
    }

    /// Kerning between two characters and their glyphs, in 1/1000 em.
    /// Spaces never kern, so a run measures the same as its words and
    /// spaces measured apart.
    pub(crate) fn pair_kern(&self, a: char, ga: u16, b: char, gb: u16) -> f32 {
        if a == ' ' || b == ' ' {
            return 0.0;
        }
        let (left, right) = (GlyphId(ga), GlyphId(gb));
        for sub in &self.kern {
            let pair = match sub {
                PairAdjustment::Format1 { coverage, sets } => coverage
                    .get(left)
                    .and_then(|i| sets.get(i))
                    .and_then(|set| set.get(right)),
                PairAdjustment::Format2 {
                    coverage,
                    classes,
                    matrix,
                } if coverage.contains(left) => {
                    matrix.get((classes.0.get(left), classes.1.get(right)))
                }
                PairAdjustment::Format2 { .. } => None,
            };
            if let Some((first, _)) = pair {
                return self.scale(first.x_advance.into());
            }
        }
        if self.kern.is_empty()
            && let Some(kern) = self.face.tables().kern
        {
            return kern
                .subtables
                .into_iter()
                .filter(|t| t.horizontal && !t.has_cross_stream && !t.variable)
                .find_map(|t| t.glyphs_kerning(left, right))
                .map_or(0.0, |v| self.scale(v.into()));
        }
        0.0
    }

    /// Ascent, descent (positive, below the baseline) and line gap in 1/1000 em.
    pub(crate) fn vmetrics(&self) -> (f32, f32, f32) {
        let f = &self.face;
        (
            self.scale(f.ascender().into()),
            -self.scale(f.descender().into()),
            self.scale(f.line_gap().into()),
        )
    }

    /// Underline offset below the baseline and thickness, in 1/1000 em.
    pub(crate) fn underline(&self) -> (f32, f32) {
        self.face.underline_metrics().map_or((100.0, 50.0), |m| {
            (
                -self.scale(m.position.into()),
                self.scale(m.thickness.into()),
            )
        })
    }

    /// Strikeout offset above the baseline and thickness, in 1/1000 em.
    pub(crate) fn strikeout(&self) -> (f32, f32) {
        self.face.strikeout_metrics().map_or((300.0, 50.0), |m| {
            (
                self.scale(m.position.into()),
                self.scale(m.thickness.into()),
            )
        })
    }

    /// Glyph for `c`, or `.notdef` (0) when the font has none.
    pub(crate) fn glyph(&self, c: char) -> u16 {
        match self.low.get(c as usize) {
            Some(&g) => g,
            None => self.face.glyph_index(c).map_or(0, |g| g.0),
        }
    }

    /// Advance width in 1/1000 em, the unit PDF font metrics use.
    pub(crate) fn advance(&self, gid: u16) -> f32 {
        let adv = self.face.glyph_hor_advance(GlyphId(gid)).unwrap_or(0);
        self.scale(adv.into())
    }

    /// Converts font units to 1/1000 em.
    pub(crate) fn scale(&self, v: f32) -> f32 {
        v * 1000.0 / f32::from(self.face.units_per_em())
    }

    /// PostScript name reduced to characters allowed in a PDF name.
    pub(crate) fn postscript_name(&self) -> Option<String> {
        let name = self
            .face
            .names()
            .into_iter()
            .filter(|n| n.name_id == name_id::POST_SCRIPT_NAME)
            .find_map(|n| n.to_string())?;
        let name: String = name
            .chars()
            .filter(|c| c.is_ascii_graphic() && !"()<>[]{}/%#".contains(*c))
            .collect();
        (!name.is_empty()).then_some(name)
    }
}

/// Kerning of recent glyph pairs: GPOS lookups are slow and text repeats
/// the same pairs. Direct-mapped, so a colliding pair just replaces the old
/// one.
pub(crate) struct KernCache {
    /// Key plus one (0 is empty), and the kerning in 1/1000 em.
    slots: Vec<Cell<(u64, f32)>>,
}

const KERN_SLOTS: u32 = 13;

impl KernCache {
    pub(crate) fn new() -> Self {
        KernCache {
            slots: vec![Cell::new((0, 0.0)); 1 << KERN_SLOTS],
        }
    }

    /// Kerning of glyphs `ga`, `gb` in font number `font`, from the cache or `compute`.
    pub(crate) fn get(&self, font: usize, ga: u16, gb: u16, compute: impl FnOnce() -> f32) -> f32 {
        let key = ((font as u64) << 32 | u64::from(ga) << 16 | u64::from(gb)).wrapping_add(1);
        let index = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - KERN_SLOTS)) as usize;
        let Some(slot) = self.slots.get(index) else {
            return compute();
        };
        let (k, v) = slot.get();
        if k == key {
            return v;
        }
        let v = compute();
        slot.set((key, v));
        v
    }
}

/// Pair adjustment subtables of every GPOS `kern` feature, whatever the
/// script, in lookup order.
// ponytail: lookup flags (skipping marks) are ignored; pairs around combining marks may kern wrongly
fn kern_subtables<'a>(face: &Face<'a>) -> Vec<PairAdjustment<'a>> {
    let Some(gpos) = face.tables().gpos else {
        return Vec::new();
    };
    let mut lookups: Vec<u16> = gpos
        .features
        .into_iter()
        .filter(|f| f.tag == Tag::from_bytes(b"kern"))
        .flat_map(|f| f.lookup_indices)
        .collect();
    lookups.sort_unstable();
    lookups.dedup();
    lookups
        .into_iter()
        .filter_map(|i| gpos.lookups.get(i))
        .flat_map(|l| {
            (0..l.subtables.len()).filter_map(move |j| l.subtables.get::<PositioningSubtable>(j))
        })
        .filter_map(|s| match s {
            PositioningSubtable::Pair(p) => Some(p),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO: &[u8] = include_bytes!("../tests/fixtures/NotoSans-Regular.ttf");

    #[test]
    fn rejects_garbage() {
        assert!(Font::new(b"not a font").is_err());
        assert!(Font::new(&NOTO[..100]).is_err());
    }

    #[test]
    fn reads_metrics() {
        let font = Font::new(NOTO).unwrap();
        assert_ne!(font.glyph('Я'), 0);
        assert_eq!(font.glyph('\u{E000}'), 0);
        assert!(font.advance(font.glyph('M')) > font.advance(font.glyph('i')));
        assert_eq!(font.postscript_name().as_deref(), Some("NotoSans-Regular"));
        assert_eq!(
            (font.family.as_str(), font.weight, font.italic),
            ("noto sans", 400, false)
        );
        assert!(!font.monospace);
        let (asc, desc, _) = font.vmetrics();
        assert!(asc > 0.0 && desc > 0.0);
        assert_eq!(
            font.measure("ab", 10.0),
            font.measure("a", 10.0) + font.measure("b", 10.0)
        );
    }

    #[test]
    fn kerning() {
        let font = Font::new(NOTO).unwrap();
        let apart = font.measure("A", 10.0) + font.measure("V", 10.0);
        assert!(font.measure("AV", 10.0) < apart - 0.1);
        assert!(font.pair_kern('T', font.glyph('T'), 'o', font.glyph('o')) < 0.0);
        // Spaces never kern.
        let spaced = apart + font.measure(" ", 10.0);
        assert!((font.measure("A V", 10.0) - spaced).abs() < 1e-4);
    }
}

//! WebP to PDF image XObjects: the RIFF container (RFC 9649 §2), VP8L
//! lossless images (§3) and VP8 lossy key frames (RFC 6386), with the
//! ALPH alpha chunk. VP8 decoding follows libwebp where RFC 6386 leaves
//! choices, so pixels match its output.

use miniz_oxide::deflate::compress_to_vec_zlib;

use crate::image::Image;

/// Images with more pixels than this are rejected.
const MAX_PIXELS: usize = 64 << 20;

pub fn decode(b: &[u8]) -> Option<Image> {
    let (w, h, rgba) = rgba(b)?;
    let mut rgb = Vec::with_capacity(w * h * 3);
    let mut alpha = Vec::with_capacity(w * h);
    for px in rgba.as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
        alpha.push(px[3]);
    }
    let opaque = alpha.iter().all(|&a| a == 255);
    Some(Image {
        width: u32::try_from(w).ok()?,
        height: u32::try_from(h).ok()?,
        dict: "/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /FlateDecode".to_owned(),
        data: compress_to_vec_zlib(&rgb, 6),
        smask: (!opaque).then(|| {
            (
                "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".to_owned(),
                compress_to_vec_zlib(&alpha, 6),
            )
        }),
        form: false,
    })
}

/// Width, height and RGBA pixels of a WebP file.
fn rgba(b: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    if b.get(0..4)? != b"RIFF" || b.get(8..12)? != b"WEBP" {
        return None;
    }
    let end = usize::try_from(le32(b, 4)?)
        .ok()?
        .saturating_add(8)
        .min(b.len());
    frame(b.get(12..end)?, true)
}

fn le32(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

/// The image in a run of chunks: width, height and RGBA pixels. `top`
/// allows an animation frame, whose first one stands for the image.
/// ponytail: the first frame alone, without its canvas offset or later frames
fn frame(mut chunks: &[u8], top: bool) -> Option<(usize, usize, Vec<u8>)> {
    let mut alpha = None;
    while chunks.len() >= 8 {
        let tag = chunks.get(0..4)?;
        let size = usize::try_from(le32(chunks, 4)?).ok()?;
        let data = chunks.get(8..8usize.checked_add(size)?.min(chunks.len()))?;
        match tag {
            b"VP8L" => {
                let (w, h, argb) = vp8l(data)?;
                let rgba = argb
                    .iter()
                    .flat_map(|&p| {
                        let [b, g, r, a] = p.to_le_bytes();
                        [r, g, b, a]
                    })
                    .collect();
                return Some((w, h, rgba));
            }
            b"VP8 " => {
                let (w, h, mut rgba) = vp8(data)?;
                if let Some(a) = alpha {
                    apply_alpha(a, w, h, &mut rgba);
                }
                return Some((w, h, rgba));
            }
            b"ALPH" => alpha = Some(data),
            b"ANMF" if top => return frame(data.get(16..)?, false),
            _ => {}
        }
        // Chunks are padded to an even size.
        chunks = chunks
            .get(size.checked_add(8 + (size & 1))?..)
            .unwrap_or_default();
    }
    None
}

/// Fills the alpha of `rgba` from an ALPH chunk (RFC 9649 §2.7.1.2); a
/// chunk that fails to decode leaves the image opaque.
fn apply_alpha(chunk: &[u8], w: usize, h: usize, rgba: &mut [u8]) {
    let Some((&header, data)) = chunk.split_first() else {
        return;
    };
    let mut a: Vec<u8> = match header & 3 {
        0 => data.get(..w * h).map(<[u8]>::to_vec).unwrap_or_default(),
        1 => lossless(&mut Bits::new(data), w, h)
            .map(|px| px.iter().map(|p| (p >> 8) as u8).collect())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    if a.len() != w * h {
        return;
    }
    // Filters predict from the left, above, or both; the first row from the
    // left and the first column from above.
    let method = (header >> 2) & 3;
    if method != 0 {
        for y in 0..h {
            for x in 0..w {
                let i = y * w + x;
                let at = |j: usize| a.get(j).copied().map_or(0, i32::from);
                let pred = match (x, y) {
                    (0, 0) => 0,
                    (_, 0) => at(i - 1),
                    (0, _) => at(i - w),
                    _ => match method {
                        1 => at(i - 1),
                        2 => at(i - w),
                        _ => (at(i - 1) + at(i - w) - at(i - w - 1)).clamp(0, 255),
                    },
                };
                if let Some(v) = a.get_mut(i) {
                    *v = v.wrapping_add(pred as u8);
                }
            }
        }
    }
    for (px, a) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(a) {
        px[3] = a;
    }
}

// ---- VP8L ----

/// Bits read least significant first; zeros past the end, noted in `over`.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u64,
    n: u32,
    over: bool,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits {
            data,
            pos: 0,
            buf: 0,
            n: 0,
            over: false,
        }
    }

    /// The next `k` bits, `k` at most 32.
    fn read(&mut self, k: u32) -> u32 {
        while self.n < k {
            let byte = match self.data.get(self.pos) {
                Some(&b) => b,
                None => {
                    self.over = true;
                    0
                }
            };
            self.pos = self.pos.saturating_add(1);
            self.buf |= u64::from(byte) << self.n;
            self.n += 8;
        }
        let v = (self.buf & ((1u64 << k) - 1)) as u32;
        self.buf >>= k;
        self.n -= k;
        v
    }
}

/// A canonical prefix code, read a bit at a time as in deflate.
/// ponytail: bit-by-bit decoding, a lookup table if big lossless images get slow
struct Code {
    counts: [u16; 16],
    symbols: Vec<u16>,
    /// The only symbol, which takes no bits.
    single: Option<u16>,
}

impl Code {
    fn new(lengths: &[u8]) -> Option<Code> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            *counts.get_mut(usize::from(l))? += 1;
        }
        counts[0] = 0;
        let used: Vec<u16> = (0..lengths.len())
            .filter(|&s| lengths.get(s).is_some_and(|&l| l > 0))
            .map(|s| s as u16)
            .collect();
        if used.len() == 1 {
            return Some(Code {
                counts,
                symbols: Vec::new(),
                single: used.first().copied(),
            });
        }
        // An over-subscribed or empty code is invalid.
        let mut left = 1i32;
        for &c in &counts[1..] {
            left = left * 2 - i32::from(c);
            if left < 0 {
                return None;
            }
        }
        if used.is_empty() {
            return None;
        }
        let mut symbols = used;
        symbols.sort_by_key(|&s| lengths.get(usize::from(s)).copied());
        Some(Code {
            counts,
            symbols,
            single: None,
        })
    }

    fn read(&self, bits: &mut Bits) -> Option<u16> {
        if let Some(s) = self.single {
            return Some(s);
        }
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for &count in &self.counts[1..] {
            code |= bits.read(1) as i32;
            let count = i32::from(count);
            if code - first < count {
                return self
                    .symbols
                    .get(usize::try_from(index + code - first).ok()?)
                    .copied();
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        None
    }
}

/// Reads one prefix code over `alphabet` symbols (RFC 9649 §3.7.2.1).
fn read_code(bits: &mut Bits, alphabet: usize) -> Option<Code> {
    let mut lengths = vec![0u8; alphabet];
    if bits.read(1) == 1 {
        let count = bits.read(1) + 1;
        let first_bits = if bits.read(1) == 1 { 8 } else { 1 };
        *lengths.get_mut(bits.read(first_bits) as usize)? = 1;
        if count == 2 {
            *lengths.get_mut(bits.read(8) as usize)? = 1;
        }
        return Code::new(&lengths);
    }
    const ORDER: [usize; 19] = [
        17, 18, 0, 1, 2, 3, 4, 5, 16, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
    ];
    let mut code_lengths = [0u8; 19];
    let n = 4 + bits.read(4) as usize;
    for &i in ORDER.iter().take(n) {
        code_lengths[i] = bits.read(3) as u8;
    }
    let lengths_code = Code::new(&code_lengths)?;
    let mut max = if bits.read(1) == 1 {
        let n = 2 + 2 * bits.read(3);
        2 + bits.read(n) as usize
    } else {
        alphabet
    };
    let (mut symbol, mut prev) = (0, 8u8);
    while symbol < alphabet {
        if max == 0 {
            break;
        }
        max -= 1;
        let len = lengths_code.read(bits)?;
        if len < 16 {
            lengths[symbol] = len as u8;
            symbol += 1;
            if len != 0 {
                prev = len as u8;
            }
        } else {
            let (extra, offset, value) = match len {
                16 => (2, 3, prev),
                17 => (3, 3, 0),
                _ => (7, 11, 0),
            };
            let repeat = bits.read(extra) as usize + offset;
            lengths.get_mut(symbol..symbol + repeat)?.fill(value);
            symbol += repeat;
        }
    }
    Code::new(&lengths)
}

fn div_up(n: usize, bits: u32) -> usize {
    (n + (1 << bits) - 1) >> bits
}

/// Adds pixels channel by channel, modulo 256.
fn add_pixels(a: u32, b: u32) -> u32 {
    let ag = (a & 0xff00_ff00).wrapping_add(b & 0xff00_ff00) & 0xff00_ff00;
    let rb = (a & 0x00ff_00ff).wrapping_add(b & 0x00ff_00ff) & 0x00ff_00ff;
    ag | rb
}

fn vp8l(data: &[u8]) -> Option<(usize, usize, Vec<u32>)> {
    if data.first() != Some(&0x2f) {
        return None;
    }
    let mut bits = Bits::new(data.get(1..)?);
    let w = bits.read(14) as usize + 1;
    let h = bits.read(14) as usize + 1;
    let _alpha_used = bits.read(1);
    if bits.read(3) != 0 {
        return None;
    }
    Some((w, h, lossless(&mut bits, w, h)?))
}

enum Transform {
    Predict(u32, Vec<u32>, usize),
    Color(u32, Vec<u32>, usize),
    SubtractGreen,
    /// Palette, bits of packing, unpacked width.
    Index(Vec<u32>, u32, usize),
}

/// An image with its transforms, as in the VP8L stream after the header
/// and in lossless ALPH chunks: ARGB pixels.
fn lossless(bits: &mut Bits, w: usize, h: usize) -> Option<Vec<u32>> {
    if w.checked_mul(h)? > MAX_PIXELS {
        return None;
    }
    let mut transforms = Vec::new();
    let mut seen = 0u8;
    let mut xs = w;
    while bits.read(1) == 1 {
        let t = bits.read(2);
        if seen & (1 << t) != 0 || bits.over {
            return None;
        }
        seen |= 1 << t;
        transforms.push(match t {
            0 | 1 => {
                let b = bits.read(3) + 2;
                let sub = entropy_coded(bits, div_up(xs, b), div_up(h, b), false)?;
                if t == 0 {
                    Transform::Predict(b, sub, xs)
                } else {
                    Transform::Color(b, sub, xs)
                }
            }
            2 => Transform::SubtractGreen,
            _ => {
                let n = bits.read(8) as usize + 1;
                let mut palette = entropy_coded(bits, n, 1, false)?;
                for i in 1..palette.len() {
                    palette[i] = add_pixels(palette[i], palette[i - 1]);
                }
                let wb = match n {
                    0..=2 => 3,
                    3..=4 => 2,
                    5..=16 => 1,
                    _ => 0,
                };
                let t = Transform::Index(palette, wb, xs);
                xs = div_up(xs, wb);
                t
            }
        });
    }
    let mut px = entropy_coded(bits, xs, h, true)?;
    for t in transforms.iter().rev() {
        match t {
            Transform::Predict(b, modes, w) => predict(&mut px, *w, *b, modes),
            Transform::Color(b, m, w) => color_transform(&mut px, *w, *b, m),
            Transform::SubtractGreen => {
                for p in &mut px {
                    let g = (*p >> 8) & 0xff;
                    *p = add_pixels(*p, (g << 16) | g);
                }
            }
            Transform::Index(palette, wb, w) => px = unpack(&px, *w, h, *wb, palette),
        }
    }
    Some(px)
}

/// Pixels coded with prefix codes, LZ77 and the color cache (§5).
fn entropy_coded(bits: &mut Bits, w: usize, h: usize, main: bool) -> Option<Vec<u32>> {
    let cache_bits = if bits.read(1) == 1 {
        let c = bits.read(4);
        if !(1..=11).contains(&c) {
            return None;
        }
        c
    } else {
        0
    };
    let meta = if main && bits.read(1) == 1 {
        let b = bits.read(3) + 2;
        let ew = div_up(w, b);
        Some((b, ew, entropy_coded(bits, ew, div_up(h, b), false)?))
    } else {
        None
    };
    let groups = meta
        .as_ref()
        .and_then(|(_, _, m)| m.iter().map(|p| (p >> 8) & 0xffff).max())
        .map_or(1, |g| g as usize + 1);
    let cache_size = if cache_bits > 0 { 1 << cache_bits } else { 0 };
    let alphabets = [256 + 24 + cache_size, 256, 256, 256, 40];
    let mut codes = Vec::with_capacity(groups.min(4096));
    for _ in 0..groups {
        let group: Option<Vec<Code>> = alphabets.iter().map(|&a| read_code(bits, a)).collect();
        codes.push(group?);
        if bits.over {
            return None;
        }
    }

    let total = w.checked_mul(h)?;
    let mut out: Vec<u32> = Vec::with_capacity(total.min(1 << 20));
    let mut cache = vec![0u32; cache_size];
    let shift = 32 - cache_bits;
    let insert = |cache: &mut Vec<u32>, p: u32| {
        if cache.is_empty() {
            return;
        }
        if let Some(c) = cache.get_mut((0x1e35_a7bdu32.wrapping_mul(p) >> shift) as usize) {
            *c = p;
        }
    };
    while out.len() < total {
        if bits.over {
            return None;
        }
        let pos = out.len();
        let group = match &meta {
            Some((b, ew, m)) => {
                let (x, y) = (pos % w, pos / w);
                m.get((y >> b) * ew + (x >> b))
                    .map_or(0, |p| (p >> 8) & 0xffff) as usize
            }
            None => 0,
        };
        let [green, red, blue, alpha, dist] = codes.get(group)?.as_slice() else {
            return None;
        };
        let s = usize::from(green.read(bits)?);
        if s < 256 {
            let r = u32::from(red.read(bits)?);
            let b = u32::from(blue.read(bits)?);
            let a = u32::from(alpha.read(bits)?);
            let p = (a << 24) | (r << 16) | ((s as u32) << 8) | b;
            out.push(p);
            insert(&mut cache, p);
        } else if s < 280 {
            let len = prefix_value(s - 256, bits);
            let d = prefix_value(usize::from(dist.read(bits)?), bits);
            let d = plane_distance(w, d);
            if d > pos || len > total - pos {
                return None;
            }
            for _ in 0..len {
                let p = *out.get(out.len() - d)?;
                out.push(p);
                insert(&mut cache, p);
            }
        } else {
            let p = *cache.get(s - 280)?;
            out.push(p);
            insert(&mut cache, p);
        }
    }
    Some(out)
}

/// An LZ77 length or distance from its prefix symbol and extra bits.
fn prefix_value(code: usize, bits: &mut Bits) -> usize {
    if code < 4 {
        return code + 1;
    }
    let extra = (code - 2) >> 1;
    ((2 + (code & 1)) << extra) + bits.read(extra as u32) as usize + 1
}

/// A distance code to a pixel distance: the first 120 name nearby pixels.
fn plane_distance(w: usize, code: usize) -> usize {
    match code.checked_sub(1).and_then(|i| CODE_TO_PLANE.get(i)) {
        Some(&v) if code <= 120 => {
            let (dy, dx) = (usize::from(v >> 4), 8 - isize::from(v & 0xf));
            (dy * w).saturating_add_signed(dx).max(1)
        }
        _ => code - 120,
    }
}

fn channels(p: u32) -> [i32; 4] {
    p.to_be_bytes().map(i32::from)
}

fn pixel(c: [i32; 4]) -> u32 {
    u32::from_be_bytes(c.map(|v| v.clamp(0, 255) as u8))
}

fn average(a: u32, b: u32) -> u32 {
    let (a, b) = (channels(a), channels(b));
    pixel(std::array::from_fn(|i| (a[i] + b[i]) / 2))
}

/// Adds the predictor transform's predictions (§4.1).
fn predict(px: &mut [u32], w: usize, b: u32, modes: &[u32]) {
    let bw = div_up(w, b);
    for i in 0..px.len() {
        let (x, y) = (i % w, i / w);
        let at = |px: &[u32], j: usize| px.get(j).copied().unwrap_or(0);
        let pred = if i == 0 {
            0xff00_0000
        } else if y == 0 {
            at(px, i - 1)
        } else if x == 0 {
            at(px, i - w)
        } else {
            let (l, t, tl) = (at(px, i - 1), at(px, i - w), at(px, i - w - 1));
            // The last column's top-right is the first pixel of its row.
            let tr = at(px, i + 1 - w);
            match modes
                .get((y >> b) * bw + (x >> b))
                .map_or(0, |m| (m >> 8) & 0xf)
            {
                1 => l,
                2 => t,
                3 => tr,
                4 => tl,
                5 => average(average(l, tr), t),
                6 => average(l, tl),
                7 => average(l, t),
                8 => average(tl, t),
                9 => average(t, tr),
                10 => average(average(l, tl), average(t, tr)),
                11 => {
                    let (lc, tc, tlc) = (channels(l), channels(t), channels(tl));
                    let pl: i32 = (0..4).map(|k| (tc[k] - tlc[k]).abs()).sum();
                    let pt: i32 = (0..4).map(|k| (lc[k] - tlc[k]).abs()).sum();
                    if pl < pt { l } else { t }
                }
                12 => {
                    let (lc, tc, tlc) = (channels(l), channels(t), channels(tl));
                    pixel(std::array::from_fn(|k| lc[k] + tc[k] - tlc[k]))
                }
                13 => {
                    let (a, tlc) = (channels(average(l, t)), channels(tl));
                    pixel(std::array::from_fn(|k| a[k] + (a[k] - tlc[k]) / 2))
                }
                _ => 0xff00_0000,
            }
        };
        if let Some(p) = px.get_mut(i) {
            *p = add_pixels(*p, pred);
        }
    }
}

/// Undoes the color transform (§4.2).
fn color_transform(px: &mut [u32], w: usize, b: u32, m: &[u32]) {
    let bw = div_up(w, b);
    let delta = |t: u32, c: u32| (i32::from(t as u8 as i8) * i32::from(c as u8 as i8)) >> 5;
    for (i, p) in px.iter_mut().enumerate() {
        let (x, y) = (i % w, i / w);
        let e = m.get((y >> b) * bw + (x >> b)).copied().unwrap_or(0);
        let g = *p >> 8;
        let r = ((*p >> 16) as i32 + delta(e, g)) as u32 & 0xff;
        let blue = (*p as i32 + delta(e >> 8, g) + delta(e >> 16, r)) as u32 & 0xff;
        *p = (*p & 0xff00_ff00) | (r << 16) | blue;
    }
}

/// Undoes color indexing: palette entries from packed indices (§4.4).
fn unpack(px: &[u32], w: usize, h: usize, wb: u32, palette: &[u32]) -> Vec<u32> {
    let pw = div_up(w, wb);
    let bpp = 8 >> wb;
    let mask = (1u32 << bpp) - 1;
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            let packed = px.get(y * pw + (x >> wb)).map_or(0, |p| (p >> 8) & 0xff);
            let index = (packed >> ((x & ((1 << wb) - 1)) as u32 * bpp)) & mask;
            palette.get(index as usize).copied().unwrap_or(0)
        })
        .collect()
}

// ---- VP8 ----

/// The boolean entropy decoder (RFC 6386 §7); zeros past the end.
struct Bool<'a> {
    data: &'a [u8],
    pos: usize,
    value: u32,
    range: u32,
    count: u32,
}

impl<'a> Bool<'a> {
    fn new(data: &'a [u8]) -> Self {
        let byte = |i: usize| u32::from(data.get(i).copied().unwrap_or(0));
        Bool {
            data,
            pos: 2,
            value: (byte(0) << 8) | byte(1),
            range: 255,
            count: 0,
        }
    }

    fn bit(&mut self, prob: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(prob)) >> 8);
        let big = split << 8;
        let bit = self.value >= big;
        if bit {
            self.range -= split;
            self.value -= big;
        } else {
            self.range = split;
        }
        while self.range < 128 {
            self.value <<= 1;
            self.range <<= 1;
            self.count += 1;
            if self.count == 8 {
                self.count = 0;
                self.value |= u32::from(self.data.get(self.pos).copied().unwrap_or(0));
                self.pos = self.pos.saturating_add(1);
            }
        }
        bit
    }

    fn literal(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| (v << 1) | u32::from(self.bit(128)))
    }

    fn signed(&mut self, n: u32) -> i32 {
        let v = self.literal(n) as i32;
        if self.bit(128) { -v } else { v }
    }

    fn flag(&mut self) -> bool {
        self.bit(128)
    }

    /// Whether reading ran well past the data: a truncated stream.
    fn exhausted(&self) -> bool {
        self.pos > self.data.len().saturating_add(16)
    }
}

const DC_PRED: u8 = 0;
const TM_PRED: u8 = 1;
const VE_PRED: u8 = 2;
const HE_PRED: u8 = 3;

/// The 4x4 intra mode tree: positive entries index pairs, others negate modes.
const YMODES4: [i8; 18] = [
    0, 1, -1, 2, -2, 3, 4, 6, -3, 5, -4, -5, -6, 7, -7, 8, -8, -9,
];
const BANDS: [usize; 17] = [0, 1, 2, 3, 6, 4, 5, 6, 6, 6, 6, 6, 6, 6, 6, 7, 0];
const ZIGZAG: [usize; 16] = [0, 1, 4, 8, 5, 2, 3, 6, 9, 12, 13, 10, 7, 11, 14, 15];
const CAT3: &[u8] = &[173, 148, 140];
const CAT4: &[u8] = &[176, 155, 140, 135];
const CAT5: &[u8] = &[180, 157, 141, 134, 130];
const CAT6: &[u8] = &[254, 254, 243, 230, 196, 177, 153, 140, 133, 130, 129];

type Probas = [[[[u8; 11]; 3]; 8]; 4];

/// Dequantization factors of a segment: DC and AC.
#[derive(Clone, Copy, Default)]
struct Quant {
    y1: [i32; 2],
    y2: [i32; 2],
    uv: [i32; 2],
}

/// What the loop filter needs of a macroblock.
#[derive(Clone, Copy)]
struct MbInfo {
    segment: usize,
    i4x4: bool,
    inner: bool,
}

/// Reads one block's coefficients from `first` on, dequantized into
/// `out`; returns the index after the last one read (libwebp GetCoeffs).
fn read_coeffs(
    br: &mut Bool,
    probs: &[[[u8; 11]; 3]; 8],
    ctx: usize,
    dq: [i32; 2],
    first: usize,
    out: &mut [i32],
) -> usize {
    let mut n = first;
    let mut p = &probs[BANDS[n]][ctx.min(2)];
    while n < 16 {
        if !br.bit(p[0]) {
            return n;
        }
        while !br.bit(p[1]) {
            n += 1;
            if n == 16 {
                return 16;
            }
            p = &probs[BANDS[n]][0];
        }
        let next = &probs[BANDS[n + 1]];
        let v = if !br.bit(p[2]) {
            p = &next[1];
            1
        } else {
            let v = large_value(br, p);
            p = &next[2];
            v
        };
        let v = if br.flag() { -v } else { v };
        if let Some(o) = out.get_mut(ZIGZAG[n]) {
            // Coefficients are 16-bit, as in libwebp.
            *o = i32::from((v * dq[usize::from(n > 0)]) as i16);
        }
        n += 1;
    }
    16
}

fn large_value(br: &mut Bool, p: &[u8; 11]) -> i32 {
    if !br.bit(p[3]) {
        if !br.bit(p[4]) {
            2
        } else {
            3 + i32::from(br.bit(p[5]))
        }
    } else if !br.bit(p[6]) {
        if !br.bit(p[7]) {
            5 + i32::from(br.bit(159))
        } else {
            7 + 2 * i32::from(br.bit(165)) + i32::from(br.bit(145))
        }
    } else {
        let b1 = usize::from(br.bit(p[8]));
        let b0 = usize::from(br.bit(p[9 + b1]));
        let cat = 2 * b1 + b0;
        let table = [CAT3, CAT4, CAT5, CAT6][cat];
        let v = table
            .iter()
            .fold(0, |v, &prob| v + v + i32::from(br.bit(prob)));
        v + 3 + (8 << cat)
    }
}

/// The inverse Walsh-Hadamard transform of the Y2 block into the DC of
/// each luma block (`out` holds 16 blocks of 16).
fn inverse_wht(input: &[i32; 16], out: &mut [i32]) {
    let mut t = [0i32; 16];
    for i in 0..4 {
        let a0 = input[i] + input[12 + i];
        let a1 = input[4 + i] + input[8 + i];
        let a2 = input[4 + i] - input[8 + i];
        let a3 = input[i] - input[12 + i];
        t[i] = a0 + a1;
        t[8 + i] = a0 - a1;
        t[4 + i] = a3 + a2;
        t[12 + i] = a3 - a2;
    }
    for i in 0..4 {
        let dc = t[4 * i] + 3;
        let a0 = dc + t[4 * i + 3];
        let a1 = t[4 * i + 1] + t[4 * i + 2];
        let a2 = t[4 * i + 1] - t[4 * i + 2];
        let a3 = dc - t[4 * i + 3];
        for (k, v) in [a0 + a1, a3 + a2, a0 - a1, a3 - a2].into_iter().enumerate() {
            if let Some(o) = out.get_mut(64 * i + 16 * k) {
                *o = i32::from((v >> 3) as i16);
            }
        }
    }
}

/// Adds the inverse DCT of `c` to the 4x4 block at `at` (libwebp TransformOne).
fn idct_add(c: &[i32], plane: &mut [u8], at: usize, stride: usize) {
    if c.iter().all(|&v| v == 0) {
        return;
    }
    // In 64 bits: corrupt data can overflow 32.
    let get = |i: usize| i64::from(c.get(i).copied().unwrap_or(0));
    let mul1 = |a: i64| ((a * 20091) >> 16) + a;
    let mul2 = |a: i64| (a * 35468) >> 16;
    let mut t = [0i64; 16];
    for i in 0..4 {
        let a = get(i) + get(8 + i);
        let b = get(i) - get(8 + i);
        let cc = mul2(get(4 + i)) - mul1(get(12 + i));
        let d = mul1(get(4 + i)) + mul2(get(12 + i));
        t[4 * i] = a + d;
        t[4 * i + 1] = b + cc;
        t[4 * i + 2] = b - cc;
        t[4 * i + 3] = a - d;
    }
    for i in 0..4 {
        let dc = t[i] + 4;
        let a = dc + t[8 + i];
        let b = dc - t[8 + i];
        let cc = mul2(t[4 + i]) - mul1(t[12 + i]);
        let d = mul1(t[4 + i]) + mul2(t[12 + i]);
        for (x, v) in [a + d, b + cc, b - cc, a - d].into_iter().enumerate() {
            if let Some(p) = plane.get_mut(at + i * stride + x) {
                *p = (i64::from(*p) + (v >> 3)).clamp(0, 255) as u8;
            }
        }
    }
}

/// A plane sample, with the frame's borders: 127 above, 129 to the left.
fn sample(plane: &[u8], stride: usize, x: isize, y: isize) -> u8 {
    if y < 0 {
        127
    } else if x < 0 {
        129
    } else {
        plane
            .get(y as usize * stride + x as usize)
            .copied()
            .unwrap_or(0)
    }
}

/// Predicts the `n`x`n` block at (`x`, `y`) with a 16x16 or chroma mode.
/// DC uses only the edges inside the frame.
fn predict_large(plane: &mut [u8], stride: usize, x: usize, y: usize, n: usize, mode: u8) {
    let (xi, yi) = (x as isize, y as isize);
    let top: Vec<i32> = (0..n)
        .map(|i| i32::from(sample(plane, stride, xi + i as isize, yi - 1)))
        .collect();
    let left: Vec<i32> = (0..n)
        .map(|j| i32::from(sample(plane, stride, xi - 1, yi + j as isize)))
        .collect();
    let tl = i32::from(sample(plane, stride, xi - 1, yi - 1));
    let shift = n.trailing_zeros();
    let dc = match (y > 0, x > 0) {
        (true, true) => {
            (top.iter().sum::<i32>() + left.iter().sum::<i32>() + n as i32) >> (shift + 1)
        }
        (true, false) => (top.iter().sum::<i32>() + (n as i32 >> 1)) >> shift,
        (false, true) => (left.iter().sum::<i32>() + (n as i32 >> 1)) >> shift,
        (false, false) => 128,
    };
    for (j, &l) in left.iter().enumerate() {
        for (i, &t) in top.iter().enumerate() {
            let v = match mode {
                TM_PRED => l + t - tl,
                VE_PRED => t,
                HE_PRED => l,
                _ => dc,
            };
            if let Some(p) = plane.get_mut((y + j) * stride + x + i) {
                *p = v.clamp(0, 255) as u8;
            }
        }
    }
}

/// Predicts a 4x4 luma block from its edges: `e[0..4]` left from the
/// bottom up, `e[4]` the corner, `e[5..13]` above and above-right.
fn predict4(e: &[i32; 13], mode: u8) -> [[i32; 4]; 4] {
    let avg3 = |a: i32, b: i32, c: i32| (a + 2 * b + c + 2) >> 2;
    let avg2 = |a: i32, b: i32| (a + b + 1) >> 1;
    let (l, x, t) = ([e[3], e[2], e[1], e[0]], e[4], &e[5..13]);
    let (i, j, k, ll) = (l[0], l[1], l[2], l[3]);
    let (a, b, c, d) = (t[0], t[1], t[2], t[3]);
    let (ee, f, g, h) = (t[4], t[5], t[6], t[7]);
    let mut o = [[0i32; 4]; 4];
    // `o[y][x]`.
    let mut set = |pts: &[(usize, usize)], v: i32| {
        for &(px, py) in pts {
            o[py][px] = v;
        }
    };
    match mode {
        TM_PRED => {
            for (yy, row) in l.iter().enumerate() {
                for (xx, &tv) in t[..4].iter().enumerate() {
                    set(&[(xx, yy)], (row + tv - x).clamp(0, 255));
                }
            }
        }
        VE_PRED => {
            let v = [avg3(x, a, b), avg3(a, b, c), avg3(b, c, d), avg3(c, d, ee)];
            for yy in 0..4 {
                for (xx, &v) in v.iter().enumerate() {
                    set(&[(xx, yy)], v);
                }
            }
        }
        HE_PRED => {
            let v = [
                avg3(x, i, j),
                avg3(i, j, k),
                avg3(j, k, ll),
                avg3(k, ll, ll),
            ];
            for (yy, &v) in v.iter().enumerate() {
                set(&[(0, yy), (1, yy), (2, yy), (3, yy)], v);
            }
        }
        4 => {
            // RD
            set(&[(0, 3)], avg3(j, k, ll));
            set(&[(1, 3), (0, 2)], avg3(i, j, k));
            set(&[(2, 3), (1, 2), (0, 1)], avg3(x, i, j));
            set(&[(3, 3), (2, 2), (1, 1), (0, 0)], avg3(a, x, i));
            set(&[(3, 2), (2, 1), (1, 0)], avg3(b, a, x));
            set(&[(3, 1), (2, 0)], avg3(c, b, a));
            set(&[(3, 0)], avg3(d, c, b));
        }
        5 => {
            // VR
            set(&[(0, 0), (1, 2)], avg2(x, a));
            set(&[(1, 0), (2, 2)], avg2(a, b));
            set(&[(2, 0), (3, 2)], avg2(b, c));
            set(&[(3, 0)], avg2(c, d));
            set(&[(0, 3)], avg3(k, j, i));
            set(&[(0, 2)], avg3(j, i, x));
            set(&[(0, 1), (1, 3)], avg3(i, x, a));
            set(&[(1, 1), (2, 3)], avg3(x, a, b));
            set(&[(2, 1), (3, 3)], avg3(a, b, c));
            set(&[(3, 1)], avg3(b, c, d));
        }
        6 => {
            // LD
            set(&[(0, 0)], avg3(a, b, c));
            set(&[(1, 0), (0, 1)], avg3(b, c, d));
            set(&[(2, 0), (1, 1), (0, 2)], avg3(c, d, ee));
            set(&[(3, 0), (2, 1), (1, 2), (0, 3)], avg3(d, ee, f));
            set(&[(3, 1), (2, 2), (1, 3)], avg3(ee, f, g));
            set(&[(3, 2), (2, 3)], avg3(f, g, h));
            set(&[(3, 3)], avg3(g, h, h));
        }
        7 => {
            // VL
            set(&[(0, 0)], avg2(a, b));
            set(&[(1, 0), (0, 2)], avg2(b, c));
            set(&[(2, 0), (1, 2)], avg2(c, d));
            set(&[(3, 0), (2, 2)], avg2(d, ee));
            set(&[(0, 1)], avg3(a, b, c));
            set(&[(1, 1), (0, 3)], avg3(b, c, d));
            set(&[(2, 1), (1, 3)], avg3(c, d, ee));
            set(&[(3, 1), (2, 3)], avg3(d, ee, f));
            set(&[(3, 2)], avg3(ee, f, g));
            set(&[(3, 3)], avg3(f, g, h));
        }
        8 => {
            // HD
            set(&[(0, 0), (2, 1)], avg2(i, x));
            set(&[(0, 1), (2, 2)], avg2(j, i));
            set(&[(0, 2), (2, 3)], avg2(k, j));
            set(&[(0, 3)], avg2(ll, k));
            set(&[(3, 0)], avg3(a, b, c));
            set(&[(2, 0)], avg3(x, a, b));
            set(&[(1, 0), (3, 1)], avg3(i, x, a));
            set(&[(1, 1), (3, 2)], avg3(j, i, x));
            set(&[(1, 2), (3, 3)], avg3(k, j, i));
            set(&[(1, 3)], avg3(ll, k, j));
        }
        9 => {
            // HU
            set(&[(0, 0)], avg2(i, j));
            set(&[(2, 0), (0, 1)], avg2(j, k));
            set(&[(2, 1), (0, 2)], avg2(k, ll));
            set(&[(1, 0)], avg3(i, j, k));
            set(&[(3, 0), (1, 1)], avg3(j, k, ll));
            set(&[(3, 1), (1, 2)], avg3(k, ll, ll));
            set(&[(3, 2), (2, 2), (0, 3), (1, 3), (2, 3), (3, 3)], ll);
        }
        _ => {
            let dc = (t[..4].iter().sum::<i32>() + l.iter().sum::<i32>() + 4) >> 3;
            o = [[dc; 4]; 4];
        }
    }
    o
}

/// A decoded key frame: width, height and RGBA pixels.
// Block loops index several per-block arrays at once.
#[allow(clippy::needless_range_loop)]
fn vp8(data: &[u8]) -> Option<(usize, usize, Vec<u8>)> {
    let tag = u32::from_le_bytes([*data.first()?, *data.get(1)?, *data.get(2)?, 0]);
    // Key frames only, shown, with the start code.
    if tag & 1 != 0 || data.get(3..6)? != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let dim = |i: usize| {
        Some(usize::from(
            u16::from_le_bytes([*data.get(i)?, *data.get(i + 1)?]) & 0x3fff,
        ))
    };
    let (w, h) = (dim(6)?, dim(8)?);
    if w == 0 || h == 0 || w * h > MAX_PIXELS {
        return None;
    }
    let first_len = usize::try_from(tag >> 5).ok()?;
    let first = data.get(10..10usize.checked_add(first_len)?.min(data.len()))?;
    let rest = data.get((10 + first_len).min(data.len())..)?;
    let mut br = Bool::new(first);
    let _color_space = br.flag();
    let _clamping = br.flag();

    // Segments (§9.3).
    let use_segments = br.flag();
    let (mut update_map, mut absolute) = (false, false);
    let (mut seg_q, mut seg_f, mut seg_probs) = ([0i32; 4], [0i32; 4], [255u8; 3]);
    if use_segments {
        update_map = br.flag();
        if br.flag() {
            absolute = br.flag();
            for q in &mut seg_q {
                *q = if br.flag() { br.signed(7) } else { 0 };
            }
            for f in &mut seg_f {
                *f = if br.flag() { br.signed(6) } else { 0 };
            }
        }
        if update_map {
            for p in &mut seg_probs {
                *p = if br.flag() { br.literal(8) as u8 } else { 255 };
            }
        }
    }

    // Loop filter (§9.6).
    let simple = br.flag();
    let level = br.literal(6) as i32;
    let sharpness = br.literal(3) as i32;
    let (mut ref_delta, mut mode_delta) = (0, 0);
    if br.flag() && br.flag() {
        for i in 0..4 {
            if br.flag() {
                let d = br.signed(6);
                if i == 0 {
                    ref_delta = d;
                }
            }
        }
        for i in 0..4 {
            if br.flag() {
                let d = br.signed(6);
                if i == 0 {
                    mode_delta = d;
                }
            }
        }
    }

    // Token partitions (§9.5).
    let count = 1usize << br.literal(2);
    let mut start = 3 * (count - 1);
    let mut parts = Vec::with_capacity(count);
    for p in 0..count {
        let end = if p + 1 < count {
            let s = rest.get(3 * p..3 * p + 3).map_or(0, |s| {
                usize::from(s[0]) | usize::from(s[1]) << 8 | usize::from(s[2]) << 16
            });
            start.saturating_add(s).min(rest.len())
        } else {
            rest.len()
        };
        parts.push(Bool::new(rest.get(start.min(end)..end).unwrap_or_default()));
        start = end;
    }

    // Quantizers (§9.6, §14.1).
    let base = br.literal(7) as i32;
    let mut delta = || if br.flag() { br.signed(4) } else { 0 };
    let (dy1dc, dy2dc, dy2ac, duvdc, duvac) = (delta(), delta(), delta(), delta(), delta());
    let dc = |q: i32, max: i32| i32::from(DC_TABLE[q.clamp(0, max) as usize]);
    let ac = |q: i32| i32::from(AC_TABLE[q.clamp(0, 127) as usize]);
    let mut quant = [Quant::default(); 4];
    for (s, m) in quant.iter_mut().enumerate() {
        let q = match (use_segments, absolute) {
            (true, true) => seg_q[s],
            (true, false) => seg_q[s] + base,
            _ => base,
        };
        *m = Quant {
            y1: [dc(q + dy1dc, 127), ac(q)],
            y2: [
                dc(q + dy2dc, 127) * 2,
                ((ac(q + dy2ac) * 101_581) >> 16).max(8),
            ],
            uv: [dc(q + duvdc, 117), ac(q + duvac)],
        };
    }
    let _refresh_probas = br.flag();
    let mut probas: Probas = COEF_PROBA;
    for t in 0..4 {
        for b in 0..8 {
            for c in 0..3 {
                for p in 0..11 {
                    if br.bit(COEF_UPDATE_PROBA[t][b][c][p]) {
                        probas[t][b][c][p] = br.literal(8) as u8;
                    }
                }
            }
        }
    }
    let skip_prob = br.flag().then(|| br.literal(8) as u8);

    let (mbw, mbh) = (w.div_ceil(16), h.div_ceil(16));
    let (ys, cs) = (mbw * 16, mbw * 8);
    let mut yp = vec![0u8; ys * mbh * 16];
    let mut up = vec![0u8; cs * mbh * 8];
    let mut vp = vec![0u8; cs * mbh * 8];
    let mut intra_t = vec![DC_PRED; 4 * mbw];
    // Non-zero flags: 4 luma, 2 + 2 chroma, the Y2 block.
    let mut top_nz = vec![[false; 9]; mbw];
    let mut info = Vec::with_capacity(mbw * mbh);
    for mby in 0..mbh {
        let mut intra_l = [DC_PRED; 4];
        let mut left_nz = [false; 9];
        let tokens = parts.get_mut(mby & (count - 1))?;
        for mbx in 0..mbw {
            let segment = if update_map {
                if !br.bit(seg_probs[0]) {
                    usize::from(br.bit(seg_probs[1]))
                } else {
                    2 + usize::from(br.bit(seg_probs[2]))
                }
            } else {
                0
            };
            let skip = skip_prob.is_some_and(|p| br.bit(p));
            let i4x4 = !br.bit(145);
            let mut modes = [DC_PRED; 16];
            let tm = intra_t.get_mut(4 * mbx..4 * mbx + 4)?;
            if !i4x4 {
                let m = if br.bit(156) {
                    if br.bit(128) { TM_PRED } else { HE_PRED }
                } else if br.bit(163) {
                    VE_PRED
                } else {
                    DC_PRED
                };
                modes[0] = m;
                tm.fill(m);
                intra_l.fill(m);
            } else {
                for y in 0..4 {
                    let mut m = intra_l[y];
                    for x in 0..4 {
                        let p = &B_MODE_PROBA[usize::from(tm[x])][usize::from(m)];
                        let mut i = YMODES4[usize::from(br.bit(p[0]))];
                        while i > 0 {
                            let k = i as usize;
                            i = YMODES4[2 * k + usize::from(br.bit(p[k]))];
                        }
                        m = (-i) as u8;
                        tm[x] = m;
                        modes[4 * y + x] = m;
                    }
                    intra_l[y] = m;
                }
            }
            let uv_mode = if !br.bit(142) {
                DC_PRED
            } else if !br.bit(114) {
                VE_PRED
            } else if br.bit(183) {
                TM_PRED
            } else {
                HE_PRED
            };

            // Residuals (libwebp ParseResiduals).
            let mut coeffs = [0i32; 384];
            let tnz = top_nz.get_mut(mbx)?;
            let mut nonzero = false;
            if skip {
                tnz[..8].fill(false);
                left_nz[..8].fill(false);
                if !i4x4 {
                    tnz[8] = false;
                    left_nz[8] = false;
                }
            } else {
                let q = quant[segment];
                let (first, ac_type) = if !i4x4 {
                    let mut dc = [0i32; 16];
                    let ctx = usize::from(tnz[8]) + usize::from(left_nz[8]);
                    let nz = read_coeffs(tokens, &probas[1], ctx, q.y2, 0, &mut dc);
                    tnz[8] = nz > 0;
                    left_nz[8] = nz > 0;
                    inverse_wht(&dc, &mut coeffs);
                    (1, 0)
                } else {
                    (0, 3)
                };
                for y in 0..4 {
                    for x in 0..4 {
                        let ctx = usize::from(left_nz[y]) + usize::from(tnz[x]);
                        let block = coeffs.get_mut(16 * (4 * y + x)..16 * (4 * y + x + 1))?;
                        let nz = read_coeffs(tokens, &probas[ac_type], ctx, q.y1, first, block);
                        left_nz[y] = nz > first;
                        tnz[x] = nz > first;
                        nonzero |= nz > 1 || block[0] != 0;
                    }
                }
                for (ch, base) in [(4, 256), (6, 320)] {
                    for y in 0..2 {
                        for x in 0..2 {
                            let ctx = usize::from(left_nz[ch + y]) + usize::from(tnz[ch + x]);
                            let at = base + 16 * (2 * y + x);
                            let block = coeffs.get_mut(at..at + 16)?;
                            let nz = read_coeffs(tokens, &probas[2], ctx, q.uv, 0, block);
                            left_nz[ch + y] = nz > 0;
                            tnz[ch + x] = nz > 0;
                            nonzero |= nz > 1 || block[0] != 0;
                        }
                    }
                }
            }
            if br.exhausted() || tokens.exhausted() {
                return None;
            }
            info.push(MbInfo {
                segment,
                i4x4,
                inner: i4x4 || nonzero,
            });

            // Prediction and reconstruction.
            let (x0, y0) = (16 * mbx, 16 * mby);
            if i4x4 {
                for by in 0..4 {
                    for bx in 0..4 {
                        let (x, y) = ((x0 + 4 * bx) as isize, (y0 + 4 * by) as isize);
                        let mut e = [0i32; 13];
                        for k in 0..4 {
                            e[3 - k] = i32::from(sample(&yp, ys, x - 1, y + k as isize));
                        }
                        e[4] = i32::from(sample(&yp, ys, x - 1, y - 1));
                        for k in 0..8 {
                            // The right column takes its above-right from the
                            // macroblock above-right, repeating the last
                            // pixel above at the frame's right edge.
                            let (sx, sy) = if bx == 3 && k >= 4 {
                                let sx = if mbx + 1 < mbw { x + k as isize } else { x + 3 };
                                (sx, y0 as isize - 1)
                            } else {
                                (x + k as isize, y - 1)
                            };
                            e[5 + k] = i32::from(sample(&yp, ys, sx, sy));
                        }
                        let block = predict4(&e, modes[4 * by + bx]);
                        let at = (y as usize) * ys + x as usize;
                        for (r, row) in block.iter().enumerate() {
                            for (c, &v) in row.iter().enumerate() {
                                if let Some(p) = yp.get_mut(at + r * ys + c) {
                                    *p = v as u8;
                                }
                            }
                        }
                        let k = 16 * (4 * by + bx);
                        idct_add(coeffs.get(k..k + 16)?, &mut yp, at, ys);
                    }
                }
            } else {
                predict_large(&mut yp, ys, x0, y0, 16, modes[0]);
                for b in 0..16 {
                    let at = (y0 + 4 * (b / 4)) * ys + x0 + 4 * (b % 4);
                    idct_add(coeffs.get(16 * b..16 * b + 16)?, &mut yp, at, ys);
                }
            }
            for (plane, base) in [(&mut up, 256), (&mut vp, 320)] {
                let (cx, cy) = (8 * mbx, 8 * mby);
                predict_large(plane, cs, cx, cy, 8, uv_mode);
                for b in 0..4 {
                    let at = (cy + 4 * (b / 2)) * cs + cx + 4 * (b % 2);
                    let k = base + 16 * b;
                    idct_add(coeffs.get(k..k + 16)?, plane, at, cs);
                }
            }
        }
    }

    if level > 0 {
        let strengths = |segment: usize, i4x4: bool| {
            let mut l = if use_segments {
                seg_f[segment] + if absolute { 0 } else { level }
            } else {
                level
            };
            l += ref_delta;
            if i4x4 {
                l += mode_delta;
            }
            let l = l.clamp(0, 63);
            let mut il = l;
            if sharpness > 0 {
                il >>= if sharpness > 4 { 2 } else { 1 };
                il = il.min(9 - sharpness);
            }
            let il = il.max(1);
            let hev = if l >= 40 { 2 } else { i32::from(l >= 15) };
            (if l > 0 { 2 * l + il } else { 0 }, il, hev)
        };
        for (n, mb) in info.iter().enumerate() {
            let (limit, il, hev) = strengths(mb.segment, mb.i4x4);
            if limit == 0 {
                continue;
            }
            let (mbx, mby) = (n % mbw, n / mbw);
            let f = Filter { simple, il, hev };
            let edge = 2 * (limit + 4) + 1;
            let inner = 2 * limit + 1;
            let y0 = mby * 16 * ys + mbx * 16;
            let c0 = mby * 8 * cs + mbx * 8;
            if mbx > 0 {
                f.edges(&mut yp, y0, 1, ys, 16, edge, true);
                if !simple {
                    f.edges(&mut up, c0, 1, cs, 8, edge, true);
                    f.edges(&mut vp, c0, 1, cs, 8, edge, true);
                }
            }
            if mb.inner {
                for k in [4, 8, 12] {
                    f.edges(&mut yp, y0 + k, 1, ys, 16, inner, false);
                }
                if !simple {
                    f.edges(&mut up, c0 + 4, 1, cs, 8, inner, false);
                    f.edges(&mut vp, c0 + 4, 1, cs, 8, inner, false);
                }
            }
            if mby > 0 {
                f.edges(&mut yp, y0, ys, 1, 16, edge, true);
                if !simple {
                    f.edges(&mut up, c0, cs, 1, 8, edge, true);
                    f.edges(&mut vp, c0, cs, 1, 8, edge, true);
                }
            }
            if mb.inner {
                for k in [4, 8, 12] {
                    f.edges(&mut yp, y0 + k * ys, ys, 1, 16, inner, false);
                }
                if !simple {
                    f.edges(&mut up, c0 + 4 * cs, cs, 1, 8, inner, false);
                    f.edges(&mut vp, c0 + 4 * cs, cs, 1, 8, inner, false);
                }
            }
        }
    }

    // YUV to RGB (libwebp yuv.h), chroma upsampled with 9-3-3-1 weights.
    let (chw, chh) = (w.div_ceil(2), h.div_ceil(2));
    let chroma = |plane: &[u8], x: usize, y: usize| {
        let near = |p: usize, n: usize| {
            (
                p / 2,
                if p.is_multiple_of(2) {
                    (p / 2).saturating_sub(1)
                } else {
                    (p / 2 + 1).min(n - 1)
                },
            )
        };
        let (xa, xb) = near(x, chw);
        let (ya, yb) = near(y, chh);
        let s = |cx: usize, cy: usize| i32::from(plane.get(cy * cs + cx).copied().unwrap_or(0));
        (9 * s(xa, ya) + 3 * s(xb, ya) + 3 * s(xa, yb) + s(xb, yb) + 8) >> 4
    };
    let hi = |v: i32, c: i32| (v * c) >> 8;
    let clip = |v: i32| (v >> 6).clamp(0, 255) as u8;
    let mut rgba = Vec::with_capacity(w * h * 4);
    for y in 0..h {
        for x in 0..w {
            let yy = i32::from(yp.get(y * ys + x).copied().unwrap_or(0));
            let (u, v) = (chroma(&up, x, y), chroma(&vp, x, y));
            rgba.extend_from_slice(&[
                clip(hi(yy, 19077) + hi(v, 26149) - 14234),
                clip(hi(yy, 19077) - hi(u, 6419) - hi(v, 13320) + 8708),
                clip(hi(yy, 19077) + hi(u, 33050) - 17685),
                255,
            ]);
        }
    }
    Some((w, h, rgba))
}

/// Loop filter settings of one macroblock (RFC 6386 §15, libwebp dsp).
struct Filter {
    simple: bool,
    il: i32,
    hev: i32,
}

impl Filter {
    /// Filters `len` pixels across an edge at `at`: `step` crosses the
    /// edge, `along` follows it; `mb` for macroblock edges.
    #[allow(clippy::too_many_arguments)]
    fn edges(
        &self,
        px: &mut [u8],
        at: usize,
        step: usize,
        along: usize,
        len: usize,
        thresh2: i32,
        mb: bool,
    ) {
        for n in 0..len {
            self.filter(px, at + n * along, step, thresh2, mb);
        }
    }

    fn filter(&self, px: &mut [u8], at: usize, step: usize, thresh2: i32, mb: bool) {
        let Some(base) = at.checked_sub(4 * step) else {
            return;
        };
        let idx = |k: usize| base + k * step;
        let mut v = [0i32; 8];
        for (k, s) in v.iter_mut().enumerate() {
            let Some(&p) = px.get(idx(k)) else {
                return;
            };
            *s = i32::from(p);
        }
        let [p3, p2, p1, p0, q0, q1, q2, q3] = v;
        if 4 * (p0 - q0).abs() + (p1 - q1).abs() > thresh2 {
            return;
        }
        let s1 = |x: i32| x.clamp(-128, 127);
        let s2 = |x: i32| x.clamp(-16, 15);
        let mut out = v;
        let hev = (p1 - p0).abs() > self.hev || (q1 - q0).abs() > self.hev;
        if self.simple || {
            let il = self.il;
            let flat = [p3 - p2, p2 - p1, p1 - p0, q3 - q2, q2 - q1, q1 - q0];
            if flat.iter().any(|d| d.abs() > il) {
                return;
            }
            hev
        } {
            let a = 3 * (q0 - p0) + s1(p1 - q1);
            out[3] = p0 + s2((a + 3) >> 3);
            out[4] = q0 - s2((a + 4) >> 3);
        } else if mb {
            let a = s1(3 * (q0 - p0) + s1(p1 - q1));
            let (a1, a2, a3) = ((27 * a + 63) >> 7, (18 * a + 63) >> 7, (9 * a + 63) >> 7);
            out[1] = p2 + a3;
            out[2] = p1 + a2;
            out[3] = p0 + a1;
            out[4] = q0 - a1;
            out[5] = q1 - a2;
            out[6] = q2 - a3;
        } else {
            let a = 3 * (q0 - p0);
            let (a1, a2) = (s2((a + 4) >> 3), s2((a + 3) >> 3));
            let a3 = (a1 + 1) >> 1;
            out[2] = p1 + a3;
            out[3] = p0 + a2;
            out[4] = q0 - a1;
            out[5] = q1 - a3;
        }
        for (k, &o) in out.iter().enumerate() {
            if let Some(p) = px.get_mut(idx(k)) {
                *p = o.clamp(0, 255) as u8;
            }
        }
    }
}

const B_MODE_PROBA: [[[u8; 9]; 10]; 10] = [
    [
        [231, 120, 48, 89, 115, 113, 120, 152, 112],
        [152, 179, 64, 126, 170, 118, 46, 70, 95],
        [175, 69, 143, 80, 85, 82, 72, 155, 103],
        [56, 58, 10, 171, 218, 189, 17, 13, 152],
        [114, 26, 17, 163, 44, 195, 21, 10, 173],
        [121, 24, 80, 195, 26, 62, 44, 64, 85],
        [144, 71, 10, 38, 171, 213, 144, 34, 26],
        [170, 46, 55, 19, 136, 160, 33, 206, 71],
        [63, 20, 8, 114, 114, 208, 12, 9, 226],
        [81, 40, 11, 96, 182, 84, 29, 16, 36],
    ],
    [
        [134, 183, 89, 137, 98, 101, 106, 165, 148],
        [72, 187, 100, 130, 157, 111, 32, 75, 80],
        [66, 102, 167, 99, 74, 62, 40, 234, 128],
        [41, 53, 9, 178, 241, 141, 26, 8, 107],
        [74, 43, 26, 146, 73, 166, 49, 23, 157],
        [65, 38, 105, 160, 51, 52, 31, 115, 128],
        [104, 79, 12, 27, 217, 255, 87, 17, 7],
        [87, 68, 71, 44, 114, 51, 15, 186, 23],
        [47, 41, 14, 110, 182, 183, 21, 17, 194],
        [66, 45, 25, 102, 197, 189, 23, 18, 22],
    ],
    [
        [88, 88, 147, 150, 42, 46, 45, 196, 205],
        [43, 97, 183, 117, 85, 38, 35, 179, 61],
        [39, 53, 200, 87, 26, 21, 43, 232, 171],
        [56, 34, 51, 104, 114, 102, 29, 93, 77],
        [39, 28, 85, 171, 58, 165, 90, 98, 64],
        [34, 22, 116, 206, 23, 34, 43, 166, 73],
        [107, 54, 32, 26, 51, 1, 81, 43, 31],
        [68, 25, 106, 22, 64, 171, 36, 225, 114],
        [34, 19, 21, 102, 132, 188, 16, 76, 124],
        [62, 18, 78, 95, 85, 57, 50, 48, 51],
    ],
    [
        [193, 101, 35, 159, 215, 111, 89, 46, 111],
        [60, 148, 31, 172, 219, 228, 21, 18, 111],
        [112, 113, 77, 85, 179, 255, 38, 120, 114],
        [40, 42, 1, 196, 245, 209, 10, 25, 109],
        [88, 43, 29, 140, 166, 213, 37, 43, 154],
        [61, 63, 30, 155, 67, 45, 68, 1, 209],
        [100, 80, 8, 43, 154, 1, 51, 26, 71],
        [142, 78, 78, 16, 255, 128, 34, 197, 171],
        [41, 40, 5, 102, 211, 183, 4, 1, 221],
        [51, 50, 17, 168, 209, 192, 23, 25, 82],
    ],
    [
        [138, 31, 36, 171, 27, 166, 38, 44, 229],
        [67, 87, 58, 169, 82, 115, 26, 59, 179],
        [63, 59, 90, 180, 59, 166, 93, 73, 154],
        [40, 40, 21, 116, 143, 209, 34, 39, 175],
        [47, 15, 16, 183, 34, 223, 49, 45, 183],
        [46, 17, 33, 183, 6, 98, 15, 32, 183],
        [57, 46, 22, 24, 128, 1, 54, 17, 37],
        [65, 32, 73, 115, 28, 128, 23, 128, 205],
        [40, 3, 9, 115, 51, 192, 18, 6, 223],
        [87, 37, 9, 115, 59, 77, 64, 21, 47],
    ],
    [
        [104, 55, 44, 218, 9, 54, 53, 130, 226],
        [64, 90, 70, 205, 40, 41, 23, 26, 57],
        [54, 57, 112, 184, 5, 41, 38, 166, 213],
        [30, 34, 26, 133, 152, 116, 10, 32, 134],
        [39, 19, 53, 221, 26, 114, 32, 73, 255],
        [31, 9, 65, 234, 2, 15, 1, 118, 73],
        [75, 32, 12, 51, 192, 255, 160, 43, 51],
        [88, 31, 35, 67, 102, 85, 55, 186, 85],
        [56, 21, 23, 111, 59, 205, 45, 37, 192],
        [55, 38, 70, 124, 73, 102, 1, 34, 98],
    ],
    [
        [125, 98, 42, 88, 104, 85, 117, 175, 82],
        [95, 84, 53, 89, 128, 100, 113, 101, 45],
        [75, 79, 123, 47, 51, 128, 81, 171, 1],
        [57, 17, 5, 71, 102, 57, 53, 41, 49],
        [38, 33, 13, 121, 57, 73, 26, 1, 85],
        [41, 10, 67, 138, 77, 110, 90, 47, 114],
        [115, 21, 2, 10, 102, 255, 166, 23, 6],
        [101, 29, 16, 10, 85, 128, 101, 196, 26],
        [57, 18, 10, 102, 102, 213, 34, 20, 43],
        [117, 20, 15, 36, 163, 128, 68, 1, 26],
    ],
    [
        [102, 61, 71, 37, 34, 53, 31, 243, 192],
        [69, 60, 71, 38, 73, 119, 28, 222, 37],
        [68, 45, 128, 34, 1, 47, 11, 245, 171],
        [62, 17, 19, 70, 146, 85, 55, 62, 70],
        [37, 43, 37, 154, 100, 163, 85, 160, 1],
        [63, 9, 92, 136, 28, 64, 32, 201, 85],
        [75, 15, 9, 9, 64, 255, 184, 119, 16],
        [86, 6, 28, 5, 64, 255, 25, 248, 1],
        [56, 8, 17, 132, 137, 255, 55, 116, 128],
        [58, 15, 20, 82, 135, 57, 26, 121, 40],
    ],
    [
        [164, 50, 31, 137, 154, 133, 25, 35, 218],
        [51, 103, 44, 131, 131, 123, 31, 6, 158],
        [86, 40, 64, 135, 148, 224, 45, 183, 128],
        [22, 26, 17, 131, 240, 154, 14, 1, 209],
        [45, 16, 21, 91, 64, 222, 7, 1, 197],
        [56, 21, 39, 155, 60, 138, 23, 102, 213],
        [83, 12, 13, 54, 192, 255, 68, 47, 28],
        [85, 26, 85, 85, 128, 128, 32, 146, 171],
        [18, 11, 7, 63, 144, 171, 4, 4, 246],
        [35, 27, 10, 146, 174, 171, 12, 26, 128],
    ],
    [
        [190, 80, 35, 99, 180, 80, 126, 54, 45],
        [85, 126, 47, 87, 176, 51, 41, 20, 32],
        [101, 75, 128, 139, 118, 146, 116, 128, 85],
        [56, 41, 15, 176, 236, 85, 37, 9, 62],
        [71, 30, 17, 119, 118, 255, 17, 18, 138],
        [101, 38, 60, 138, 55, 70, 43, 26, 142],
        [146, 36, 19, 30, 171, 255, 97, 27, 20],
        [138, 45, 61, 62, 219, 1, 81, 188, 64],
        [32, 41, 20, 117, 151, 142, 20, 21, 163],
        [112, 19, 12, 61, 195, 128, 48, 4, 24],
    ],
];

const COEF_PROBA: [[[[u8; 11]; 3]; 8]; 4] = [
    [
        [
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
        [
            [253, 136, 254, 255, 228, 219, 128, 128, 128, 128, 128],
            [189, 129, 242, 255, 227, 213, 255, 219, 128, 128, 128],
            [106, 126, 227, 252, 214, 209, 255, 255, 128, 128, 128],
        ],
        [
            [1, 98, 248, 255, 236, 226, 255, 255, 128, 128, 128],
            [181, 133, 238, 254, 221, 234, 255, 154, 128, 128, 128],
            [78, 134, 202, 247, 198, 180, 255, 219, 128, 128, 128],
        ],
        [
            [1, 185, 249, 255, 243, 255, 128, 128, 128, 128, 128],
            [184, 150, 247, 255, 236, 224, 128, 128, 128, 128, 128],
            [77, 110, 216, 255, 236, 230, 128, 128, 128, 128, 128],
        ],
        [
            [1, 101, 251, 255, 241, 255, 128, 128, 128, 128, 128],
            [170, 139, 241, 252, 236, 209, 255, 255, 128, 128, 128],
            [37, 116, 196, 243, 228, 255, 255, 255, 128, 128, 128],
        ],
        [
            [1, 204, 254, 255, 245, 255, 128, 128, 128, 128, 128],
            [207, 160, 250, 255, 238, 128, 128, 128, 128, 128, 128],
            [102, 103, 231, 255, 211, 171, 128, 128, 128, 128, 128],
        ],
        [
            [1, 152, 252, 255, 240, 255, 128, 128, 128, 128, 128],
            [177, 135, 243, 255, 234, 225, 128, 128, 128, 128, 128],
            [80, 129, 211, 255, 194, 224, 128, 128, 128, 128, 128],
        ],
        [
            [1, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [246, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [255, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
    ],
    [
        [
            [198, 35, 237, 223, 193, 187, 162, 160, 145, 155, 62],
            [131, 45, 198, 221, 172, 176, 220, 157, 252, 221, 1],
            [68, 47, 146, 208, 149, 167, 221, 162, 255, 223, 128],
        ],
        [
            [1, 149, 241, 255, 221, 224, 255, 255, 128, 128, 128],
            [184, 141, 234, 253, 222, 220, 255, 199, 128, 128, 128],
            [81, 99, 181, 242, 176, 190, 249, 202, 255, 255, 128],
        ],
        [
            [1, 129, 232, 253, 214, 197, 242, 196, 255, 255, 128],
            [99, 121, 210, 250, 201, 198, 255, 202, 128, 128, 128],
            [23, 91, 163, 242, 170, 187, 247, 210, 255, 255, 128],
        ],
        [
            [1, 200, 246, 255, 234, 255, 128, 128, 128, 128, 128],
            [109, 178, 241, 255, 231, 245, 255, 255, 128, 128, 128],
            [44, 130, 201, 253, 205, 192, 255, 255, 128, 128, 128],
        ],
        [
            [1, 132, 239, 251, 219, 209, 255, 165, 128, 128, 128],
            [94, 136, 225, 251, 218, 190, 255, 255, 128, 128, 128],
            [22, 100, 174, 245, 186, 161, 255, 199, 128, 128, 128],
        ],
        [
            [1, 182, 249, 255, 232, 235, 128, 128, 128, 128, 128],
            [124, 143, 241, 255, 227, 234, 128, 128, 128, 128, 128],
            [35, 77, 181, 251, 193, 211, 255, 205, 128, 128, 128],
        ],
        [
            [1, 157, 247, 255, 236, 231, 255, 255, 128, 128, 128],
            [121, 141, 235, 255, 225, 227, 255, 255, 128, 128, 128],
            [45, 99, 188, 251, 195, 217, 255, 224, 128, 128, 128],
        ],
        [
            [1, 1, 251, 255, 213, 255, 128, 128, 128, 128, 128],
            [203, 1, 248, 255, 255, 128, 128, 128, 128, 128, 128],
            [137, 1, 177, 255, 224, 255, 128, 128, 128, 128, 128],
        ],
    ],
    [
        [
            [253, 9, 248, 251, 207, 208, 255, 192, 128, 128, 128],
            [175, 13, 224, 243, 193, 185, 249, 198, 255, 255, 128],
            [73, 17, 171, 221, 161, 179, 236, 167, 255, 234, 128],
        ],
        [
            [1, 95, 247, 253, 212, 183, 255, 255, 128, 128, 128],
            [239, 90, 244, 250, 211, 209, 255, 255, 128, 128, 128],
            [155, 77, 195, 248, 188, 195, 255, 255, 128, 128, 128],
        ],
        [
            [1, 24, 239, 251, 218, 219, 255, 205, 128, 128, 128],
            [201, 51, 219, 255, 196, 186, 128, 128, 128, 128, 128],
            [69, 46, 190, 239, 201, 218, 255, 228, 128, 128, 128],
        ],
        [
            [1, 191, 251, 255, 255, 128, 128, 128, 128, 128, 128],
            [223, 165, 249, 255, 213, 255, 128, 128, 128, 128, 128],
            [141, 124, 248, 255, 255, 128, 128, 128, 128, 128, 128],
        ],
        [
            [1, 16, 248, 255, 255, 128, 128, 128, 128, 128, 128],
            [190, 36, 230, 255, 236, 255, 128, 128, 128, 128, 128],
            [149, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
        [
            [1, 226, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [247, 192, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [240, 128, 255, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
        [
            [1, 134, 252, 255, 255, 128, 128, 128, 128, 128, 128],
            [213, 62, 250, 255, 255, 128, 128, 128, 128, 128, 128],
            [55, 93, 255, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
        [
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
            [128, 128, 128, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
    ],
    [
        [
            [202, 24, 213, 235, 186, 191, 220, 160, 240, 175, 255],
            [126, 38, 182, 232, 169, 184, 228, 174, 255, 187, 128],
            [61, 46, 138, 219, 151, 178, 240, 170, 255, 216, 128],
        ],
        [
            [1, 112, 230, 250, 199, 191, 247, 159, 255, 255, 128],
            [166, 109, 228, 252, 211, 215, 255, 174, 128, 128, 128],
            [39, 77, 162, 232, 172, 180, 245, 178, 255, 255, 128],
        ],
        [
            [1, 52, 220, 246, 198, 199, 249, 220, 255, 255, 128],
            [124, 74, 191, 243, 183, 193, 250, 221, 255, 255, 128],
            [24, 71, 130, 219, 154, 170, 243, 182, 255, 255, 128],
        ],
        [
            [1, 182, 225, 249, 219, 240, 255, 224, 128, 128, 128],
            [149, 150, 226, 252, 216, 205, 255, 171, 128, 128, 128],
            [28, 108, 170, 242, 183, 194, 254, 223, 255, 255, 128],
        ],
        [
            [1, 81, 230, 252, 204, 203, 255, 192, 128, 128, 128],
            [123, 102, 209, 247, 188, 196, 255, 233, 128, 128, 128],
            [20, 95, 153, 243, 164, 173, 255, 203, 128, 128, 128],
        ],
        [
            [1, 222, 248, 255, 216, 213, 128, 128, 128, 128, 128],
            [168, 175, 246, 252, 235, 205, 255, 255, 128, 128, 128],
            [47, 116, 215, 255, 211, 212, 255, 255, 128, 128, 128],
        ],
        [
            [1, 121, 236, 253, 212, 214, 255, 255, 128, 128, 128],
            [141, 84, 213, 252, 201, 202, 255, 219, 128, 128, 128],
            [42, 80, 160, 240, 162, 185, 255, 205, 128, 128, 128],
        ],
        [
            [1, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [244, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
            [238, 1, 255, 128, 128, 128, 128, 128, 128, 128, 128],
        ],
    ],
];

const COEF_UPDATE_PROBA: [[[[u8; 11]; 3]; 8]; 4] = [
    [
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [176, 246, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [223, 241, 252, 255, 255, 255, 255, 255, 255, 255, 255],
            [249, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 244, 252, 255, 255, 255, 255, 255, 255, 255, 255],
            [234, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 246, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [239, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 248, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [251, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [251, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 253, 255, 254, 255, 255, 255, 255, 255, 255],
            [250, 255, 254, 255, 254, 255, 255, 255, 255, 255, 255],
            [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
    ],
    [
        [
            [217, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [225, 252, 241, 253, 255, 255, 254, 255, 255, 255, 255],
            [234, 250, 241, 250, 253, 255, 253, 254, 255, 255, 255],
        ],
        [
            [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [223, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [238, 253, 254, 254, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 248, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [249, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 253, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [247, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [252, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [253, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [250, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
    ],
    [
        [
            [186, 251, 250, 255, 255, 255, 255, 255, 255, 255, 255],
            [234, 251, 244, 254, 255, 255, 255, 255, 255, 255, 255],
            [251, 251, 243, 253, 254, 255, 254, 255, 255, 255, 255],
        ],
        [
            [255, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [236, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [251, 253, 253, 254, 254, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 254, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
    ],
    [
        [
            [248, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [250, 254, 252, 254, 255, 255, 255, 255, 255, 255, 255],
            [248, 254, 249, 253, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [246, 253, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [252, 254, 251, 254, 254, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 254, 252, 255, 255, 255, 255, 255, 255, 255, 255],
            [248, 254, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [253, 255, 254, 254, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 251, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [245, 251, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [253, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 251, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [252, 253, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 254, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 252, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [249, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 254, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 253, 255, 255, 255, 255, 255, 255, 255, 255],
            [250, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
        [
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [254, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
            [255, 255, 255, 255, 255, 255, 255, 255, 255, 255, 255],
        ],
    ],
];

const DC_TABLE: [u16; 128] = [
    4, 5, 6, 7, 8, 9, 10, 10, 11, 12, 13, 14, 15, 16, 17, 17, 18, 19, 20, 20, 21, 21, 22, 22, 23,
    23, 24, 25, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 36, 37, 37, 38, 39, 40, 41, 42, 43, 44,
    45, 46, 46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63, 64, 65, 66, 67,
    68, 69, 70, 71, 72, 73, 74, 75, 76, 76, 77, 78, 79, 80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 91,
    93, 95, 96, 98, 100, 101, 102, 104, 106, 108, 110, 112, 114, 116, 118, 122, 124, 126, 128, 130,
    132, 134, 136, 138, 140, 143, 145, 148, 151, 154, 157,
];

const AC_TABLE: [u16; 128] = [
    4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28,
    29, 30, 31, 32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52,
    53, 54, 55, 56, 57, 58, 60, 62, 64, 66, 68, 70, 72, 74, 76, 78, 80, 82, 84, 86, 88, 90, 92, 94,
    96, 98, 100, 102, 104, 106, 108, 110, 112, 114, 116, 119, 122, 125, 128, 131, 134, 137, 140,
    143, 146, 149, 152, 155, 158, 161, 164, 167, 170, 173, 177, 181, 185, 189, 193, 197, 201, 205,
    209, 213, 217, 221, 225, 229, 234, 239, 245, 249, 254, 259, 264, 269, 274, 279, 284,
];

/// LZ77 distance codes 1 to 120 as (y << 4) | (8 - x) offsets (RFC 9649 §4.2.2).
const CODE_TO_PLANE: [u8; 120] = [
    0x18, 0x07, 0x17, 0x19, 0x28, 0x06, 0x27, 0x29, 0x16, 0x1a, 0x26, 0x2a, 0x38, 0x05, 0x37, 0x39,
    0x15, 0x1b, 0x36, 0x3a, 0x25, 0x2b, 0x48, 0x04, 0x47, 0x49, 0x14, 0x1c, 0x35, 0x3b, 0x46, 0x4a,
    0x24, 0x2c, 0x58, 0x45, 0x4b, 0x34, 0x3c, 0x03, 0x57, 0x59, 0x13, 0x1d, 0x56, 0x5a, 0x23, 0x2d,
    0x44, 0x4c, 0x55, 0x5b, 0x33, 0x3d, 0x68, 0x02, 0x67, 0x69, 0x12, 0x1e, 0x66, 0x6a, 0x22, 0x2e,
    0x54, 0x5c, 0x43, 0x4d, 0x65, 0x6b, 0x32, 0x3e, 0x78, 0x01, 0x77, 0x79, 0x53, 0x5d, 0x11, 0x1f,
    0x64, 0x6c, 0x42, 0x4e, 0x76, 0x7a, 0x21, 0x2f, 0x75, 0x7b, 0x31, 0x3f, 0x63, 0x6d, 0x52, 0x5e,
    0x00, 0x74, 0x7c, 0x41, 0x4f, 0x10, 0x20, 0x62, 0x6e, 0x30, 0x73, 0x7d, 0x51, 0x5f, 0x40, 0x72,
    0x7e, 0x61, 0x6f, 0x50, 0x71, 0x7f, 0x60, 0x70,
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes every .webp in `$WEBP_DIR` to a .rgba file beside it, for
    /// comparison with a reference decoder.
    #[test]
    fn matches_libwebp() {
        for (name, w, h) in [
            ("lossless", 40, 30),
            ("lossy", 37, 23),
            ("lossy-alpha", 30, 20),
        ] {
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/images/");
            let file = std::fs::read(format!("{dir}{name}.webp")).unwrap();
            let expected = std::fs::read(format!("{dir}{name}.rgba")).unwrap();
            assert_eq!(rgba(&file), Some((w, h, expected)), "{name}");
            let img = crate::image::decode(&file).unwrap();
            assert_eq!(img.smask.is_some(), name != "lossy", "{name}");
            // Truncated files decode to nothing, without panicking.
            for cut in [0, 12, 20, 30, file.len() / 2] {
                let _ = rgba(file.get(..cut).unwrap());
            }
        }
        assert_eq!(plane_distance(10, 1), 10);
        assert_eq!(plane_distance(10, 121), 1);
        assert_eq!(add_pixels(0xff01_80ff, 0x0101_8001), 0x0002_0000);
    }

    /// Mutates the .webp files in `$WEBP_DIR` and decodes them: none may panic.
    #[test]
    #[ignore]
    fn fuzz() {
        let dir = std::env::var("WEBP_DIR").unwrap();
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if !path.extension().is_some_and(|x| x == "webp") {
                continue;
            }
            let orig = std::fs::read(&path).unwrap();
            for round in 0..300 {
                let mut b = orig.clone();
                if round % 10 == 0 {
                    b.truncate(next() as usize % b.len());
                }
                for _ in 0..1 + next() % 8 {
                    let i = 12 + next() as usize % (b.len().max(13) - 12);
                    if let Some(x) = b.get_mut(i) {
                        *x = next() as u8;
                    }
                }
                let _ = rgba(&b);
            }
        }
    }

    #[test]
    #[ignore]
    fn dump() {
        let dir = std::env::var("WEBP_DIR").unwrap();
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            if path.extension().is_some_and(|x| x == "webp") {
                let out = rgba(&std::fs::read(&path).unwrap());
                let bytes = out.map(|(w, h, px)| {
                    [
                        &(w as u32).to_le_bytes()[..],
                        &(h as u32).to_le_bytes(),
                        &px,
                    ]
                    .concat()
                });
                std::fs::write(path.with_extension("rgba"), bytes.unwrap_or_default()).unwrap();
            }
        }
    }
}

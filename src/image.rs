//! JPEG, PNG, GIF (and through other modules WebP and SVG) to PDF image XObjects (ISO 32000-1 §8.9).
//!
//! JPEG data and opaque PNG data go into the PDF unchanged: DCTDecode, and
//! FlateDecode with the PNG predictor. PNGs with alpha are decoded, to
//! split the alpha channel into a soft mask; interlaced ones are decoded to
//! be stored in row order. GIF is decoded to an indexed image.

use miniz_oxide::deflate::compress_to_vec_zlib;
use miniz_oxide::inflate::decompress_to_vec_zlib_with_limit;

pub struct Image {
    /// Pixels.
    pub width: u32,
    pub height: u32,
    /// Image dictionary entries other than Type, Subtype, Width, Height and Length.
    pub dict: String,
    /// Stream data, encoded as `dict` says.
    pub data: Vec<u8>,
    /// Soft mask: dictionary entries and data, like `dict` and `data`.
    pub smask: Option<(String, Vec<u8>)>,
    /// A form XObject drawing the unit square (an SVG), not a raster.
    pub form: bool,
}

/// Decoded images larger than this are rejected.
const MAX_BYTES: usize = 256 << 20;

pub fn decode(bytes: &[u8]) -> Option<Image> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        jpeg(bytes)
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        png(bytes)
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        gif(bytes)
    } else if bytes.get(8..12) == Some(b"WEBP") {
        crate::webp::decode(bytes)
    } else if crate::svg::sniff(bytes) {
        crate::svg::from_bytes(bytes)
    } else {
        None
    }
}

fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_be_bytes(
        b.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn jpeg(b: &[u8]) -> Option<Image> {
    let mut i = 2;
    let mut adobe = false;
    loop {
        if *b.get(i)? != 0xFF {
            return None;
        }
        let marker = *b.get(i + 1)?;
        i += 2;
        // Fill bytes and markers without a length.
        if marker == 0xFF {
            i -= 1;
            continue;
        }
        if marker == 0x01 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        let len = usize::from(u16_at(b, i)?);
        let seg = b.get(i.checked_add(2)?..i.checked_add(len)?)?;
        match marker {
            0xEE if seg.starts_with(b"Adobe") => adobe = true,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                let bits = *seg.first()?;
                let height = u16_at(seg, 1)?;
                let width = u16_at(seg, 3)?;
                let (cs, decode) = match seg.get(5)? {
                    1 => ("/DeviceGray", ""),
                    3 => ("/DeviceRGB", ""),
                    // Adobe writes CMYK JPEGs inverted.
                    4 if adobe => ("/DeviceCMYK", " /Decode [1 0 1 0 1 0 1 0]"),
                    4 => ("/DeviceCMYK", ""),
                    _ => return None,
                };
                if width == 0 || height == 0 {
                    return None;
                }
                return Some(Image {
                    width: width.into(),
                    height: height.into(),
                    dict: format!(
                        "/ColorSpace {cs} /BitsPerComponent {bits} /Filter /DCTDecode{decode}"
                    ),
                    data: b.to_vec(),
                    form: false,
                    smask: None,
                });
            }
            // Scan data or the end before a frame header.
            0xDA | 0xD9 => return None,
            _ => {}
        }
        i = i.checked_add(len)?;
    }
}

fn png(b: &[u8]) -> Option<Image> {
    let mut i = 8;
    let (mut ihdr, mut plte, mut trns, mut idat) = (None, None, None, Vec::new());
    while let Some(len) = u32_at(b, i) {
        let len = usize::try_from(len).ok()?;
        let start = i.checked_add(8)?;
        let data = b.get(start..start.checked_add(len)?)?;
        match b.get(i + 4..start)? {
            b"IHDR" => ihdr = Some(data),
            b"PLTE" => plte = Some(data),
            b"tRNS" => trns = Some(data),
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        i = start.checked_add(len)?.checked_add(4)?;
    }
    let h = ihdr?;
    let (width, height) = (u32_at(h, 0)?, u32_at(h, 4)?);
    let [depth, color, _, _, interlace] = *h.get(8..13)? else {
        return None;
    };
    if width == 0 || height == 0 || interlace > 1 {
        return None;
    }
    let channels: usize = match (color, depth) {
        (0, 1 | 2 | 4 | 8 | 16) => 1,
        (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return None,
    };
    let cs = match color {
        0 | 4 => "/DeviceGray".to_string(),
        2 | 6 => "/DeviceRGB".to_string(),
        _ => {
            let plte = plte.filter(|p| !p.is_empty() && p.len() % 3 == 0 && p.len() <= 768)?;
            let hex: String = plte.iter().map(|b| format!("{b:02X}")).collect();
            format!("[/Indexed /DeviceRGB {} <{hex}>]", plte.len() / 3 - 1)
        }
    };
    let (w, rows) = (usize::try_from(width).ok()?, usize::try_from(height).ok()?);
    let bits = channels * usize::from(depth);
    let stride = w.checked_mul(bits)?.div_ceil(8);
    // Interlaced: decoded, its pixels put in row order.
    let interlaced = if interlace == 1 {
        if stride.checked_add(1)?.checked_mul(rows)? > MAX_BYTES {
            return None;
        }
        let raw = decompress_to_vec_zlib_with_limit(&idat, MAX_BYTES).ok()?;
        Some(adam7(&raw, w, rows, bits)?)
    } else {
        None
    };
    // tRNS: a color key for gray and RGB, alpha per palette entry (PNG §11.3.2.1).
    let mut mask = String::new();
    let mut smask = None;
    match (color, trns) {
        (0 | 2, Some(t)) => {
            let max = (1u32 << depth) - 1;
            let keys: Option<Vec<u32>> = (0..channels)
                .map(|c| Some(u32::from(u16_at(t, 2 * c)?) & max))
                .collect();
            if let Some(keys) = keys {
                let pairs: Vec<String> = keys.iter().map(|k| format!("{k} {k}")).collect();
                mask = format!(" /Mask [{}]", pairs.join(" "));
            }
        }
        (3, Some(t)) if t.iter().any(|&a| a != 255) => {
            let pixels = match &interlaced {
                Some(p) => p.clone(),
                None => {
                    let expected = stride.checked_add(1)?.checked_mul(rows)?;
                    if expected > MAX_BYTES {
                        return None;
                    }
                    let raw = decompress_to_vec_zlib_with_limit(&idat, expected).ok()?;
                    unfilter(&raw, stride, 1, rows)?
                }
            };
            let d = usize::from(depth);
            let index_mask = (1u16 << d) - 1;
            let mut alpha = Vec::with_capacity(w * rows);
            for row in pixels.chunks(stride.max(1)).take(rows) {
                for x in 0..w {
                    let byte = u16::from(row.get(x * d / 8).copied().unwrap_or(0));
                    let index = (byte >> (8 - d - (x * d) % 8)) & index_mask;
                    alpha.push(t.get(usize::from(index)).copied().unwrap_or(255));
                }
            }
            smask = Some((
                "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".to_owned(),
                compress_to_vec_zlib(&alpha, 6),
            ));
        }
        _ => {}
    }
    if color != 4 && color != 6 {
        let data = match &interlaced {
            Some(pixels) => {
                let mut raw = Vec::with_capacity(pixels.len() + rows);
                for row in pixels.chunks(stride.max(1)) {
                    raw.push(0);
                    raw.extend_from_slice(row);
                }
                compress_to_vec_zlib(&raw, 6)
            }
            None => idat,
        };
        return Some(Image {
            width,
            height,
            dict: format!(
                "/ColorSpace {cs} /BitsPerComponent {depth} /Filter /FlateDecode \
                 /DecodeParms << /Predictor 15 /Colors {channels} /BitsPerComponent {depth} /Columns {width} >>{mask}"
            ),
            data,
            form: false,
            smask,
        });
    }

    let sample = usize::from(depth / 8);
    let bpp = channels * sample;
    let pixels = match interlaced {
        Some(p) => p,
        None => {
            let expected = stride.checked_add(1)?.checked_mul(rows)?;
            if expected > MAX_BYTES {
                return None;
            }
            let raw = decompress_to_vec_zlib_with_limit(&idat, expected).ok()?;
            unfilter(&raw, stride, bpp, rows)?
        }
    };
    let color_bytes = bpp - sample;
    let (mut rgb, mut alpha) = (
        Vec::with_capacity(pixels.len()),
        Vec::with_capacity(pixels.len() / channels),
    );
    for px in pixels.chunks_exact(bpp) {
        let (c, a) = px.split_at(color_bytes);
        rgb.extend_from_slice(c);
        alpha.extend_from_slice(a);
    }
    Some(Image {
        width,
        height,
        dict: format!("/ColorSpace {cs} /BitsPerComponent {depth} /Filter /FlateDecode"),
        data: compress_to_vec_zlib(&rgb, 6),
        form: false,
        smask: Some((
            format!("/ColorSpace /DeviceGray /BitsPerComponent {depth} /Filter /FlateDecode"),
            compress_to_vec_zlib(&alpha, 6),
        )),
    })
}

/// Reverses PNG row filters (PNG spec §9).
fn unfilter(raw: &[u8], stride: usize, bpp: usize, rows: usize) -> Option<Vec<u8>> {
    let mut out = vec![0u8; stride.checked_mul(rows)?];
    let mut filtered = raw.chunks_exact(stride + 1);
    for r in 0..rows {
        let (&filter, src) = filtered.next()?.split_first()?;
        let (done, rest) = out.split_at_mut(r * stride);
        let prev = done
            .get(done.len().saturating_sub(stride)..)
            .filter(|_| r > 0);
        let row = rest.get_mut(..stride)?;
        for x in 0..stride {
            let a = if x >= bpp { row[x - bpp] } else { 0 };
            let b = prev.map_or(0, |p| p[x]);
            let c = if x >= bpp {
                prev.map_or(0, |p| p[x - bpp])
            } else {
                0
            };
            let v = src[x];
            row[x] = match filter {
                0 => v,
                1 => v.wrapping_add(a),
                2 => v.wrapping_add(b),
                3 => v.wrapping_add(((u16::from(a) + u16::from(b)) / 2) as u8),
                4 => v.wrapping_add(paeth(a, b, c)),
                _ => return None,
            };
        }
    }
    Some(out)
}

/// Pixels of an Adam7-interlaced PNG in row order, `bits` per pixel (PNG §8.2).
fn adam7(raw: &[u8], width: usize, height: usize, bits: usize) -> Option<Vec<u8>> {
    const PASSES: [(usize, usize, usize, usize); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let stride = width.checked_mul(bits)?.div_ceil(8);
    let mut out = vec![0u8; stride.checked_mul(height)?];
    let bytes = bits / 8;
    let mut at = 0usize;
    for (x0, y0, dx, dy) in PASSES {
        let (pw, ph) = (
            width.saturating_sub(x0).div_ceil(dx),
            height.saturating_sub(y0).div_ceil(dy),
        );
        if pw == 0 || ph == 0 {
            continue;
        }
        let ps = pw.checked_mul(bits)?.div_ceil(8);
        let len = ps.checked_add(1)?.checked_mul(ph)?;
        let pass = unfilter(raw.get(at..at.checked_add(len)?)?, ps, bytes.max(1), ph)?;
        at += len;
        for py in 0..ph {
            let (y, src_row) = (y0 + py * dy, py * ps);
            for px in 0..pw {
                let x = x0 + px * dx;
                if bytes > 0 {
                    let (s, d) = (src_row + px * bytes, y * stride + x * bytes);
                    out.get_mut(d..d + bytes)?
                        .copy_from_slice(pass.get(s..s + bytes)?);
                } else {
                    // Samples under 8 bits, packed from the high bit.
                    let (sb, db) = (px * bits, x * bits);
                    let mask = (1u8 << bits) - 1;
                    let v = (pass.get(src_row + sb / 8)? >> (8 - bits - sb % 8)) & mask;
                    *out.get_mut(y * stride + db / 8)? |= v << (8 - bits - db % 8);
                }
            }
        }
    }
    Some(out)
}

/// Most GIF pixels decoded.
const MAX_GIF_PIXELS: usize = 64 << 20;

/// The first frame of a GIF on its logical screen, as an indexed image;
/// pixels outside the frame and of the transparent index go in a soft mask.
/// ponytail: later frames of animations are not drawn
fn gif(b: &[u8]) -> Option<Image> {
    let le = |i: usize| Some(u16::from_le_bytes([*b.get(i)?, *b.get(i + 1)?]));
    let (sw, sh, flags) = (usize::from(le(6)?), usize::from(le(8)?), *b.get(10)?);
    let mut i = 13;
    let table = |i: usize, flags: u8| -> Option<(&[u8], usize)> {
        let len = 3 * (2usize << (flags & 7));
        Some((b.get(i..i + len)?, len))
    };
    let mut palette: &[u8] = &[];
    if flags & 0x80 != 0 {
        let (t, len) = table(i, flags)?;
        palette = t;
        i += len;
    }
    let mut transparent = None;
    // Data sub-blocks from `i`: their bytes and where they end.
    let blocks = |mut i: usize| -> Option<(Vec<u8>, usize)> {
        let mut out = Vec::new();
        loop {
            let n = usize::from(*b.get(i)?);
            i += 1;
            if n == 0 {
                return Some((out, i));
            }
            out.extend_from_slice(b.get(i..i + n)?);
            i += n;
        }
    };
    loop {
        match *b.get(i)? {
            0x21 => {
                let label = *b.get(i + 1)?;
                let (data, end) = blocks(i + 2)?;
                // Graphic control extension: the transparent color index.
                if label == 0xF9 && data.len() >= 4 && data.first()? & 1 != 0 {
                    transparent = data.get(3).copied();
                }
                i = end;
            }
            0x2C => break,
            _ => return None,
        }
    }
    let (fx, fy, fw, fh) = (
        usize::from(le(i + 1)?),
        usize::from(le(i + 3)?),
        usize::from(le(i + 5)?),
        usize::from(le(i + 7)?),
    );
    let lflags = *b.get(i + 9)?;
    i += 10;
    if lflags & 0x80 != 0 {
        let (t, len) = table(i, lflags)?;
        palette = t;
        i += len;
    }
    let (sw, sh) = (sw.max(fx + fw), sh.max(fy + fh));
    if sw == 0 || sh == 0 || palette.is_empty() || sw.checked_mul(sh)? > MAX_GIF_PIXELS {
        return None;
    }
    let min_code = *b.get(i)?;
    let (data, _) = blocks(i + 1)?;
    let frame = lzw(&data, min_code, fw.checked_mul(fh)?)?;
    // Interlaced frames store rows 0, 8, 16.., then 4, 12.., then 2, 6.., then 1, 3..
    let order: Vec<usize> = if lflags & 0x40 != 0 {
        [(0, 8), (4, 8), (2, 4), (1, 2)]
            .iter()
            .flat_map(|&(s, d)| (s..fh).step_by(d))
            .collect()
    } else {
        (0..fh).collect()
    };
    let mut pixels = vec![0u8; sw * sh];
    let mut alpha = vec![0u8; sw * sh];
    for (k, &row) in order.iter().enumerate() {
        for x in 0..fw {
            let Some(&v) = frame.get(k * fw + x) else {
                break;
            };
            let at = (fy + row) * sw + fx + x;
            if let (Some(p), Some(a)) = (pixels.get_mut(at), alpha.get_mut(at)) {
                *p = v;
                *a = if Some(v) == transparent { 0 } else { 255 };
            }
        }
    }
    let colors = palette.len() / 3;
    let hex: String = palette.iter().map(|b| format!("{b:02X}")).collect();
    let opaque = alpha.iter().all(|&a| a == 255);
    Some(Image {
        width: u32::try_from(sw).ok()?,
        height: u32::try_from(sh).ok()?,
        dict: format!(
            "/ColorSpace [/Indexed /DeviceRGB {} <{hex}>] /BitsPerComponent 8 /Filter /FlateDecode",
            colors - 1
        ),
        data: compress_to_vec_zlib(&pixels, 6),
        form: false,
        smask: (!opaque).then(|| {
            (
                "/ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".to_owned(),
                compress_to_vec_zlib(&alpha, 6),
            )
        }),
    })
}

/// GIF's variable-length LZW (GIF89a appendix F), at most `limit` indices.
fn lzw(data: &[u8], min_code: u8, limit: usize) -> Option<Vec<u8>> {
    if !(1..=11).contains(&min_code) {
        return None;
    }
    let clear = 1usize << min_code;
    let end = clear + 1;
    // Each code: its prefix code and last byte; roots have no prefix.
    let mut prefix: Vec<(u16, u8)> = (0..clear).map(|c| (u16::MAX, c as u8)).collect();
    prefix.extend([(u16::MAX, 0), (u16::MAX, 0)]);
    let mut width = u32::from(min_code) + 1;
    let (mut acc, mut nbits) = (0u32, 0u32);
    let mut prev: Option<usize> = None;
    let mut out = Vec::with_capacity(limit.min(1 << 20));
    let mut word = Vec::new();
    // The bytes of `code`, first byte first.
    let expand = |code: usize, prefix: &[(u16, u8)], word: &mut Vec<u8>| -> Option<u8> {
        word.clear();
        let mut c = code;
        for _ in 0..4096 {
            let &(p, byte) = prefix.get(c)?;
            word.push(byte);
            if p == u16::MAX {
                word.reverse();
                return word.first().copied();
            }
            c = usize::from(p);
        }
        None
    };
    for &byte in data {
        acc |= u32::from(byte) << nbits;
        nbits += 8;
        while nbits >= width {
            let code = (acc & ((1 << width) - 1)) as usize;
            acc >>= width;
            nbits -= width;
            if code == clear {
                prefix.truncate(clear + 2);
                width = u32::from(min_code) + 1;
                prev = None;
                continue;
            }
            if code == end {
                return Some(out);
            }
            let first = match prev {
                // A code not yet in the table is the previous word and its first byte.
                Some(p) if code == prefix.len() => {
                    let f = expand(p, &prefix, &mut word)?;
                    word.push(f);
                    f
                }
                _ if code < prefix.len() => expand(code, &prefix, &mut word)?,
                _ => return Some(out),
            };
            if let Some(p) = prev
                && prefix.len() < 4096
            {
                prefix.push((u16::try_from(p).ok()?, first));
                if prefix.len() == 1 << width && width < 12 {
                    width += 1;
                }
            }
            out.extend_from_slice(&word);
            if out.len() >= limit {
                out.truncate(limit);
                return Some(out);
            }
            prev = Some(code);
        }
    }
    Some(out)
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (i16::from(a), i16::from(b), i16::from(c));
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Bytes of a base64 `data:` URI.
pub fn data_uri(src: &str) -> Option<Vec<u8>> {
    let rest = src.trim().strip_prefix("data:")?;
    let (meta, payload) = rest.split_once(',')?;
    if !meta.ends_with(";base64") {
        return None;
    }
    let mut out = Vec::with_capacity(payload.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in payload.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            b'=' => break,
            c if c.is_ascii_whitespace() => continue,
            _ => return None,
        };
        acc = (acc << 6 | u32::from(v)) & 0xFF_FFFF;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(kind);
        c.extend_from_slice(data);
        c.extend_from_slice(&[0; 4]);
        c
    }

    /// A PNG with the given color type and filtered rows.
    fn png_file(w: u32, h: u32, color: u8, rows: &[u8]) -> Vec<u8> {
        let mut ihdr = w.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, color, 0, 0, 0]);
        let mut f = b"\x89PNG\r\n\x1a\n".to_vec();
        f.extend(chunk(b"IHDR", &ihdr));
        f.extend(chunk(b"IDAT", &compress_to_vec_zlib(rows, 6)));
        f.extend(chunk(b"IEND", &[]));
        f
    }

    fn inflate(data: &[u8]) -> Vec<u8> {
        miniz_oxide::inflate::decompress_to_vec_zlib(data).unwrap()
    }

    fn fixture(name: &str) -> Image {
        let path = format!(
            "{}/tests/fixtures/images/{name}",
            env!("CARGO_MANIFEST_DIR")
        );
        decode(&std::fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn interlaced_png() {
        let (w, h) = (13usize, 9usize);
        let rgb = |x: usize, y: usize| [(x * 20) as u8, (y * 25) as u8, (x * y * 3) as u8];
        let want: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).flat_map(move |x| rgb(x, y)))
            .collect();
        // Opaque: rows stored with filter 0 for the PNG predictor.
        let img = fixture("interlaced.png");
        let rows: Vec<u8> = inflate(&img.data)
            .chunks(w * 3 + 1)
            .flat_map(|r| r[1..].to_vec())
            .collect();
        assert_eq!(rows, want);
        // Alpha: color and mask split.
        let img = fixture("interlaced-alpha.png");
        assert_eq!(inflate(&img.data), want);
        let alpha: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| (x * y * 7) as u8))
            .collect();
        assert_eq!(inflate(&img.smask.unwrap().1), alpha);
        // 1-bit samples packed from the high bit.
        let img = fixture("interlaced-1bit.png");
        let rows = inflate(&img.data);
        for y in 0..h {
            for x in 0..w {
                let byte = rows[y * 3 + 1 + x / 8];
                assert_eq!(byte >> (7 - x % 8) & 1, ((x + y) % 2) as u8, "{x},{y}");
            }
        }
    }

    #[test]
    fn png_transparency() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/images/");
        let read = |n: &str| decode(&std::fs::read(format!("{dir}{n}")).unwrap()).unwrap();
        let p = read("trns-palette.png");
        let (_, alpha) = p.smask.unwrap();
        let alpha = miniz_oxide::inflate::decompress_to_vec_zlib(&alpha).unwrap();
        assert_eq!(alpha, [0, 128, 255, 64, 0, 64, 255, 128, 0, 128]);
        assert!(read("trns-gray.png").dict.ends_with("/Mask [10 10]"));
        assert!(read("trns-rgb.png").dict.ends_with("/Mask [4 4 5 5 6 6]"));
    }

    #[test]
    fn gif_frames() {
        let (w, h) = (13usize, 9usize);
        let want: Vec<u8> = (0..h)
            .flat_map(|y| (0..w).map(move |x| ((x * 3 + y * 5) % 7) as u8))
            .collect();
        let img = fixture("pattern.gif");
        assert_eq!((img.width, img.height), (13, 9));
        assert!(img.dict.contains("/Indexed /DeviceRGB"), "{}", img.dict);
        assert_eq!(inflate(&img.data), want);
        // Index 3 is transparent.
        let alpha: Vec<u8> = want.iter().map(|&v| if v == 3 { 0 } else { 255 }).collect();
        assert_eq!(inflate(&img.smask.unwrap().1), alpha);
        let img = fixture("interlaced.gif");
        assert_eq!(inflate(&img.data), want);
        assert!(img.smask.is_none());
        // Long enough for 12-bit codes and table resets.
        let img = fixture("big.gif");
        let want: Vec<u8> = (0..150usize)
            .flat_map(|y| (0..200usize).map(move |x| ((x * x + y * 7 + x * y) % 256) as u8))
            .collect();
        assert_eq!(inflate(&img.data), want);
        // Truncated or broken files decode to nothing or stop early, never panic.
        let bytes = std::fs::read(format!(
            "{}/tests/fixtures/images/big.gif",
            env!("CARGO_MANIFEST_DIR")
        ))
        .unwrap();
        for cut in [10, 13, 30, 800, 5000, bytes.len() - 3] {
            let _ = decode(&bytes[..cut]);
        }
        let mut bad = bytes.clone();
        for b in bad.iter_mut().skip(800).step_by(7) {
            *b ^= 0x5A;
        }
        let _ = decode(&bad);
    }

    #[test]
    fn opaque_png_passes_through() {
        let file = png_file(2, 1, 2, &[0, 255, 0, 0, 0, 255, 0]);
        let img = decode(&file).unwrap();
        assert_eq!((img.width, img.height), (2, 1));
        assert!(img.dict.contains("/Predictor 15 /Colors 3"));
        assert!(img.smask.is_none());
    }

    #[test]
    fn alpha_png_splits_mask() {
        // 2x2 RGBA; row 0 unfiltered, row 1 "Up" (copy of row 0 plus zero).
        let rows = [0, 10, 20, 30, 40, 50, 60, 70, 80, 2, 0, 0, 0, 1, 0, 0, 0, 0];
        let img = decode(&png_file(2, 2, 6, &rows)).unwrap();
        let rgb = miniz_oxide::inflate::decompress_to_vec_zlib(&img.data).unwrap();
        let (_, mask) = img.smask.unwrap();
        let alpha = miniz_oxide::inflate::decompress_to_vec_zlib(&mask).unwrap();
        assert_eq!(rgb, [10, 20, 30, 50, 60, 70, 10, 20, 30, 50, 60, 70]);
        assert_eq!(alpha, [40, 80, 41, 80]);
    }

    #[test]
    fn paeth_and_average_filters() {
        let rows = [0, 100, 50, 3, 10, 20, 4, 1, 1];
        let out = unfilter(&rows, 2, 1, 3).unwrap();
        assert_eq!(out[2..4], [10 + 50, 20 + (60 + 50) / 2]);
        assert_eq!(out[4..6], [61, 76]);
    }

    #[test]
    fn jpeg_header() {
        let mut f = vec![0xFF, 0xD8, 0xFF, 0xEE, 0, 7, b'A', b'd', b'o', b'b', b'e'];
        f.extend_from_slice(&[0xFF, 0xC0, 0, 11, 8, 0, 3, 0, 5, 4, 1, 0x11, 0]);
        let img = decode(&f).unwrap();
        assert_eq!((img.width, img.height), (5, 3));
        assert!(img.dict.contains("/DeviceCMYK") && img.dict.contains("/Decode"));
    }

    #[test]
    fn rejects_garbage() {
        let good = png_file(2, 2, 6, &[0; 18]);
        for end in 0..good.len() {
            decode(&good[..end]);
        }
        assert!(decode(&png_file(100_000, 100_000, 6, &[0; 18])).is_none());
        assert!(decode(b"\xFF\xD8\xFF\xC0\x00").is_none());
        assert!(decode(b"GIF89a").is_none());
    }

    #[test]
    fn base64() {
        assert_eq!(
            data_uri("data:image/png;base64,aGVsbG8=").unwrap(),
            b"hello"
        );
        assert_eq!(data_uri("data:;base64,aGVs\nbG8h").unwrap(), b"hello!");
        assert!(data_uri("data:image/png,raw").is_none());
        assert!(data_uri("x.png").is_none());
    }
}

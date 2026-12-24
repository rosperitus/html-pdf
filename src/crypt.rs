//! PDF password protection: the standard security handler, revision 4,
//! with AES-128 (ISO 32000-1 §7.6), and the MD5, RC4 and AES it needs.

/// MD5 digest (RFC 1321).
pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: [u32; 64] =
        std::array::from_fn(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32);
    let mut h: [u32; 4] = [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476];
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    for block in msg.as_chunks::<64>().0 {
        let m: [u32; 16] = std::array::from_fn(|i| {
            u32::from_le_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ])
        });
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 16];
    for (i, v) in h.iter().enumerate() {
        out[4 * i..4 * i + 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// RC4 with `key` over `data`, which it both encrypts and decrypts.
fn rc4(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut s: [u8; 256] = std::array::from_fn(|i| i as u8);
    let mut j = 0u8;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, usize::from(j));
    }
    let (mut i, mut j) = (0u8, 0u8);
    data.iter()
        .map(|&b| {
            i = i.wrapping_add(1);
            j = j.wrapping_add(s[usize::from(i)]);
            s.swap(usize::from(i), usize::from(j));
            b ^ s[usize::from(s[usize::from(i)].wrapping_add(s[usize::from(j)]))]
        })
        .collect()
}

const SBOX: [u8; 256] = {
    // The AES S-box from the multiplicative inverse in GF(2^8) and the affine map.
    let mut sbox = [0u8; 256];
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        // p times 3; q divided by 3.
        p = p ^ (p << 1) ^ if p & 0x80 != 0 { 0x1B } else { 0 };
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let x = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4);
        sbox[p as usize] = x ^ 0x63;
        if p == 1 {
            break;
        }
    }
    sbox[0] = 0x63;
    sbox
};

fn xtime(b: u8) -> u8 {
    (b << 1) ^ if b & 0x80 != 0 { 0x1B } else { 0 }
}

/// AES-128 round keys (FIPS-197 §5.2).
fn expand(key: &[u8; 16]) -> [[u8; 16]; 11] {
    let mut w = [[0u8; 4]; 44];
    for i in 0..4 {
        w[i] = [key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]];
    }
    let mut rcon = 1u8;
    for i in 4..44 {
        let mut t = w[i - 1];
        if i % 4 == 0 {
            t = [
                SBOX[t[1] as usize] ^ rcon,
                SBOX[t[2] as usize],
                SBOX[t[3] as usize],
                SBOX[t[0] as usize],
            ];
            rcon = xtime(rcon);
        }
        w[i] = std::array::from_fn(|j| w[i - 4][j] ^ t[j]);
    }
    std::array::from_fn(|r| std::array::from_fn(|j| w[4 * r + j / 4][j % 4]))
}

/// Encrypts one block with AES-128 (FIPS-197 §5.1).
fn aes_block(keys: &[[u8; 16]; 11], block: &mut [u8; 16]) {
    let add = |b: &mut [u8; 16], k: &[u8; 16]| b.iter_mut().zip(k).for_each(|(x, y)| *x ^= y);
    add(block, &keys[0]);
    for (round, key) in keys.iter().enumerate().skip(1) {
        for b in block.iter_mut() {
            *b = SBOX[*b as usize];
        }
        // Shift rows: column-major state, row r moves left by r.
        let s = *block;
        for c in 0..4 {
            for r in 0..4 {
                block[4 * c + r] = s[4 * ((c + r) % 4) + r];
            }
        }
        if round < 10 {
            for c in 0..4 {
                let col = [
                    block[4 * c],
                    block[4 * c + 1],
                    block[4 * c + 2],
                    block[4 * c + 3],
                ];
                let all = col[0] ^ col[1] ^ col[2] ^ col[3];
                for r in 0..4 {
                    block[4 * c + r] = col[r] ^ all ^ xtime(col[r] ^ col[(r + 1) % 4]);
                }
            }
        }
        add(block, key);
    }
}

/// AES-128-CBC with PKCS#5 padding, the IV first, as AESV2 stores data (§7.6.2).
fn aes_cbc(key: &[u8; 16], iv: [u8; 16], data: &[u8]) -> Vec<u8> {
    let keys = expand(key);
    let pad = 16 - data.len() % 16;
    let mut out = Vec::with_capacity(16 + data.len() + pad);
    out.extend_from_slice(&iv);
    let mut prev = iv;
    let padded = data
        .iter()
        .copied()
        .chain(std::iter::repeat_n(pad as u8, pad));
    let mut block = [0u8; 16];
    for (i, b) in padded.enumerate() {
        block[i % 16] = b ^ prev[i % 16];
        if i % 16 == 15 {
            aes_block(&keys, &mut block);
            out.extend_from_slice(&block);
            prev = block;
        }
    }
    out
}

/// The padding of passwords to 32 bytes (§7.6.3.3, step a of Algorithm 2).
const PAD: [u8; 32] = [
    0x28, 0xBF, 0x4E, 0x5E, 0x4E, 0x75, 0x8A, 0x41, 0x64, 0x00, 0x4E, 0x56, 0xFF, 0xFA, 0x01, 0x08,
    0x2E, 0x2E, 0x00, 0xB6, 0xD0, 0x68, 0x3E, 0x80, 0x2F, 0x0C, 0xA9, 0xFE, 0x64, 0x53, 0x69, 0x7A,
];

/// A password as 32 bytes: its first 32 Latin-1 bytes, then the padding.
/// ponytail: characters outside Latin-1 become `?`; revision 6 takes UTF-8
fn padded(password: &str) -> [u8; 32] {
    let bytes: Vec<u8> = password
        .chars()
        .map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
        .take(32)
        .collect();
    std::array::from_fn(|i| bytes.get(i).copied().unwrap_or(PAD[i - bytes.len().min(i)]))
}

/// The keys and dictionary values of one encrypted document.
pub struct Security {
    key: [u8; 16],
    owner: [u8; 32],
    user: [u8; 32],
    permissions: i32,
    /// Seed for initialization vectors: unique per object and string.
    iv_seed: [u8; 16],
}

impl Security {
    /// Revision 4 security for passwords `user` (to open) and `owner` (to
    /// change permissions), allowing the operations in `permissions` (the
    /// `/P` bits, §7.6.3.2 Table 22), for a document with first ID `id`.
    pub fn new(user: &str, owner: &str, permissions: u32, id: &[u8; 16]) -> Security {
        let owner = if owner.is_empty() { user } else { owner };
        // Algorithm 3: the O entry.
        let mut h = md5(&padded(owner));
        for _ in 0..50 {
            h = md5(&h);
        }
        let mut o = rc4(&h, &padded(user));
        for i in 1..=19u8 {
            let k: Vec<u8> = h.iter().map(|b| b ^ i).collect();
            o = rc4(&k, &o);
        }
        let owner: [u8; 32] = std::array::from_fn(|i| o.get(i).copied().unwrap_or(0));
        // Bits 7, 8 and 13-32 are set; 1 and 2 clear.
        let permissions = (permissions | 0xFFFF_F0C0) & !3;
        let permissions = permissions as i32;
        // Algorithm 2: the file key.
        let mut input = padded(user).to_vec();
        input.extend_from_slice(&owner);
        input.extend_from_slice(&permissions.to_le_bytes());
        input.extend_from_slice(id);
        let mut key = md5(&input);
        for _ in 0..50 {
            key = md5(&key);
        }
        // Algorithm 5: the U entry.
        let mut seed = PAD.to_vec();
        seed.extend_from_slice(id);
        let mut u = rc4(&key, &md5(&seed));
        for i in 1..=19u8 {
            let k: Vec<u8> = key.iter().map(|b| b ^ i).collect();
            u = rc4(&k, &u);
        }
        let user: [u8; 32] = std::array::from_fn(|i| u.get(i).copied().unwrap_or(0));
        let mut iv_input = key.to_vec();
        iv_input.extend_from_slice(b"iv");
        Security {
            key,
            owner,
            user,
            permissions,
            iv_seed: md5(&iv_input),
        }
    }

    /// The `/Encrypt` dictionary.
    pub fn dict(&self) -> String {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<String>();
        format!(
            "<< /Filter /Standard /V 4 /R 4 /Length 128 /CF << /StdCF << /AuthEvent /DocOpen /CFM /AESV2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF /O <{}> /U <{}> /P {} >>",
            hex(&self.owner),
            hex(&self.user),
            self.permissions
        )
    }

    /// `data` of object `id` encrypted; `n` tells apart strings of one object.
    pub fn encrypt(&self, id: usize, n: usize, data: &[u8]) -> Vec<u8> {
        // Algorithm 1: the object key, with "sAlT" for AES.
        let id = u32::try_from(id).unwrap_or(u32::MAX).to_le_bytes();
        let mut input = self.key.to_vec();
        input.extend_from_slice(&id[..3]);
        input.extend_from_slice(&[0, 0]);
        input.extend_from_slice(b"sAlT");
        let key = md5(&input);
        let mut iv_input = self.iv_seed.to_vec();
        iv_input.extend_from_slice(&id);
        iv_input.extend_from_slice(&(n as u64).to_le_bytes());
        aes_cbc(&key, md5(&iv_input), data)
    }
}

/// Encrypts the strings in a PDF object body written by this crate:
/// `(literal)` and `<hex>` strings become encrypted hex strings.
pub fn encrypt_strings(sec: &Security, id: usize, body: &str) -> String {
    let b = body.as_bytes();
    let mut out = String::with_capacity(body.len() + 64);
    let mut i = 0;
    let mut n = 0;
    let hex = |bytes: &[u8]| bytes.iter().map(|x| format!("{x:02X}")).collect::<String>();
    while i < b.len() {
        match b[i] {
            b'(' => {
                // A literal string: escapes and balanced parentheses (§7.3.4.2).
                let mut raw = Vec::new();
                let mut depth = 1;
                i += 1;
                while i < b.len() {
                    let c = b[i];
                    i += 1;
                    match c {
                        b'\\' => {
                            let Some(&e) = b.get(i) else { break };
                            i += 1;
                            raw.push(match e {
                                b'n' => b'\n',
                                b'r' => b'\r',
                                b't' => b'\t',
                                b'b' => 8,
                                b'f' => 12,
                                b'0'..=b'7' => {
                                    let mut v = u32::from(e - b'0');
                                    for _ in 0..2 {
                                        match b.get(i) {
                                            Some(&d @ b'0'..=b'7') => {
                                                v = v * 8 + u32::from(d - b'0');
                                                i += 1;
                                            }
                                            _ => break,
                                        }
                                    }
                                    v as u8
                                }
                                other => other,
                            });
                        }
                        b'(' => {
                            depth += 1;
                            raw.push(c);
                        }
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                            raw.push(c);
                        }
                        _ => raw.push(c),
                    }
                }
                out.push('<');
                out.push_str(&hex(&sec.encrypt(id, n, &raw)));
                out.push('>');
                n += 1;
            }
            b'<' if b.get(i + 1) == Some(&b'<') => {
                out.push_str("<<");
                i += 2;
            }
            b'<' => {
                let end = (i + 1..b.len()).find(|&j| b[j] == b'>').unwrap_or(b.len());
                let digits: Vec<u8> = b[i + 1..end]
                    .iter()
                    .copied()
                    .filter(u8::is_ascii_hexdigit)
                    .collect();
                let raw: Vec<u8> = digits
                    .chunks(2)
                    .map(|p| {
                        let d = |c: u8| (c as char).to_digit(16).unwrap_or(0) as u8;
                        d(p[0]) << 4 | p.get(1).map_or(0, |&c| d(c))
                    })
                    .collect();
                out.push('<');
                out.push_str(&hex(&sec.encrypt(id, n, &raw)));
                out.push('>');
                n += 1;
                i = end + 1;
            }
            _ => {
                // Copy up to the next string start, whole UTF-8 characters.
                let next = (i + 1..b.len())
                    .find(|&j| matches!(b[j], b'(' | b'<'))
                    .unwrap_or(b.len());
                out.push_str(body.get(i..next).unwrap_or_default());
                i = next;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md5_vectors() {
        assert_eq!(hex(&md5(b"")), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(hex(&md5(b"abc")), "900150983cd24fb0d6963f7d28e17f72");
        let long =
            b"12345678901234567890123456789012345678901234567890123456789012345678901234567890";
        assert_eq!(hex(&md5(long)), "57edf4a22be3c955ac49da2e2107b67a");
    }

    #[test]
    fn rc4_vector() {
        assert_eq!(hex(&rc4(b"Key", b"Plaintext")), "bbf316e8d940af0ad3");
    }

    #[test]
    fn aes_vectors() {
        // FIPS-197 appendix C.1.
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let mut block: [u8; 16] = std::array::from_fn(|i| (i as u8) * 0x11);
        aes_block(&expand(&key), &mut block);
        assert_eq!(hex(&block), "69c4e0d86a7b0430d8cdb78070b4c55a");
        assert_eq!(SBOX[0x53], 0xED);
        // CBC: a full padding block follows 16 bytes of data.
        let out = aes_cbc(&key, [0; 16], &[0u8; 16]);
        assert_eq!(out.len(), 48);
    }

    #[test]
    fn strings_in_bodies() {
        let sec = Security::new("u", "o", 0, &[7; 16]);
        let body = "<< /Title (a\\(b\\)c) /S <FEFF0041> /Kids [1 0 R] >>";
        let out = encrypt_strings(&sec, 5, body);
        assert!(
            out.starts_with("<< /Title <") && out.contains("/Kids [1 0 R] >>"),
            "{out}"
        );
        // Each string becomes IV plus one padded block: 64 hex digits.
        let strings: Vec<&str> = out
            .split('<')
            .skip(3)
            .map(|s| s.split('>').next().unwrap())
            .collect();
        assert_eq!(
            strings.iter().map(|s| s.len()).collect::<Vec<_>>(),
            [64, 64],
            "{out}"
        );
        assert!(sec.dict().contains("/P -3904"), "{}", sec.dict());
    }
}

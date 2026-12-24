//! Right-to-left text: a reduced Unicode Bidirectional Algorithm (UAX #9)
//! and Arabic contextual forms.
//!
//! Lines are reordered word by word: each word takes the direction of its
//! first strong character, numbers count as numbers, the rest is neutral.
//! Levels follow rules W2, W3, W7, N1, N2, I1, I2 and L1; L2 reverses runs.
//! ponytail: no embeddings or isolates beyond one paragraph direction, and a
//! word mixing directions keeps the first one; character ranges stand in for
//! the Unicode bidi class table

/// Bidi class of a word or other line unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    L,
    R,
    /// Arabic letter.
    AL,
    /// European number.
    EN,
    /// Arabic number.
    AN,
    /// Neutral: spaces, punctuation, images.
    ON,
}

/// The class of one character, from ranges of the Unicode bidi classes.
pub fn char_class(c: char) -> Class {
    match c {
        '0'..='9'
        | '\u{B2}'
        | '\u{B3}'
        | '\u{B9}'
        | '\u{6F0}'..='\u{6F9}'
        | '\u{FF10}'..='\u{FF19}' => Class::EN,
        '\u{660}'..='\u{669}' | '\u{66B}' | '\u{66C}' => Class::AN,
        '\u{590}'..='\u{5FF}'
        | '\u{7C0}'..='\u{85F}'
        | '\u{FB1D}'..='\u{FB4F}'
        | '\u{10800}'..='\u{10FFF}' => Class::R,
        '\u{600}'..='\u{7BF}'
        | '\u{860}'..='\u{8FF}'
        | '\u{FB50}'..='\u{FDFF}'
        | '\u{FE70}'..='\u{FEFF}' => Class::AL,
        c if c.is_alphabetic() => Class::L,
        _ => Class::ON,
    }
}

/// Whether `text` holds a right-to-left character.
pub fn has_rtl(text: &str) -> bool {
    text.chars()
        .any(|c| c >= '\u{590}' && matches!(char_class(c), Class::R | Class::AL | Class::AN))
}

/// The class of a word: its first strong character's, else a number's, else neutral.
pub fn word_class(text: &str) -> Class {
    let mut number = None;
    for c in text.chars() {
        match char_class(c) {
            k @ (Class::L | Class::R | Class::AL) => return k,
            k @ (Class::EN | Class::AN) => {
                number.get_or_insert(k);
            }
            Class::ON => {}
        }
    }
    number.unwrap_or(Class::ON)
}

/// Embedding levels of a line of units classed `classes` in a paragraph
/// that is right-to-left when `rtl`; `trailing` units at the end are white
/// space, which takes the paragraph level (L1).
pub fn levels(classes: &[Class], rtl: bool, trailing: usize) -> Vec<u8> {
    let base = Class::from(rtl);
    let mut t = classes.to_vec();
    // W2, W3: numbers after an Arabic letter are Arabic; then AL is R.
    let mut last = base;
    for k in &mut t {
        match *k {
            Class::L | Class::R | Class::AL => last = *k,
            Class::EN if last == Class::AL => *k = Class::AN,
            _ => {}
        }
        if *k == Class::AL {
            *k = Class::R;
        }
    }
    // W7: European numbers after L are L.
    let mut last = base;
    for k in &mut t {
        match *k {
            Class::L | Class::R => last = *k,
            Class::EN if last == Class::L => *k = Class::L,
            _ => {}
        }
    }
    // N1, N2: neutrals between the same direction take it, else the paragraph's.
    let strong = |k: Class| match k {
        Class::L => Some(Class::L),
        Class::R | Class::EN | Class::AN => Some(Class::R),
        _ => None,
    };
    let mut i = 0;
    while i < t.len() {
        if strong(t[i]).is_some() {
            i += 1;
            continue;
        }
        let end = (i..t.len())
            .find(|&j| strong(t[j]).is_some())
            .unwrap_or(t.len());
        let before = if i == 0 {
            base
        } else {
            strong(t[i - 1]).unwrap_or(base)
        };
        let after = t.get(end).and_then(|&k| strong(k)).unwrap_or(base);
        let side = if before == after { before } else { base };
        for k in t.iter_mut().take(end).skip(i) {
            *k = side;
        }
        i = end;
    }
    // I1, I2, then L1 for trailing white space.
    let n = t.len();
    t.iter()
        .enumerate()
        .map(|(i, &k)| {
            if i + trailing >= n {
                return u8::from(rtl);
            }
            match (rtl, k) {
                (false, Class::L) => 0,
                (false, Class::R) => 1,
                (false, _) => 2,
                (true, Class::R) => 1,
                (true, _) => 2,
            }
        })
        .collect()
}

impl From<bool> for Class {
    fn from(rtl: bool) -> Class {
        if rtl { Class::R } else { Class::L }
    }
}

/// Indices in visual order, left to right, for units at `levels` (L2).
pub fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&max) = levels.iter().max() else {
        return order;
    };
    let lowest_odd = levels
        .iter()
        .copied()
        .filter(|l| l % 2 == 1)
        .min()
        .unwrap_or(max + 1);
    for level in (lowest_odd..=max).rev() {
        let mut i = 0;
        while i < order.len() {
            if levels.get(order[i]).is_some_and(|&l| l >= level) {
                let end = (i..order.len())
                    .find(|&j| levels.get(order[j]).is_none_or(|&l| l < level))
                    .unwrap_or(order.len());
                order[i..end].reverse();
                i = end;
            } else {
                i += 1;
            }
        }
    }
    order
}

/// Joining forms of an Arabic letter: isolated, final, initial, medial;
/// letters joining only to the right have no initial or medial form.
fn forms(c: char) -> Option<[u32; 4]> {
    let dual = |isol: u32| [isol, isol + 1, isol + 2, isol + 3];
    let right = |isol: u32| [isol, isol + 1, 0, 0];
    Some(match c {
        '\u{621}' => [0xFE80, 0, 0, 0],
        '\u{622}' => right(0xFE81),
        '\u{623}' => right(0xFE83),
        '\u{624}' => right(0xFE85),
        '\u{625}' => right(0xFE87),
        '\u{626}' => dual(0xFE89),
        '\u{627}' => right(0xFE8D),
        '\u{628}' => dual(0xFE8F),
        '\u{629}' => right(0xFE93),
        '\u{62A}'..='\u{62E}' => dual(0xFE95 + 4 * (c as u32 - 0x62A)),
        '\u{62F}'..='\u{632}' => right(0xFEA9 + 2 * (c as u32 - 0x62F)),
        '\u{633}'..='\u{63A}' => dual(0xFEB1 + 4 * (c as u32 - 0x633)),
        '\u{641}'..='\u{647}' => dual(0xFED1 + 4 * (c as u32 - 0x641)),
        '\u{648}' => right(0xFEED),
        '\u{649}' => right(0xFEEF),
        '\u{64A}' => dual(0xFEF1),
        '\u{67E}' => dual(0xFB56),
        '\u{686}' => dual(0xFB7A),
        '\u{698}' => right(0xFB8A),
        '\u{6A9}' => dual(0xFB8E),
        '\u{6AF}' => dual(0xFB92),
        '\u{6CC}' => dual(0xFBFC),
        _ => return None,
    })
}

/// Marks that do not break or take part in joining.
fn transparent(c: char) -> bool {
    matches!(c, '\u{610}'..='\u{61A}' | '\u{64B}'..='\u{65F}' | '\u{670}' | '\u{6D6}'..='\u{6ED}')
}

/// Whether `c` joins the letter after it: dual-joining letters and tatweel.
fn joins_next(c: char) -> bool {
    c == '\u{640}' || forms(c).is_some_and(|f| f[2] != 0)
}

/// Whether `c` joins the letter before it.
fn joins_prev(c: char) -> bool {
    c == '\u{640}' || forms(c).is_some_and(|f| f[1] != 0)
}

/// `text` with Arabic letters in their contextual presentation forms, and
/// lam-alef ligatures, for fonts drawn without OpenType shaping.
pub fn arabic_forms(text: &str) -> String {
    if !text.chars().any(|c| ('\u{621}'..='\u{6FF}').contains(&c)) {
        return text.to_owned();
    }
    let chars: Vec<char> = text.chars().collect();
    let neighbor = |from: usize, step: isize| {
        let mut i = from as isize + step;
        while let Some(&c) = usize::try_from(i).ok().and_then(|i| chars.get(i)) {
            if !transparent(c) {
                return Some(c);
            }
            i += step;
        }
        None
    };
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        let Some(f) = forms(c) else {
            out.push(c);
            i += 1;
            continue;
        };
        let prev = neighbor(i, -1).is_some_and(joins_next) && f[1] != 0;
        // Lam and alef make one ligature.
        let next_i = (i + 1..chars.len()).find(|&j| chars.get(j).is_some_and(|&c| !transparent(c)));
        let alef = next_i.and_then(|j| chars.get(j)).and_then(|&n| match n {
            '\u{622}' => Some(0xFEF5),
            '\u{623}' => Some(0xFEF7),
            '\u{625}' => Some(0xFEF9),
            '\u{627}' => Some(0xFEFB),
            _ => None,
        });
        if c == '\u{644}'
            && let (Some(lig), Some(j)) = (alef, next_i)
        {
            out.extend(char::from_u32(lig + u32::from(prev)));
            // Marks between lam and alef stay.
            out.extend(chars.get(i + 1..j).into_iter().flatten());
            i = j + 1;
            continue;
        }
        let next = neighbor(i, 1).is_some_and(joins_prev) && f[2] != 0;
        let code = match (prev, next) {
            (true, true) => f[3],
            (true, false) => f[1],
            (false, true) => f[2],
            (false, false) => f[0],
        };
        out.extend(char::from_u32(code).or(Some(c)));
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Class::*;

    #[test]
    fn classes() {
        assert_eq!(word_class("שלום"), R);
        assert_eq!(word_class("مرحبا"), AL);
        assert_eq!(word_class("(hello)"), L);
        assert_eq!(word_class("1,000"), EN);
        assert_eq!(word_class("٣٤"), AN);
        assert_eq!(word_class("—"), ON);
        assert!(has_rtl("a שלום") && !has_rtl("Привет 123"));
    }

    #[test]
    fn reorders_lines() {
        // "abc ABC DEF ghi" with ABC, DEF Hebrew: the Hebrew pair swaps, the space between keeps R.
        let lv = levels(&[L, ON, R, ON, R, ON, L], false, 0);
        assert_eq!(lv, [0, 0, 1, 1, 1, 0, 0]);
        assert_eq!(visual_order(&lv), [0, 1, 4, 3, 2, 5, 6]);
        // A right-to-left paragraph: Latin and the number after it (L by W7) keep their order.
        let lv = levels(&[R, ON, L, ON, L, ON, EN, ON], true, 1);
        assert_eq!(lv, [1, 1, 2, 2, 2, 2, 2, 1]);
        assert_eq!(visual_order(&lv), [7, 2, 3, 4, 5, 6, 1, 0]);
        // Numbers after Arabic letters are Arabic numbers; after L, they are L.
        assert_eq!(levels(&[AL, ON, EN], false, 0), [1, 1, 2]);
        assert_eq!(levels(&[L, ON, EN], true, 0), [2, 2, 2]);
        assert!(visual_order(&[]).is_empty());
    }

    #[test]
    fn arabic_joining() {
        // بيت: beh initial, yeh medial, teh final.
        assert_eq!(arabic_forms("بيت"), "\u{FE91}\u{FEF4}\u{FE96}");
        // دار: dal, alef final after dal? No: dal does not join forward, so alef is isolated.
        assert_eq!(arabic_forms("دار"), "\u{FEA9}\u{FE8D}\u{FEAD}");
        // لا as one ligature; سلام has lam-alef final.
        assert_eq!(arabic_forms("لا"), "\u{FEFB}");
        assert_eq!(arabic_forms("سلام"), "\u{FEB3}\u{FEFC}\u{FEE1}");
        // Marks are kept and do not break joining.
        assert_eq!(arabic_forms("بَت"), "\u{FE91}\u{64E}\u{FE96}");
        assert_eq!(arabic_forms("abc"), "abc");
    }
}

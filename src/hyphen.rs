//! Hyphenation points for Russian and English words, by rules rather than
//! pattern dictionaries. Russian syllables split reliably by vowels and
//! consonants; English spelling does not, so its rules are conservative and
//! miss many points rather than make wrong ones.

/// Soft hyphen: a manual break point, invisible unless a line breaks there.
pub(crate) const SHY: char = '\u{AD}';

/// Byte offsets in `word` where it may break with a hyphen, ascending. A word
/// with soft hyphens breaks only there; with `auto`, a Cyrillic or Latin word
/// without them gets points from the rules. Leading and trailing punctuation
/// is never split off.
pub(crate) fn points(word: &str, auto: bool) -> Vec<usize> {
    if word.contains(SHY) {
        return word
            .char_indices()
            .filter(|&(_, c)| c == SHY)
            .map(|(i, c)| i + c.len_utf8())
            .filter(|&i| i < word.len())
            .collect();
    }
    if !auto {
        return Vec::new();
    }
    let Some(start) = word.find(char::is_alphabetic) else {
        return Vec::new();
    };
    let end = word
        .rfind(char::is_alphabetic)
        .and_then(|i| word.get(i..)?.chars().next().map(|c| i + c.len_utf8()))
        .unwrap_or(word.len());
    let Some(core) = word.get(start..end) else {
        return Vec::new();
    };
    // Compounds, digits and apostrophes inside a word: no guessing.
    if !core.chars().all(char::is_alphabetic) {
        return Vec::new();
    }
    let chars: Vec<char> = core.chars().flat_map(char::to_lowercase).collect();
    if chars.len() != core.chars().count() {
        return Vec::new();
    }
    let breaks = if chars.iter().all(|c| matches!(c, 'а'..='я' | 'ё')) {
        russian(&chars)
    } else if chars.iter().all(char::is_ascii_lowercase) {
        english(&chars)
    } else {
        Vec::new()
    };
    // Char positions in `core` to byte offsets in `word`.
    let offsets: Vec<usize> = core.char_indices().map(|(i, _)| start + i).collect();
    breaks
        .into_iter()
        .filter_map(|i| offsets.get(i).copied())
        .collect()
}

const RU_VOWELS: &str = "аеёиоуыэюя";

/// Breaks between syllables: between two vowels, before a lone consonant,
/// after the first consonant of a cluster; й, ь and ъ stay with the letter
/// before them. Each part keeps a vowel and at least two letters.
fn russian(w: &[char]) -> Vec<usize> {
    let vowel = |c: char| RU_VOWELS.contains(c);
    let sign = |c: char| matches!(c, 'й' | 'ь' | 'ъ');
    let vowels: Vec<usize> = (0..w.len())
        .filter(|&i| w.get(i).is_some_and(|&c| vowel(c)))
        .collect();
    let mut out = Vec::new();
    for pair in vowels.windows(2) {
        let [a, b] = pair else { continue };
        // The letters between two vowels: w[a+1..b].
        let cluster = w.get(a + 1..*b).unwrap_or(&[]);
        let at = match cluster {
            [] => a + 1,
            [c] if !sign(*c) => a + 1,
            _ => {
                let mut j = 1;
                while cluster.get(j).is_some_and(|&c| sign(c)) {
                    j += 1;
                }
                a + 1 + j
            }
        };
        if at >= 2 && w.len() - at >= 2 && !w.get(at).is_some_and(|&c| sign(c)) {
            out.push(at);
        }
    }
    out
}

const EN_SUFFIXES: [&str; 10] = [
    "tion", "sion", "ment", "ness", "less", "able", "ible", "ful", "ous", "ing",
];
const EN_PREFIXES: [&str; 7] = [
    "inter", "under", "over", "trans", "super", "counter", "multi",
];
/// Consonant pairs that sound as one and never split.
const EN_DIGRAPHS: [&str; 9] = ["ch", "ck", "gh", "ng", "ph", "qu", "sh", "th", "wh"];

/// Points before common suffixes, after long prefixes, and between two
/// consonants that stand between vowels, unless they are a digraph or a
/// blend with l or r. At least two letters stay before a break, three after.
fn english(w: &[char]) -> Vec<usize> {
    let n = w.len();
    if n < 6 {
        return Vec::new();
    }
    let s: String = w.iter().collect();
    // y is a vowel except at the start of a word.
    let vowel = |i: usize| match w.get(i) {
        Some('a' | 'e' | 'i' | 'o' | 'u') => true,
        Some('y') => i > 0,
        _ => false,
    };
    let has_vowel = |mut r: std::ops::Range<usize>| r.any(&vowel);
    let mut out = Vec::new();
    for suffix in EN_SUFFIXES {
        if s.ends_with(suffix) {
            out.push(n - suffix.len());
        }
    }
    for prefix in EN_PREFIXES {
        if s.starts_with(prefix) {
            out.push(prefix.len());
        }
    }
    for i in 1..n.saturating_sub(2) {
        let (Some(&a), Some(&b)) = (w.get(i), w.get(i + 1)) else {
            continue;
        };
        let pair: String = [a, b].iter().collect();
        let blend = matches!(b, 'l' | 'r') && a != b;
        if vowel(i - 1)
            && !vowel(i)
            && !vowel(i + 1)
            && vowel(i + 2)
            && !EN_DIGRAPHS.contains(&pair.as_str())
            && !blend
        {
            out.push(i + 1);
        }
    }
    out.sort_unstable();
    out.dedup();
    out.retain(|&at| at >= 2 && n - at >= 3 && has_vowel(0..at) && has_vowel(at..n));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(word: &str) -> String {
        let mut out = String::new();
        let mut last = 0;
        for p in points(word, true) {
            out.push_str(&word[last..p]);
            out.push('-');
            last = p;
        }
        out.push_str(&word[last..]);
        out
    }

    #[test]
    fn russian_syllables() {
        for (word, want) in [
            ("переносы", "пе-ре-но-сы"),
            ("здравствуйте", "здрав-ствуй-те"),
            ("пальто", "паль-то"),
            ("подъезд", "подъ-езд"),
            ("майор", "май-ор"),
            ("программирование", "прог-рам-ми-ро-ва-ние"),
            ("семья", "семья"),
            ("Россия,", "Рос-сия,"),
            ("«Слово»", "«Сло-во»"),
            ("кто-то", "кто-то"),
            ("он", "он"),
        ] {
            assert_eq!(split(word), want, "{word}");
        }
    }

    #[test]
    fn english_is_conservative() {
        for (word, want) in [
            ("hyphenation", "hyphena-tion"),
            ("consider", "con-sider"),
            ("important", "im-por-tant"),
            ("better", "bet-ter"),
            ("table", "table"),
            ("teacher", "teacher"),
            ("international", "in-ter-national"),
            ("payment", "pay-ment"),
            ("problem", "problem"),
            ("Mother's", "Mother's"),
        ] {
            assert_eq!(split(word), want, "{word}");
        }
    }

    #[test]
    fn soft_hyphens_override_and_manual_mode() {
        assert_eq!(points("при\u{AD}мер", false), [8]);
        assert_eq!(points("при\u{AD}мер", true), [8]);
        assert!(points("пример", false).is_empty());
        // A soft hyphen at the end is no break inside the word.
        assert!(points("пример\u{AD}", true).is_empty());
    }
}

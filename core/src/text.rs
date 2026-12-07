//! Úprava textu pro index a hledání: malá písmena, odstranění diakritiky, kmeny, čísla.

use crate::stem::stem;
use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// Malá písmena bez diakritiky („Smlouvě“ → „smlouve“).
pub fn fold(s: &str) -> String {
    s.nfd()
        .filter(|c| !is_combining_mark(*c))
        .collect::<String>()
        .to_lowercase()
}

/// Slova = souvislé úseky písmen a číslic (shodně s tokenizérem unicode61).
pub fn words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect()
}

/// Kmen slova bez diakritiky; druhá hodnota je kmen slova napsaného bez diakritiky,
/// pokud se liší (lidé v e-mailech často diakritiku vynechávají).
pub fn stem_variants(word: &str) -> (String, Option<String>) {
    let lower = word.to_lowercase();
    let primary = fold(&stem(&lower));
    let folded_word = fold(&lower);
    let alt = fold(&stem(&folded_word));
    if alt != primary {
        (primary, Some(alt))
    } else {
        (primary, None)
    }
}

/// Text převedený na kmeny: (hlavní kmeny po slovech, záložní kmeny).
pub fn stem_text(s: &str) -> (String, String) {
    let mut primary = String::with_capacity(s.len());
    let mut alt = String::new();
    for w in words(s) {
        let (p, a) = stem_variants(w);
        if !primary.is_empty() {
            primary.push(' ');
        }
        primary.push_str(&p);
        if let Some(a) = a {
            if !alt.is_empty() {
                alt.push(' ');
            }
            alt.push_str(&a);
        }
    }
    (primary, alt)
}

/// Kmeny hledaného slova (bez duplicit).
pub fn stem_term(term: &str) -> Vec<String> {
    let mut out = Vec::new();
    for w in words(term) {
        let (p, a) = stem_variants(w);
        out.push(p);
        if let Some(a) = a {
            out.push(a);
        }
    }
    out.dedup();
    out
}

/// Řetězce s číslicemi (spisové značky, IČO, čísla faktur) pro hledání části čísla.
pub fn codes(s: &str) -> String {
    let mut out = String::new();
    let mut cur = String::new();
    let flush = |cur: &mut String, out: &mut String| {
        let t = cur.trim_matches(|c: char| !c.is_alphanumeric());
        if t.chars().count() >= 3 && t.chars().any(|c| c.is_ascii_digit()) {
            if !out.is_empty() {
                out.push_str("  ");
            }
            out.push_str(t);
        }
        cur.clear();
    };
    for c in s.chars() {
        if c.is_alphanumeric() || matches!(c, '/' | '-' | '.' | ':' | '_') {
            cur.push(c);
        } else {
            flush(&mut cur, &mut out);
        }
    }
    flush(&mut cur, &mut out);
    out
}

/// Zkrácení dlouhého textu pro index (na hranici znaku).
pub fn clip(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fold_odstrani_diakritiku() {
        assert_eq!(fold("Smlouvě ŘÍJEN Žluťoučký"), "smlouve rijen zlutoucky");
    }

    #[test]
    fn kmeny_textu() {
        let (p, _) = stem_text("Kupní smlouvou, smlouvě!");
        assert_eq!(p, "kupn smlouv smlouv");
    }

    #[test]
    fn kmen_bez_diakritiky() {
        assert!(stem_term("smlouve").contains(&"smlouv".to_string()));
        assert!(stem_term("dobrými").contains(&"dobr".to_string()));
    }

    #[test]
    fn cisla() {
        let c = codes("Sp. zn. 31 C 117/2026, IČO 12345678, tel. 777.");
        assert!(c.contains("117/2026"));
        assert!(c.contains("12345678"));
        assert!(c.contains("777"));
        assert!(!c.contains("31 C"));
    }
}

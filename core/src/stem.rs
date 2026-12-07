//! Český stemmer: ruční přepis algoritmu Snowball „czech“ (Snowball 3.1.0, licence BSD).
//!
//! Vstupem je slovo malými písmeny, výstupem jeho kmen. Slova kratší než 3 znaky
//! se nemění. Shoda s referenčním výstupem Snowballu se ověřuje testem
//! `tests/stemmer.rs` na celém referenčním slovníku.

const V: [char; 14] = [
    'a', 'e', 'i', 'o', 'u', 'y', 'á', 'ě', 'é', 'í', 'ó', 'ú', 'ů', 'ý',
];
const EV_ENDING: &str = "hknrtz";
const ENV_ENDING: &str = "bcčdhkprsštvzž";

fn is_v(c: char) -> bool {
    V.contains(&c)
}

fn is_v_or_syllabic(c: char) -> bool {
    is_v(c) || c == 'l' || c == 'r'
}

/// Nejdelší řetězec ze seznamu, kterým končí `s[..end]` a který začíná nejdříve na `min_start`.
fn longest<'a>(s: &[char], end: usize, min_start: usize, cands: &[&'a str]) -> Option<(&'a str, usize)> {
    let mut best: Option<(&'a str, usize)> = None;
    for &c in cands {
        let cc: Vec<char> = c.chars().collect();
        let n = cc.len();
        if n > end {
            continue;
        }
        let start = end - n;
        if start < min_start {
            continue;
        }
        if s[start..end] == cc[..] && best.map_or(true, |(_, bn)| n > bn) {
            best = Some((c, n));
        }
    }
    best
}

fn ends_with(s: &[char], end: usize, suffix: &str) -> bool {
    let cc: Vec<char> = suffix.chars().collect();
    end >= cc.len() && s[end - cc.len()..end] == cc[..]
}

fn replace_tail(s: &mut Vec<char>, from: usize, with: &str) {
    s.truncate(from);
    s.extend(with.chars());
}

/// Začátek oblasti R1 (index znaku).
fn mark_regions(w: &[char]) -> usize {
    let len = w.len();
    let mut cur;
    if is_v(w[0]) {
        cur = 1;
    } else {
        cur = 1;
        match (cur..len).find(|&i| is_v_or_syllabic(w[i])) {
            Some(i) => cur = i + 1,
            None => return len,
        }
    }
    match (cur..len).find(|&i| !is_v(w[i])) {
        Some(i) => cur = i + 1,
        None => return len,
    }
    cur.max(3)
}

fn palatalise_e(s: &mut Vec<char>) {
    let len = s.len();
    match longest(s, len, 0, &["c", "nc", "avc", "ovc", "ínc"]) {
        Some(("c", _)) => replace_tail(s, len - 1, "k"),
        Some(("ínc", _)) => replace_tail(s, len - 3, "ínk"),
        _ => {}
    }
}

fn palatalise_i(s: &mut Vec<char>) {
    let len = s.len();
    let cands = [
        "c", "nc", "avc", "ovc", "ínc", "čt", "št", "ášt", "dešt", "išt", "íšt", "lešt", "poušt",
    ];
    match longest(s, len, 0, &cands) {
        Some(("c", _)) => replace_tail(s, len - 1, "k"),
        Some(("ínc", _)) => replace_tail(s, len - 3, "ínk"),
        Some(("čt", _)) => replace_tail(s, len - 2, "ck"),
        Some(("št", _)) => replace_tail(s, len - 2, "sk"),
        _ => {}
    }
}

const G_DELETE: [&str; 35] = [
    // skupina 1
    "atech", "atům", "ách", "ých", "ové", "ými", "ata", "aty", "ama", "ami", "ovi", "at", "ám", "us",
    "ům", "ým", "mi", "ou", "ého", "ém", "ému", "u", "y", "ů", "a", "o", "á", "é", "ý",
    // skupina 2 (-ě…)
    "ě", "ětem", "ěmi", "ěte", "ěti", "ěm",
];
const G_E: [&str; 4] = ["e", "ech", "em", "emi"];
const G_ETE: [&str; 3] = ["ete", "eti", "etem"];
const G_SINGLE: [&str; 7] = ["eb", "ec", "ek", "ěk", "eň", "et", "ev"];
const G_TV: [&str; 2] = ["ť", "ťmi"];
const G_I: [&str; 7] = ["i", "í", "ích", "ího", "ím", "ími", "ímu"];

fn case_suffix(s: &mut Vec<char>, p1: usize) {
    let len = s.len();
    let all: Vec<&str> = G_DELETE
        .iter()
        .chain(G_E.iter())
        .chain(G_ETE.iter())
        .chain(G_SINGLE.iter())
        .chain(G_TV.iter())
        .chain(G_I.iter())
        .copied()
        .collect();
    let Some((m, n)) = longest(s, len, p1, &all) else {
        return;
    };
    let bra = len - n;
    let prev = if bra >= 1 { Some(s[bra - 1]) } else { None };

    if G_DELETE.contains(&m) {
        s.truncate(bra);
    } else if G_E.contains(&m) {
        s.truncate(bra);
        palatalise_e(s);
    } else if G_ETE.contains(&m) {
        let nested = ["č", "l", "ř", "s", "ž", "eč", "tl", "es", ""];
        match longest(s, bra, 0, &nested) {
            Some(("č", _)) | Some(("l", _)) | Some(("ř", _)) | Some(("s", _)) | Some(("ž", _)) => {
                s.truncate(bra)
            }
            _ => replace_tail(s, bra, "et"),
        }
    } else if G_TV.contains(&m) {
        replace_tail(s, bra, "t");
    } else if G_I.contains(&m) {
        s.truncate(bra);
        palatalise_i(s);
    } else {
        match m {
            "eb" => {
                if prev.is_some_and(|c| !is_v(c)) && !ends_with(s, bra, "tř") {
                    replace_tail(s, bra, "b");
                }
            }
            "ec" => {
                if prev.is_some_and(|c| !is_v(c)) {
                    replace_tail(s, bra, "c");
                    palatalise_e(s);
                }
            }
            "ek" => {
                if prev.is_some_and(|c| !is_v(c)) && longest(s, bra, 0, &["dot", "obl", "sn"]).is_none() {
                    replace_tail(s, bra, "k");
                }
            }
            "ěk" => {
                if prev == Some('n') {
                    replace_tail(s, bra - 1, "ňk");
                }
            }
            "eň" => {
                if prev.is_some_and(|c| ENV_ENDING.contains(c)) {
                    replace_tail(s, bra, "n");
                }
            }
            "et" => {
                if longest(s, bra, 0, &["uc", "č", "h", "ok", "kar"]).is_some() {
                    replace_tail(s, bra, "t");
                }
            }
            "ev" => {
                if prev.is_some_and(|c| EV_ENDING.contains(c)) {
                    replace_tail(s, bra, "v");
                }
            }
            _ => {}
        }
    }
}

fn possessive_suffix(s: &mut Vec<char>, p1: usize) {
    let len = s.len();
    let Some((m, n)) = longest(s, len, 0, &["ov", "ův", "in"]) else {
        return;
    };
    let bra = len - n;
    if p1 > bra {
        return;
    }
    s.truncate(bra);
    if m == "in" {
        palatalise_i(s);
    }
}

/// Kmen českého slova (vstup malými písmeny).
pub fn stem(word: &str) -> String {
    let w: Vec<char> = word.chars().collect();
    if w.len() < 3 {
        return word.to_string();
    }
    let p1 = mark_regions(&w);
    let mut s = w;
    case_suffix(&mut s, p1);
    possessive_suffix(&mut s, p1);
    s.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::stem;

    #[test]
    fn skloneni_smlouvy() {
        for w in ["smlouva", "smlouvy", "smlouvě", "smlouvu", "smlouvou", "smlouvami", "smlouvách"] {
            assert_eq!(stem(w), "smlouv", "{w}");
        }
    }

    #[test]
    fn kratka_slova_beze_zmeny() {
        assert_eq!(stem("od"), "od");
        assert_eq!(stem("já"), "já");
    }
}

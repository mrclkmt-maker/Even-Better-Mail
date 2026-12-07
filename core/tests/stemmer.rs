//! Porovnání se 100% referenčním výstupem Snowballu (snowball-data/czech, licence v data/SNOWBALL_DATA_COPYING).

use posta_core::stem::stem;

#[test]
fn shoda_s_referencnim_slovnikem_snowball() {
    let voc = include_str!("data/czech_voc.txt");
    let out = include_str!("data/czech_output.txt");
    let mut total = 0usize;
    let mut bad = Vec::new();
    for (w, expected) in voc.lines().zip(out.lines()) {
        total += 1;
        let got = stem(w);
        if got != expected {
            bad.push(format!("{w} -> {got} (čekáno {expected})"));
        }
    }
    assert!(total > 50_000, "slovník je neúplný: {total}");
    assert!(
        bad.is_empty(),
        "{} z {} slov se liší, např.:\n{}",
        bad.len(),
        total,
        bad.iter().take(40).cloned().collect::<Vec<_>>().join("\n")
    );
}

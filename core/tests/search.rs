//! Hledání nad ukázkovou schránkou.

use chrono::NaiveDate;
use posta_core::demo;
use posta_core::query::day_start;
use posta_core::store::{SearchOptions, Store};
use std::collections::BTreeSet;

fn setup() -> (Store, i64) {
    let now = day_start(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()) + 12 * 3600;
    let mut s = Store::open_in_memory().unwrap();
    demo::load(&mut s, now).unwrap();
    (s, now)
}

fn find(s: &Store, now: i64, q: &str) -> BTreeSet<String> {
    let r = s.search(q, &SearchOptions { limit: 500, ..Default::default() }, now).unwrap();
    r.hits.iter().map(|h| s.graph_id_of(h.id).unwrap().unwrap()).collect()
}

fn set(v: &[&str]) -> BTreeSet<String> {
    v.iter().map(|x| x.to_string()).collect()
}

#[test]
fn ceske_tvary_slova() {
    let (s, now) = setup();
    let r = find(&s, now, "smlouva");
    for id in ["d01", "d02", "d05", "d06", "d11", "d15", "d18", "d22"] {
        assert!(r.contains(id), "chybí {id}: {r:?}");
    }
    assert!(!r.contains("d16") && !r.contains("d17"), "koš a spam se ve výchozím stavu neprohledávají: {r:?}");
}

#[test]
fn bez_diakritiky() {
    let (s, now) = setup();
    let r = find(&s, now, "smlouve");
    assert!(r.contains("d06") && r.contains("d11"), "{r:?}");
    let r = find(&s, now, "NÁJEMNÍ");
    assert!(r.contains("d06"), "{r:?}");
}

#[test]
fn zacatek_kmene() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "nájem"), set(&["d06", "d23"]));
}

#[test]
fn fraze() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "\"kupní smlouva\""), set(&["d01", "d02"]));
}

#[test]
fn spisova_znacka_a_cisla() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "117/2026"), set(&["d04", "d12", "d19"]));
    assert_eq!(find(&s, now, "0117"), set(&["d03", "d24"]));
    assert_eq!(find(&s, now, "4561"), set(&["d04"]));
}

#[test]
fn odesilatel_a_stitky() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "from:novak"), set(&["d03", "d24"]));
    assert_eq!(find(&s, now, "label:Klienti/Novák"), set(&["d04", "d11", "d21"]));
    assert_eq!(find(&s, now, "label:\"Čeká na odpověď\""), set(&["d06"]));
    assert_eq!(find(&s, now, "štítek:ceka-na-odpoved"), set(&["d06"]));
    let klienti = find(&s, now, "label:Klienti");
    assert!(klienti.len() >= 9 && klienti.contains("d23"), "{klienti:?}");
}

#[test]
fn slozky() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "in:archive"), set(&["d13", "d14"]));
    assert_eq!(find(&s, now, "in:soud"), set(&["d04", "d12"]));
    assert_eq!(find(&s, now, "in:trash"), set(&["d17"]));
    let r = find(&s, now, "smlouva in:anywhere");
    assert!(r.contains("d16") && r.contains("d17"), "{r:?}");
}

#[test]
fn stav_prilohy_a_data() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "is:unread in:inbox"), set(&["d01", "d05", "d08", "d15", "d21", "d24"]));
    assert_eq!(find(&s, now, "has:attachment filename:pdf"), set(&["d03", "d04", "d08", "d10", "d15"]));
    assert_eq!(find(&s, now, "older_than:100d"), set(&["d14"]));
    assert_eq!(find(&s, now, "newer_than:3d"), set(&["d01", "d02"]));
}

#[test]
fn logika() {
    let (s, now) = setup();
    assert_eq!(find(&s, now, "smlouva -label:Klienti"), set(&["d15", "d22"]));
    assert_eq!(find(&s, now, "pacht OR narovnání"), set(&["d21", "d22"]));
    assert_eq!(find(&s, now, "subject:(faktura upomínka)"), set(&["d24"]));
}

#[test]
fn psani_a_konverzace() {
    let (s, now) = setup();
    let live = SearchOptions { limit: 50, live: true, ..Default::default() };
    let r = s.search("dohod", &live, now).unwrap();
    assert!(r.hits.iter().any(|h| s.graph_id_of(h.id).unwrap().unwrap() == "d21"));

    let grouped = SearchOptions { limit: 50, group_conversations: true, ..Default::default() };
    let r = s.search("117/2026", &grouped, now).unwrap();
    assert_eq!(r.hits.len(), 1);
    assert_eq!(r.hits[0].thread_count, 3);
}

#[test]
fn razeni_a_vynatek() {
    let (s, now) = setup();
    let r = s.search("zástavní", &SearchOptions { limit: 10, ..Default::default() }, now).unwrap();
    assert_eq!(s.graph_id_of(r.hits[0].id).unwrap().unwrap(), "d11");
    assert!(r.hits[0].snippet.to_lowercase().contains("zástavní"), "{}", r.hits[0].snippet);
    let r = s.search("from:", &SearchOptions::default(), now).unwrap();
    assert!(!r.warnings.is_empty());
}

#[test]
fn zmena_a_smazani_zpravy() {
    let (mut s, now) = setup();
    let mut msgs = demo::messages(now);
    let (m, _) = &mut msgs[0];
    m.subject = "Zcela nový předmět".into();
    m.body = None; // delta bez těla: tělo zůstává
    s.apply_batch(&[m.clone()], &["d02".to_string()], None).unwrap();
    assert_eq!(find(&s, now, "zcela"), set(&["d01"]));
    assert!(find(&s, now, "úschovy").contains("d01"), "tělo zůstalo v indexu");
    assert!(!find(&s, now, "smlouva").contains("d02"), "smazaná zpráva zmizela");
}

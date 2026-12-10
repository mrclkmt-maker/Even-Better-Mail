//! Synchronizace z Outlooku v počítači – s náhradním zdrojem místo skutečného Outlooku.

use posta_core::local::sync_local_with_budget;
use posta_core::store::{SearchOptions, Store};
use posta_core::sync::Progress;
use posta_outlook::{ItemRef, MailSource, OlAddr, OlAttachment, OlDetails, OlFolder, OlRow};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Fake {
    folders: RefCell<Vec<OlFolder>>,
    rows: RefCell<HashMap<String, Vec<OlRow>>>,
    details: RefCell<HashMap<String, OlDetails>>,
    rows_calls: RefCell<HashMap<String, usize>>,
    details_calls: RefCell<Vec<String>>,
}

impl MailSource for Fake {
    fn refresh(&self) -> anyhow::Result<()> {
        Ok(())
    }
    fn folders(&self) -> anyhow::Result<Vec<OlFolder>> {
        Ok(self.folders.borrow().clone())
    }
    fn rows(&self, folder: &OlFolder) -> anyhow::Result<Vec<OlRow>> {
        *self.rows_calls.borrow_mut().entry(folder.entry_id.clone()).or_default() += 1;
        Ok(self.rows.borrow().get(&folder.entry_id).cloned().unwrap_or_default())
    }
    fn details(&self, items: &[ItemRef]) -> anyhow::Result<Vec<OlDetails>> {
        let d = self.details.borrow();
        Ok(items
            .iter()
            .map(|i| {
                self.details_calls.borrow_mut().push(i.entry_id.clone());
                d.get(&i.entry_id).cloned().unwrap_or(OlDetails {
                    entry_id: i.entry_id.clone(),
                    error: Some("položka nenalezena".into()),
                    ..Default::default()
                })
            })
            .collect())
    }
}

fn eid(n: u8) -> String {
    format!("{:02X}", n).repeat(24)
}

fn folder(id: &str, name: &str, path: &str, wk: Option<&str>, source: &str, state: &str) -> OlFolder {
    OlFolder {
        entry_id: id.into(),
        store_id: if source == "outlook" { "S1".into() } else { "S2".into() },
        parent_id: None,
        name: name.into(),
        path: path.into(),
        well_known: wk.map(|w| w.into()),
        item_count: 0,
        state: Some(state.into()),
        source: source.into(),
    }
}

fn row(n: u8, subject: &str, from: (&str, &str), to: &str, days_ago: i64, unread: bool) -> OlRow {
    let now = 1_796_644_800; // 7. 12. 2026 12:00 UTC
    OlRow {
        entry_id: eid(n),
        subject: subject.into(),
        sender_name: from.0.into(),
        sender_email: from.1.into(),
        to_display: to.into(),
        received: Some(now - days_ago * 86_400),
        sent: Some(now - days_ago * 86_400 - 60),
        modified: Some(now - days_ago * 86_400),
        unread,
        importance: 1,
        message_class: "IPM.Note".into(),
        conversation_id: Some(format!("C{n}")),
        ..Default::default()
    }
}

fn details(n: u8, body: &str, to: &[(&str, &str)], atts: &[&str]) -> OlDetails {
    OlDetails {
        entry_id: eid(n),
        body: body.into(),
        to: to.iter().map(|(a, b)| OlAddr { name: a.to_string(), addr: b.to_string() }).collect(),
        attachments: atts.iter().map(|a| OlAttachment { name: a.to_string(), size: Some(1000) }).collect(),
        ..Default::default()
    }
}

fn setup() -> Fake {
    let f = Fake::default();
    *f.folders.borrow_mut() = vec![
        folder("F-INBOX", "Doručená pošta", "Doručená pošta", Some("inbox"), "outlook", "1"),
        folder("F-SOUD", "Soud", "Doručená pošta/Soud", None, "outlook", "1"),
        folder("F-SENT", "Odeslaná pošta", "Odeslaná pošta", Some("sentitems"), "outlook", "1"),
        folder("F-DEL", "Odstraněná pošta", "Odstraněná pošta", Some("deleteditems"), "outlook", "1"),
        folder("F-PST", "Doručená pošta", "Archiv 2019/Doručená pošta", None, "pst:Archiv 2019", "1"),
    ];
    let mut e1 = row(1, "Výzva k úhradě faktury 2026-0117", ("Jan Novák", "jan@novak.example"), "Vy", 1, true);
    e1.categories = vec!["Soud".into()];
    let mut e2 = row(2, "Nájemní smlouva – návrh", ("Eva Malá", "eva@mala.example"), "Vy", 2, false);
    e2.has_att = true;
    e2.flagged = true;
    let e3 = row(3, "Rozsudek 31 C 117/2026", ("Okresní soud", ""), "Vy", 3, false);
    let e4 = row(4, "Re: Nájemní smlouva", ("Vy", "vy@kancelar.example"), "Eva Malá", 2, false);
    let e5 = row(5, "Stará smlouva", ("Spam", "spam@x.example"), "Vy", 30, false);
    let e6 = row(6, "Kupní smlouva 2019", ("Petr Dvořák", "petr@dvorak.example"), "Vy", 2000, false);
    let mut rows = f.rows.borrow_mut();
    rows.insert("F-INBOX".into(), vec![e1, e2]);
    rows.insert("F-SOUD".into(), vec![e3]);
    rows.insert("F-SENT".into(), vec![e4]);
    rows.insert("F-DEL".into(), vec![e5]);
    rows.insert("F-PST".into(), vec![e6]);
    drop(rows);
    let mut d = f.details.borrow_mut();
    d.insert(eid(1), details(1, "Dobrý den, evidujeme nedoplatek nájemného.", &[("Vy", "vy@kancelar.example")], &[]));
    d.insert(eid(2), details(2, "V příloze posílám návrh smlouvy o nájmu.", &[("Vy", "vy@kancelar.example")], &["smlouva.pdf"]));
    d.insert(eid(3), details(3, "Rozsudek nabyl právní moci.", &[], &[]));
    d.insert(eid(4), details(4, "Děkuji, smlouvu podepíšeme.", &[("Eva Malá", "eva@mala.example")], &[]));
    d.insert(eid(5), details(5, "Smlouva.", &[], &[]));
    d.insert(eid(6), details(6, "Kupní cena byla uhrazena.", &[], &["kupni_smlouva.docx"]));
    drop(d);
    f
}

fn run(f: &Fake, s: &mut Store) {
    let p = Arc::new(Mutex::new(Progress::default()));
    sync_local_with_budget(f, s, &p, &AtomicBool::new(false), Duration::from_secs(60)).unwrap();
    let g = p.lock().unwrap();
    assert!(!g.running && g.error.is_none(), "{g:?}");
}

fn find(s: &Store, q: &str) -> BTreeSet<String> {
    let r = s.search(q, &SearchOptions { limit: 500, ..Default::default() }, 1_796_644_800).unwrap();
    r.hits.iter().map(|h| s.graph_id_of(h.id).unwrap().unwrap()).collect()
}

fn ids(v: &[u8]) -> BTreeSet<String> {
    v.iter().map(|n| eid(*n)).collect()
}

#[test]
fn prvni_synchronizace() {
    let f = setup();
    let mut s = Store::open_in_memory().unwrap();
    run(&f, &mut s);
    assert_eq!(s.message_count().unwrap(), 6);
    // texty, adresy a přílohy se doplnily
    assert_eq!(s.local_missing_details_count().unwrap(), 0);
    assert_eq!(find(&s, "nedoplatek"), ids(&[1]));
    assert_eq!(find(&s, "smlouva"), ids(&[2, 4, 6]), "koš se ve výchozím stavu neprohledává");
    assert_eq!(find(&s, "in:pst"), ids(&[6]));
    assert_eq!(find(&s, "is:unread"), ids(&[1]));
    assert_eq!(find(&s, "label:soud"), ids(&[1]));
    assert_eq!(find(&s, "from:novak"), ids(&[1]));
    assert_eq!(find(&s, "to:eva@mala.example"), ids(&[4]));
    assert_eq!(find(&s, "filename:pdf"), ids(&[2]));
    assert_eq!(find(&s, "117/2026"), ids(&[3]));
    assert_eq!(find(&s, "in:inbox"), ids(&[1, 2]));
    assert_eq!(find(&s, "in:soud"), ids(&[3]));
    let m = s.message(s.search("nedoplatek", &SearchOptions::default(), 0).unwrap().hits[0].id).unwrap();
    assert_eq!(m.source, "outlook");
    assert_eq!(m.to[0].addr, "vy@kancelar.example");
    let r = s.local_ref(m.id).unwrap().unwrap();
    assert_eq!((r.0.as_str(), r.1.as_str()), (eid(1).as_str(), "S1"));
}

#[test]
fn zmeny_presuny_a_mazani() {
    let f = setup();
    let mut s = Store::open_in_memory().unwrap();
    run(&f, &mut s);
    f.details_calls.borrow_mut().clear();

    // e1 přečtena, e3 smazána, e7 nová, e2 přesunuta do „Soud“ beze změny ID
    {
        let mut rows = f.rows.borrow_mut();
        let inbox = rows.get_mut("F-INBOX").unwrap();
        inbox[0].unread = false;
        inbox[0].modified = inbox[0].modified.map(|m| m + 10);
        let e2 = inbox.remove(1);
        inbox.push(row(7, "Předžalobní výzva", ("Jan Novák", "jan@novak.example"), "Vy", 0, true));
        rows.insert("F-SOUD".into(), vec![e2]);
    }
    f.details.borrow_mut().insert(eid(7), details(7, "Poslední výzva před podáním žaloby.", &[], &[]));
    for fo in f.folders.borrow_mut().iter_mut() {
        if fo.entry_id == "F-SOUD" {
            fo.state = Some("2".into());
        }
    }
    run(&f, &mut s);

    assert_eq!(find(&s, "is:unread"), ids(&[7]));
    assert!(find(&s, "rozsudek").is_empty(), "smazaná zpráva zmizí");
    assert_eq!(find(&s, "in:soud"), ids(&[2]));
    // přesunutá zpráva si ponechá text i přílohy
    assert_eq!(find(&s, "nájmu"), ids(&[2]));
    assert_eq!(find(&s, "filename:pdf"), ids(&[2]));
    assert_eq!(find(&s, "label:soud"), ids(&[1]));
    // text se načítal jen u nové zprávy
    assert_eq!(*f.details_calls.borrow(), vec![eid(7)]);
}

#[test]
fn nezmenene_slozky_se_neprochazeji_a_zmizele_se_odstrani() {
    let f = setup();
    let mut s = Store::open_in_memory().unwrap();
    run(&f, &mut s);
    run(&f, &mut s);
    let calls = f.rows_calls.borrow().clone();
    assert_eq!(calls["F-SENT"], 1, "odeslaná pošta se nezměnila");
    assert_eq!(calls["F-PST"], 1);
    assert_eq!(calls["F-INBOX"], 2, "doručená pošta se prochází vždy");

    // datový soubor PST byl v Outlooku zavřen
    f.folders.borrow_mut().retain(|x| x.entry_id != "F-PST");
    run(&f, &mut s);
    assert!(find(&s, "in:pst").is_empty());
    assert_eq!(s.message_count().unwrap(), 5);
}

#[test]
fn nenactena_zprava_se_neopakuje_donekonecna() {
    let f = setup();
    f.details.borrow_mut().remove(&eid(3));
    let mut s = Store::open_in_memory().unwrap();
    run(&f, &mut s);
    assert_eq!(s.local_missing_details_count().unwrap(), 0);
    f.details_calls.borrow_mut().clear();
    run(&f, &mut s);
    assert!(f.details_calls.borrow().is_empty());
    // předmět zůstává prohledávatelný
    assert_eq!(find(&s, "rozsudek"), ids(&[3]));
}

//! Ukázková schránka (smyšlené osoby a věci) pro vyzkoušení bez přihlášení a pro testy.

use crate::store::{Addr, AttachmentInfo, FolderIn, MessageIn, Store};
use anyhow::Result;

const ME: (&str, &str) = ("Vy (ukázka)", "vy@kancelar.example");

fn folder(id: &str, name: &str, path: &str, wk: Option<&str>, parent: Option<&str>) -> FolderIn {
    FolderIn {
        id: id.into(),
        parent_id: parent.map(|p| p.into()),
        name: name.into(),
        path: path.into(),
        well_known: wk.map(|w| w.into()),
        total: 0,
        source: "demo".into(),
    }
}

pub fn folders() -> Vec<FolderIn> {
    vec![
        folder("demo-inbox", "Doručená pošta", "Doručená pošta", Some("inbox"), None),
        folder("demo-soud", "Soud", "Doručená pošta/Soud", None, Some("demo-inbox")),
        folder("demo-archive", "Archiv", "Archiv", Some("archive"), None),
        folder("demo-sent", "Odeslaná pošta", "Odeslaná pošta", Some("sentitems"), None),
        folder("demo-trash", "Odstraněná pošta", "Odstraněná pošta", Some("deleteditems"), None),
        folder("demo-junk", "Nevyžádaná pošta", "Nevyžádaná pošta", Some("junkemail"), None),
    ]
}

struct D {
    id: &'static str,
    folder: &'static str,
    conv: &'static str,
    days: i64,
    from: (&'static str, &'static str),
    to: &'static [(&'static str, &'static str)],
    subject: &'static str,
    body: &'static str,
    cats: &'static [&'static str],
    read: bool,
    flagged: bool,
    atts: &'static [&'static str],
}

const DVORAKOVA: (&str, &str) = ("Jana Dvořáková", "dvorakova@realitka-praha.example");
const NOVAK_UCT: (&str, &str) = ("Stavby Novák s.r.o. – účtárna", "ucetni@stavbynovak.example");
const SOUD: (&str, &str) = ("Okresní soud Liberec – podatelna", "podatelna@soud-liberec.example");
const SVOBODA: (&str, &str) = ("Petr Svoboda", "petr.svoboda@seznam.example");
const KRAL: (&str, &str) = ("Bohumil Král", "kral@najmy.example");
const BENES: (&str, &str) = ("Mgr. Tomáš Beneš", "benes@ak-benes.example");
const ALFA: (&str, &str) = ("Alfa Invest a.s.", "office@alfainvest.example");

const DATA: &[D] = &[
    D { id: "d01", folder: "demo-inbox", conv: "c-vinohradska", days: 2, from: DVORAKOVA, to: &[ME],
        subject: "Návrh kupní smlouvy – Vinohradská 12",
        body: "Dobrý den, pane magistře,\nv příloze zasílám návrh kupní smlouvy na byt ve Vinohradské 12. Prosím o připomínky ke smlouvě do pátku. Kupní cena bude složena do úschovy u notáře.\nS pozdravem\nJana Dvořáková",
        cats: &["Klienti/Dvořáková"], read: false, flagged: true, atts: &["Kupni_smlouva_Vinohradska_v2.docx"] },
    D { id: "d02", folder: "demo-sent", conv: "c-vinohradska", days: 1, from: ME, to: &[DVORAKOVA],
        subject: "RE: Návrh kupní smlouvy – Vinohradská 12",
        body: "Dobrý den, paní Dvořáková,\nke smlouvě mám tyto připomínky: v čl. 3 doplnit lhůtu pro uvolnění kupní ceny z úschovy, v čl. 5 prohlášení prodávajícího o právních vadách. Upravenou smlouvou se budu zabývat zítra.",
        cats: &["Klienti/Dvořáková"], read: true, flagged: false, atts: &[] },
    D { id: "d03", folder: "demo-inbox", conv: "c-faktura", days: 40, from: NOVAK_UCT, to: &[ME],
        subject: "Výzva k úhradě – faktura 2026-0117",
        body: "Upozorňujeme na neuhrazenou fakturu č. 2026-0117 ve výši 48 400 Kč, splatnou 15. 10. 2026. Prosíme o úhradu na účet uvedený na faktuře.",
        cats: &["Faktury"], read: true, flagged: false, atts: &["Faktura_2026-0117.pdf"] },
    D { id: "d04", folder: "demo-soud", conv: "c-soud", days: 20, from: SOUD, to: &[ME],
        subject: "Usnesení – sp. zn. 31 C 117/2026",
        body: "Okresní soud v Liberci rozhodl v právní věci žalobce Stavby Novák s.r.o., IČO 27845612, proti žalovanému o zaplacení 48 400 Kč s příslušenstvím takto: žalovaný se vyzývá, aby se ve lhůtě 15 dnů písemně vyjádřil k žalobě.",
        cats: &["Soud", "Klienti/Novák"], read: true, flagged: true, atts: &["Usneseni_31C117-2026.pdf"] },
    D { id: "d05", folder: "demo-inbox", conv: "c-strecha", days: 9, from: SVOBODA, to: &[ME],
        subject: "Smlouva o dilo - rekonstrukce strechy",
        body: "Dobry den, posilam smlouvu o dilo na rekonstrukci strechy, prosim o kontrolu smlouvy do stredy. Zhotovitel chce zalohu 30 %.",
        cats: &["Klienti/Svoboda"], read: false, flagged: false, atts: &["SoD_strecha.docx"] },
    D { id: "d06", folder: "demo-inbox", conv: "c-najem", days: 15, from: KRAL, to: &[ME],
        subject: "Nájemní smlouva – prodloužení nájmu",
        body: "Dobrý den, zasílám dodatek č. 3 k nájemní smlouvě. Jde o prodloužení doby nájmu do 31. 12. 2029 a opci na dalších pět let.",
        cats: &["Klienti/Král", "Čeká na odpověď"], read: true, flagged: false, atts: &[] },
    D { id: "d07", folder: "demo-inbox", conv: "c-vh", days: 25, from: ALFA, to: &[ME],
        subject: "Pozvánka na valnou hromadu",
        body: "Valná hromada společnosti se koná 12. 1. 2027 v 10:00. Pořad jednání: schválení řádné účetní závěrky, rozhodnutí o rozdělení zisku, volba členů dozorčí rady.",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d08", folder: "demo-inbox", conv: "c-pm", days: 5, from: ("Lucie Malá", "lucie.mala@email.example"), to: &[ME],
        subject: "Plná moc – podpis",
        body: "Dobrý den, plnou moc jsem podepsala, ověření podpisu proběhne ve čtvrtek v kanceláři.",
        cats: &[], read: false, flagged: false, atts: &["Plna_moc_Mala.pdf"] },
    D { id: "d09", folder: "demo-inbox", conv: "c-news", days: 3, from: ("Právní novinky", "newsletter@pravni.example"), to: &[ME],
        subject: "Newsletter: Novinky v insolvenčním právu",
        body: "Přinášíme přehled změn insolvenčního zákona a nové judikatury Nejvyššího soudu k přezkumu pohledávek.",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d10", folder: "demo-sent", conv: "c-fakt-ven", days: 6, from: ME, to: &[("Klient", "klient@firma.example")],
        subject: "Faktura za právní služby – listopad 2026",
        body: "Dobrý den, v příloze zasílám fakturu za právní služby poskytnuté v listopadu 2026.",
        cats: &["Faktury"], read: true, flagged: false, atts: &["Faktura_2026_11.pdf"] },
    D { id: "d11", folder: "demo-inbox", conv: "c-zastava", days: 12, from: BENES, to: &[ME],
        subject: "Zástavní smlouva k podílu – připomínky",
        body: "Kolego, k zástavní smlouvě mám připomínky: zástavní právo k podílu ve společnosti vzniká zápisem do obchodního rejstříku, potřebujeme souhlas valné hromady.",
        cats: &["Klienti/Novák"], read: true, flagged: false, atts: &[] },
    D { id: "d12", folder: "demo-soud", conv: "c-soud", days: 4, from: SOUD, to: &[ME],
        subject: "Termín jednání – 31 C 117/2026",
        body: "Jednání ve věci sp. zn. 31 C 117/2026 se odročuje na 20. 1. 2027 v 9:00, jednací síň č. 15.",
        cats: &["Soud"], read: false, flagged: true, atts: &[] },
    D { id: "d13", folder: "demo-archive", conv: "c-obed", days: 60, from: ("Karel", "karel@kamaradi.example"), to: &[ME],
        subject: "Re: oběd",
        body: "Zítra ve 12 v kantýně?",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d14", folder: "demo-archive", conv: "c-dane", days: 300, from: ("Ing. Eva Veselá", "vesela@dane.example"), to: &[ME],
        subject: "Doklady k daňovému přiznání",
        body: "Dobrý den, posílám přehled příjmů za rok 2025 a seznam dokladů, které ještě potřebuji.",
        cats: &[], read: true, flagged: false, atts: &["Prehled_prijmu_2025.xlsx"] },
    D { id: "d15", folder: "demo-inbox", conv: "c-alfa-podpis", days: 8, from: ALFA, to: &[ME],
        subject: "Smlouvy k podpisu – Alfa Invest",
        body: "Posíláme smlouvy k podpisu: smlouvu o převodu podílu a rozhodnutí jediného společníka.",
        cats: &["K podpisu"], read: false, flagged: false, atts: &["Smlouva_o_prevodu_podilu.pdf"] },
    D { id: "d16", folder: "demo-junk", conv: "c-spam", days: 2, from: ("Výherní oddělení", "promo@vyhra.example"), to: &[ME],
        subject: "Vyhrál jste telefon!",
        body: "Gratulujeme, vyhrál jste. Stačí potvrdit smlouvu o výhře.",
        cats: &[], read: false, flagged: false, atts: &[] },
    D { id: "d17", folder: "demo-trash", conv: "c-garaz", days: 100, from: SVOBODA, to: &[ME],
        subject: "Stará smlouva o nájmu garáže",
        body: "Smlouva o nájmu garáže je už neplatná, můžete ji smazat.",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d18", folder: "demo-inbox", conv: "c-kontrola", days: 10, from: SVOBODA, to: &[ME],
        subject: "Kontrola smluv pred podpisem",
        body: "Smlouvy jsem prosel, nasel jsem chybu v cl. 5 u smluvni pokuty.",
        cats: &["Klienti/Svoboda"], read: true, flagged: false, atts: &[] },
    D { id: "d19", folder: "demo-sent", conv: "c-soud", days: 18, from: ME, to: &[SOUD],
        subject: "Žádost o prodloužení lhůty – 31 C 117/2026",
        body: "Žádám o prodloužení lhůty k vyjádření ve věci sp. zn. 31 C 117/2026 o 15 dnů z důvodu rozsáhlosti podkladů.",
        cats: &["Soud"], read: true, flagged: false, atts: &[] },
    D { id: "d20", folder: "demo-inbox", conv: "c-isds", days: 30, from: ("Datová schránka", "notifikace@isds.example"), to: &[ME],
        subject: "Nová datová zpráva od finančního úřadu",
        body: "Do Vaší datové schránky byla dodána zpráva, č. j. 245/2026-FÚ, věc: výzva k podání dodatečného daňového přiznání.",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d21", folder: "demo-inbox", conv: "c-narovnani", days: 7, from: BENES, to: &[ME],
        subject: "Dohoda o narovnání – finální verze",
        body: "V příloze finální verze dohody o narovnání. Klient Stavby Novák s.r.o. souhlasí, podpis možný příští týden.",
        cats: &["Klienti/Novák", "K podpisu"], read: false, flagged: false, atts: &["Dohoda_o_narovnani_final.docx"] },
    D { id: "d22", folder: "demo-inbox", conv: "c-pacht", days: 50, from: ("Zemědělská a.s.", "info@zemedelska.example"), to: &[ME],
        subject: "Pacht pozemků u Kladna",
        body: "Navrhujeme pachtovní smlouvu na pozemky u Kladna na deset let, pachtovné splatné ročně.",
        cats: &[], read: true, flagged: false, atts: &[] },
    D { id: "d23", folder: "demo-inbox", conv: "c-ocjih", days: 22, from: KRAL, to: &[ME],
        subject: "Nájem nebytových prostor – OC Jih",
        body: "Nájemce v OC Jih požaduje slevu z nájemného kvůli rekonstrukci parkoviště.",
        cats: &["Klienti/Král"], read: true, flagged: false, atts: &[] },
    D { id: "d24", folder: "demo-inbox", conv: "c-faktura", days: 11, from: NOVAK_UCT, to: &[ME],
        subject: "Upomínka: faktura 2026-0117 po splatnosti",
        body: "Faktura č. 2026-0117 je 30 dní po splatnosti. Prosíme o neprodlenou úhradu.",
        cats: &["Faktury"], read: false, flagged: false, atts: &[] },
];

fn addr(a: (&str, &str)) -> Addr {
    Addr::new(a.0, a.1)
}

pub fn messages(now: i64) -> Vec<(MessageIn, Vec<AttachmentInfo>)> {
    DATA.iter()
        .enumerate()
        .map(|(i, d)| {
            let received = now - d.days * 86_400 - (i as i64 % 7) * 3_600;
            let m = MessageIn {
                graph_id: d.id.into(),
                folder_id: d.folder.into(),
                conversation_id: Some(d.conv.into()),
                internet_id: Some(format!("<{}@demo.example>", d.id)),
                subject: d.subject.into(),
                from: addr(d.from),
                to: d.to.iter().map(|a| addr(*a)).collect(),
                cc: vec![],
                bcc: vec![],
                received,
                sent: Some(received),
                is_read: d.read,
                flagged: d.flagged,
                has_att: !d.atts.is_empty(),
                importance: "normal".into(),
                categories: d.cats.iter().map(|c| c.to_string()).collect(),
                preview: d.body.chars().take(200).collect(),
                body: Some(d.body.into()),
                web_link: None,
                size: Some(d.body.len() as i64 + 40_000 * d.atts.len() as i64),
                source: "demo".into(),
            };
            let atts = d
                .atts
                .iter()
                .map(|n| AttachmentInfo { name: n.to_string(), size: Some(40_000), content_type: None })
                .collect();
            (m, atts)
        })
        .collect()
}

/// Naplní úložiště ukázkovou schránkou.
pub fn load(store: &mut Store, now: i64) -> Result<()> {
    for f in folders() {
        store.upsert_folder(&f)?;
    }
    let msgs = messages(now);
    let plain: Vec<MessageIn> = msgs.iter().map(|(m, _)| m.clone()).collect();
    store.apply_batch(&plain, &[], None)?;
    for (m, atts) in &msgs {
        if !atts.is_empty() {
            store.set_attachments(&m.graph_id, atts)?;
        }
    }
    store.meta_set("account", "Ukázková schránka")?;
    Ok(())
}

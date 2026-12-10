//! Datový model pošty z Outlooku nezávislý na platformě a převody hodnot.

use serde::{Deserialize, Serialize};

/// Odkaz na položku v Outlooku: EntryID a StoreID (šestnáctkově).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRef {
    pub entry_id: String,
    /// Prázdný = výchozí úložiště (vlastní schránka).
    pub store_id: String,
}

/// Poštovní složka v Outlooku.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OlFolder {
    pub entry_id: String,
    pub store_id: String,
    pub parent_id: Option<String>,
    pub name: String,
    /// Cesta pro zobrazení, např. „Doručená pošta/Soud“; u jiných úložišť s jejich názvem na začátku.
    pub path: String,
    /// inbox, sentitems, drafts, deleteditems, junkemail, outbox, archive
    pub well_known: Option<String>,
    pub item_count: i64,
    /// Otisk stavu složky (počet položek a čas poslední změny); `None` = nelze zjistit.
    pub state: Option<String>,
    /// "outlook" = schránka, "pst:<název>" = datový soubor.
    pub source: String,
}

/// Řádek tabulky složky: údaje o zprávě bez textu.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OlRow {
    pub entry_id: String,
    pub subject: String,
    pub sender_name: String,
    /// Adresa SMTP, je-li známá (jinak prázdná).
    pub sender_email: String,
    /// Jména adresátů oddělená středníkem (Outlook je tak zobrazuje).
    pub to_display: String,
    pub cc_display: String,
    pub received: Option<i64>,
    pub sent: Option<i64>,
    pub modified: Option<i64>,
    pub unread: bool,
    pub has_att: bool,
    pub flagged: bool,
    /// 0 nízká, 1 normální, 2 vysoká
    pub importance: i64,
    pub size: Option<i64>,
    pub categories: Vec<String>,
    pub message_class: String,
    pub internet_id: Option<String>,
    pub conversation_id: Option<String>,
}

impl OlRow {
    /// Otisk měnitelného stavu zprávy (poslední změna, přečtení, příznak, důležitost, kategorie).
    pub fn version(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}",
            self.modified.unwrap_or(0),
            self.unread as u8,
            self.flagged as u8,
            self.importance,
            self.categories.join("\u{1f}")
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OlAddr {
    pub name: String,
    pub addr: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct OlAttachment {
    pub name: String,
    pub size: Option<i64>,
}

/// Text zprávy, úplní adresáti a přílohy (načítá se dodatečně, po jednotlivých zprávách).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OlDetails {
    pub entry_id: String,
    /// Položku se nepodařilo načíst (např. mezitím byla přesunuta).
    pub error: Option<String>,
    pub body: String,
    pub sender_email: Option<String>,
    pub to: Vec<OlAddr>,
    pub cc: Vec<OlAddr>,
    pub bcc: Vec<OlAddr>,
    pub attachments: Vec<OlAttachment>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StoreInfo {
    pub name: String,
    pub kind: String,
    pub file: Option<String>,
}

/// Údaje pro přehled „Diagnostika“.
#[derive(Debug, Clone, Default, Serialize)]
pub struct OutlookInfo {
    pub version: String,
    pub profile: String,
    pub stores: Vec<StoreInfo>,
}

/// Zdroj pošty pro synchronizaci (Outlook, v testech náhrada).
pub trait MailSource {
    /// Požádá Outlook o odeslání a přijetí, aby stáhl novou poštu.
    fn refresh(&self) -> anyhow::Result<()>;
    fn folders(&self) -> anyhow::Result<Vec<OlFolder>>;
    fn rows(&self, folder: &OlFolder) -> anyhow::Result<Vec<OlRow>>;
    fn details(&self, items: &[ItemRef]) -> anyhow::Result<Vec<OlDetails>>;
}

// ---------- převody hodnot ----------

/// Datum OLE Automation (dny od 30. 12. 1899; Outlook je u vlastností MAPI vrací v UTC)
/// na unixový čas. Outlook používá 1. 1. 4501 jako „bez data“.
pub fn ole_date_to_unix(d: f64) -> Option<i64> {
    if !d.is_finite() || d <= 1.0 || d >= 949_998.0 {
        return None;
    }
    Some(((d - 25_569.0) * 86_400.0).round() as i64)
}

/// Kategorie z textu Outlooku („Soud, Klienti/Novák“ nebo se středníkem).
pub fn split_categories(s: &str) -> Vec<String> {
    let sep = if s.contains(';') { ';' } else { ',' };
    s.split(sep).map(|c| c.trim()).filter(|c| !c.is_empty()).map(|c| c.to_string()).collect()
}

/// Jména adresátů ze zobrazovaného řetězce („Jan Novák; Eva Malá“).
pub fn split_display_names(s: &str) -> Vec<OlAddr> {
    s.split(';')
        .map(|n| n.trim())
        .filter(|n| !n.is_empty())
        .map(|n| OlAddr { name: n.to_string(), addr: String::new() })
        .collect()
}

/// Bajty šestnáctkově velkými písmeny (tak Outlook zapisuje EntryID).
pub fn hex_upper(bytes: &[u8]) -> String {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(H[(b >> 4) as usize] as char);
        s.push(H[(b & 15) as usize] as char);
    }
    s
}

/// Vypadá řetězec jako EntryID (šestnáctkové číslo rozumné délky)?
pub fn is_hex_id(s: &str) -> bool {
    s.len() >= 40 && s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// PR_MESSAGE_FLAGS: (přečteno, má přílohu).
pub fn message_flags(flags: i64) -> (bool, bool) {
    (flags & 0x1 != 0, flags & 0x10 != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn datum_ole() {
        // 1. 1. 1970 00:00 UTC
        assert_eq!(ole_date_to_unix(25_569.0), Some(0));
        // 7. 12. 2026 12:00 UTC = 46 363,5
        assert_eq!(ole_date_to_unix(46_363.5), Some(1_796_644_800));
        // Outlook „bez data“ (1. 1. 4501)
        assert_eq!(ole_date_to_unix(949_998.0), None);
        assert_eq!(ole_date_to_unix(0.0), None);
    }

    #[test]
    fn kategorie_a_jmena() {
        assert_eq!(split_categories("Soud, Klienti/Novák"), vec!["Soud", "Klienti/Novák"]);
        assert_eq!(split_categories("A; B , C"), vec!["A", "B , C"]);
        assert!(split_categories("  ").is_empty());
        let v = split_display_names("Jan Novák; Eva Malá;");
        assert_eq!(v.len(), 2);
        assert_eq!(v[1].name, "Eva Malá");
    }

    #[test]
    fn identifikatory_a_priznaky() {
        assert_eq!(hex_upper(&[0x00, 0xAB, 0x10]), "00AB10");
        assert!(is_hex_id(&"0A".repeat(30)));
        assert!(!is_hex_id("Dobrý den, posílám smlouvu ke kontrole a podpisu"));
        assert_eq!(message_flags(0x11), (true, true));
        assert_eq!(message_flags(0x0), (false, false));
    }

    #[test]
    fn otisk_stavu() {
        let mut r = OlRow { modified: Some(5), categories: vec!["A".into()], ..Default::default() };
        let v1 = r.version();
        r.unread = true;
        assert_ne!(v1, r.version());
    }
}

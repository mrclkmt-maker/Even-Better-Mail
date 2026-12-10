//! Spojení s běžícím (nebo na pozadí spuštěným) klasickým Outlookem.

use super::disp::{rows_2d, Disp, Var};
use crate::diag;
use crate::model::*;
use crate::worker::Action;
use anyhow::{anyhow, bail, Result};
use std::cell::Cell;
use windows::core::{w, IUnknown, Interface};
use windows::Win32::System::Com::{
    CLSIDFromProgID, CoCreateInstance, IDispatch, CLSCTX_LOCAL_SERVER, DISPATCH_METHOD, DISPATCH_PROPERTYGET,
};
use windows::Win32::System::Ole::GetActiveObject;
use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, ASFW_ANY};

const PR_ATTR_HIDDEN: &str = "http://schemas.microsoft.com/mapi/proptag/0x10F4000B";
const PR_LOCAL_COMMIT_TIME_MAX: &str = "http://schemas.microsoft.com/mapi/proptag/0x670A0040";
const PR_SMTP_ADDRESS: &str = "http://schemas.microsoft.com/mapi/proptag/0x39FE001F";
const PR_SENDER_SMTP_ADDRESS: &str = "http://schemas.microsoft.com/mapi/proptag/0x5D01001F";
const PR_ATTACHMENT_HIDDEN: &str = "http://schemas.microsoft.com/mapi/proptag/0x7FFE000B";

// Sloupce tabulky složky (pořadí odpovídá konstantám C_*).
const COLUMNS: [&str; 18] = [
    "EntryID",
    "Subject",
    "SenderName",
    "http://schemas.microsoft.com/mapi/proptag/0x5D01001F", // adresa SMTP odesílatele
    "http://schemas.microsoft.com/mapi/proptag/0x0C1F001F", // adresa odesílatele (i X500)
    "To",
    "CC",
    "http://schemas.microsoft.com/mapi/proptag/0x0E060040", // doručeno (UTC)
    "http://schemas.microsoft.com/mapi/proptag/0x00390040", // odesláno (UTC)
    "http://schemas.microsoft.com/mapi/proptag/0x30080040", // poslední změna (UTC)
    "http://schemas.microsoft.com/mapi/proptag/0x0E070003", // příznaky zprávy
    "http://schemas.microsoft.com/mapi/proptag/0x10900003", // stav příznaku
    "http://schemas.microsoft.com/mapi/proptag/0x00170003", // důležitost
    "http://schemas.microsoft.com/mapi/proptag/0x0E080003", // velikost
    "Categories",
    "MessageClass",
    "http://schemas.microsoft.com/mapi/proptag/0x1035001F", // Message-ID
    "http://schemas.microsoft.com/mapi/proptag/0x30130102", // ID konverzace
];
const C_ENTRY: usize = 0;
const C_SUBJECT: usize = 1;
const C_SENDER_NAME: usize = 2;
const C_SENDER_SMTP: usize = 3;
const C_SENDER_EMAIL: usize = 4;
const C_TO: usize = 5;
const C_CC: usize = 6;
const C_RECEIVED: usize = 7;
const C_SENT: usize = 8;
const C_MODIFIED: usize = 9;
const C_FLAGS: usize = 10;
const C_FLAG_STATUS: usize = 11;
const C_IMPORTANCE: usize = 12;
const C_SIZE: usize = 13;
const C_CATEGORIES: usize = 14;
const C_CLASS: usize = 15;
const C_INTERNET_ID: usize = 16;
const C_CONVERSATION: usize = 17;

/// Výchozí složky Outlooku (OlDefaultFolders) a jejich význam v aplikaci.
const DEFAULT_FOLDERS: [(i32, &str); 6] = [
    (6, "inbox"),
    (5, "sentitems"),
    (16, "drafts"),
    (3, "deleteditems"),
    (23, "junkemail"),
    (4, "outbox"),
];

pub struct OutlookSession {
    app: Disp,
    ns: Disp,
    default_store: String,
    /// Zjištěné pořadí indexů v polích z Table.GetArray.
    order: Cell<Option<bool>>,
}

struct Known {
    entry_id: String,
    path: String,
    name: &'static str,
}

impl OutlookSession {
    pub fn connect() -> Result<OutlookSession> {
        let clsid = unsafe { CLSIDFromProgID(w!("Outlook.Application")) }.map_err(|_| {
            anyhow!("Klasický Outlook není v tomto počítači nainstalovaný (nový Outlook ani Outlook na webu nestačí).")
        })?;
        let mut unk: Option<IUnknown> = None;
        let running = unsafe { GetActiveObject(&clsid, None, &mut unk) }.is_ok();
        let app: IDispatch = match unk {
            Some(u) if running => u.cast()?,
            _ => {
                diag::log("Outlook neběží, spouštím ho na pozadí");
                unsafe { CoCreateInstance(&clsid, None, CLSCTX_LOCAL_SERVER) }.map_err(|e| {
                    anyhow!(
                        "Outlook se nepodařilo spustit (0x{:08X}: {}). Pokud Outlook běží jako správce, spusťte ho normálně.",
                        e.code().0 as u32,
                        e.message()
                    )
                })?
            }
        };
        let app = Disp(app);
        let ns = app.call_obj("GetNamespace", vec![Var::str("MAPI")])?;
        if !running {
            // výchozí profil, bez dialogu
            if let Err(e) = ns.call("Logon", vec![Var::missing(), Var::missing(), Var::bool(false), Var::bool(false)]) {
                diag::log(format!("Logon: {e:#}"));
            }
        }
        let default_store = ns.obj("DefaultStore").and_then(|s| s.string("StoreID")).unwrap_or_default();
        diag::log(format!("připojeno k Outlooku {}", app.string("Version").unwrap_or_default()));
        Ok(OutlookSession { app, ns, default_store, order: Cell::new(None) })
    }

    pub fn refresh(&self) -> Result<()> {
        self.ns.call("SendAndReceive", vec![Var::bool(false)]).map(|_| ())
    }

    pub fn info(&self) -> Result<OutlookInfo> {
        let version = self.app.string("Version").unwrap_or_default();
        let profile = self.ns.string("CurrentProfileName").unwrap_or_default();
        let stores = self.ns.obj("Stores")?;
        let n = stores.count()?;
        let mut v = Vec::new();
        for i in 1..=n {
            let s = match stores.item(i) {
                Ok(s) => s,
                Err(e) => {
                    diag::log(format!("úložiště č. {i}: {e:#}"));
                    continue;
                }
            };
            let mut kind = match s.int("ExchangeStoreType").unwrap_or(3) {
                0 => "schránka Exchange",
                1 => "schránka jiného uživatele",
                2 => "veřejné složky",
                4 => "další schránka Exchange",
                _ => "datový soubor",
            }
            .to_string();
            if s.boolean("IsCachedExchange").unwrap_or(false) {
                kind.push_str(", režim mezipaměti");
            }
            v.push(StoreInfo {
                name: s.string("DisplayName").unwrap_or_default(),
                kind,
                file: s.string("FilePath").ok().filter(|f| !f.is_empty()),
            });
        }
        Ok(OutlookInfo { version, profile, stores: v })
    }

    // ---------- složky ----------

    pub fn folders(&self) -> Result<Vec<OlFolder>> {
        let stores = self.ns.obj("Stores")?;
        let n = stores.count()?;
        let mut out = Vec::new();
        for i in 1..=n {
            let store = match stores.item(i) {
                Ok(s) => s,
                Err(e) => {
                    diag::log(format!("úložiště č. {i} nelze otevřít: {e:#}"));
                    continue;
                }
            };
            let name = store.string("DisplayName").unwrap_or_default();
            let store_id = store.string("StoreID").unwrap_or_default();
            let kind = store.int("ExchangeStoreType").unwrap_or(3);
            if kind == 2 {
                continue; // veřejné složky
            }
            let is_default = !self.default_store.is_empty() && store_id == self.default_store;
            let source = if kind == 3 { format!("pst:{name}") } else { "outlook".to_string() };
            let mut known = Vec::new();
            for (code, wk) in DEFAULT_FOLDERS {
                if !is_default && !matches!(wk, "deleteditems" | "junkemail") {
                    continue;
                }
                if let Ok(f) = store.call_obj("GetDefaultFolder", vec![Var::i32(code)]) {
                    known.push(Known {
                        entry_id: f.string("EntryID").unwrap_or_default(),
                        path: f.string("FolderPath").unwrap_or_default(),
                        name: wk,
                    });
                }
            }
            let root = match store.call_obj("GetRootFolder", Vec::new()) {
                Ok(r) => r,
                Err(e) => {
                    diag::log(format!("úložiště „{name}“: kořenovou složku nelze otevřít: {e:#}"));
                    continue;
                }
            };
            let prefix = if is_default { String::new() } else { name.clone() };
            let before = out.len();
            self.walk(&root, None, &prefix, &store_id, &source, &known, is_default, 0, &mut out);
            diag::log(format!("úložiště „{name}“: {} poštovních složek", out.len() - before));
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &self,
        parent: &Disp,
        parent_id: Option<&str>,
        prefix: &str,
        store_id: &str,
        source: &str,
        known: &[Known],
        is_default: bool,
        depth: usize,
        out: &mut Vec<OlFolder>,
    ) {
        if depth > 15 {
            return;
        }
        let folders = match parent.obj("Folders") {
            Ok(f) => f,
            Err(e) => {
                diag::log(format!("podsložky nelze načíst: {e:#}"));
                return;
            }
        };
        let n = folders.count().unwrap_or(0);
        for i in 1..=n {
            let f = match folders.item(i) {
                Ok(f) => f,
                Err(_) => continue,
            };
            if f.int("DefaultItemType").unwrap_or(-1) != 0 {
                continue; // kalendář, kontakty, úkoly…
            }
            if f.mapi(PR_ATTR_HIDDEN).ok().and_then(|v| v.as_bool()).unwrap_or(false) {
                continue; // skryté systémové složky
            }
            let entry_id = match f.string("EntryID") {
                Ok(e) if !e.is_empty() => e,
                _ => continue,
            };
            let name = f.string("Name").unwrap_or_default();
            let folder_path = f.string("FolderPath").unwrap_or_default();
            let path = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
            let mut well_known = known
                .iter()
                .find(|k| k.entry_id == entry_id || (!k.path.is_empty() && k.path == folder_path))
                .map(|k| k.name.to_string());
            if well_known.is_none() && is_default && depth == 0 {
                let l = name.to_lowercase();
                if l == "archive" || l == "archiv" {
                    well_known = Some("archive".into());
                }
            }
            let count = f.obj("Items").and_then(|it| it.count()).unwrap_or(0);
            let state = f.mapi(PR_LOCAL_COMMIT_TIME_MAX).ok().and_then(|v| v.as_date()).map(|t| format!("{count}:{t}"));
            out.push(OlFolder {
                entry_id: entry_id.clone(),
                store_id: store_id.to_string(),
                parent_id: parent_id.map(|p| p.to_string()),
                name,
                path: path.clone(),
                well_known,
                item_count: count,
                state,
                source: source.to_string(),
            });
            self.walk(&f, Some(&entry_id), &path, store_id, source, known, is_default, depth + 1, out);
        }
    }

    // ---------- zprávy ve složce ----------

    pub fn rows(&self, folder: &OlFolder) -> Result<Vec<OlRow>> {
        let f = self.ns.call_obj("GetFolderFromID", vec![Var::str(&folder.entry_id), Var::str(&folder.store_id)])?;
        let table = f.call_obj("GetTable", vec![Var::str(""), Var::i32(0)])?;
        let cols = table.obj("Columns")?;
        cols.call("RemoveAll", Vec::new())?;
        let mut idx: Vec<Option<usize>> = vec![None; COLUMNS.len()];
        let mut added = 0usize;
        for (i, c) in COLUMNS.iter().enumerate() {
            match cols.call("Add", vec![Var::str(c)]) {
                Ok(_) => {
                    idx[i] = Some(added);
                    added += 1;
                }
                Err(e) => diag::log(format!("sloupec {c} nelze použít: {e:#}")),
            }
        }
        if idx[C_ENTRY].is_none() {
            bail!("tabulka složky neobsahuje EntryID");
        }
        let mut out = Vec::with_capacity(folder.item_count.clamp(0, 200_000) as usize);
        if let Err(e) = self.rows_fast(&table, &idx, added, &mut out) {
            diag::log(format!("hromadné čtení složky selhalo, čtu po řádcích: {e:#}"));
            out.clear();
            table.call("MoveToStart", Vec::new())?;
            self.rows_slow(&table, &idx, &mut out)?;
        }
        Ok(out)
    }

    fn rows_fast(&self, table: &Disp, idx: &[Option<usize>], ncols: usize, out: &mut Vec<OlRow>) -> Result<()> {
        let id_eot = table.dispid("EndOfTable")?;
        let id_arr = table.dispid("GetArray")?;
        let mut order = self.order.get();
        loop {
            let eot = table.invoke_id("EndOfTable", id_eot, DISPATCH_PROPERTYGET, Vec::new())?;
            if eot.as_bool().unwrap_or(true) {
                break;
            }
            let arr = table.invoke_id("GetArray", id_arr, DISPATCH_METHOD, vec![Var::i32(500)])?;
            if arr.vt() <= 1 {
                break; // prázdná hodnota = žádné další řádky
            }
            let rows = rows_2d(&arr, ncols, &mut order)?;
            if rows.is_empty() {
                break;
            }
            for r in &rows {
                out.push(parse_row(|c| idx[c].and_then(|k| r.get(k)))?);
            }
        }
        self.order.set(order);
        Ok(())
    }

    fn rows_slow(&self, table: &Disp, idx: &[Option<usize>], out: &mut Vec<OlRow>) -> Result<()> {
        loop {
            if table.boolean("EndOfTable")? {
                break;
            }
            let row = table.call_obj("GetNextRow", Vec::new())?;
            let vals = row.call("GetValues", Vec::new())?.array_1d()?;
            out.push(parse_row(|c| idx[c].and_then(|k| vals.get(k)))?);
        }
        Ok(())
    }

    // ---------- jednotlivé zprávy ----------

    fn item(&self, it: &ItemRef) -> Result<Disp> {
        let mut args = vec![Var::str(&it.entry_id)];
        if !it.store_id.is_empty() {
            args.push(Var::str(&it.store_id));
        }
        self.ns.call_obj("GetItemFromID", args)
    }

    pub fn details(&self, items: &[ItemRef]) -> Vec<OlDetails> {
        items
            .iter()
            .map(|it| match self.detail(it) {
                Ok(d) => d,
                Err(e) => OlDetails { entry_id: it.entry_id.clone(), error: Some(format!("{e:#}")), ..Default::default() },
            })
            .collect()
    }

    fn detail(&self, it: &ItemRef) -> Result<OlDetails> {
        let item = self.item(it)?;
        let mut d = OlDetails { entry_id: it.entry_id.clone(), ..Default::default() };
        d.body = item.string("Body").unwrap_or_default();
        if let Ok(recips) = item.obj("Recipients") {
            let n = recips.count().unwrap_or(0).min(500);
            for i in 1..=n {
                let r = match recips.item(i) {
                    Ok(r) => r,
                    Err(_) => continue,
                };
                let name = r.string("Name").unwrap_or_default();
                let mut addr = r.string("Address").unwrap_or_default();
                if !addr.contains('@') {
                    if let Some(s) = r.mapi(PR_SMTP_ADDRESS).ok().and_then(|v| v.as_string()) {
                        addr = s;
                    }
                }
                if !addr.contains('@') {
                    addr.clear(); // interní adresa X500 nic neříká
                }
                let a = OlAddr { name, addr };
                match r.int("Type").unwrap_or(1) {
                    2 => d.cc.push(a),
                    3 => d.bcc.push(a),
                    _ => d.to.push(a),
                }
            }
        }
        if let Ok(atts) = item.obj("Attachments") {
            let n = atts.count().unwrap_or(0).min(300);
            for i in 1..=n {
                let a = match atts.item(i) {
                    Ok(a) => a,
                    Err(_) => continue,
                };
                if a.mapi(PR_ATTACHMENT_HIDDEN).ok().and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue; // obrázky vložené do textu
                }
                let name = a
                    .string("FileName")
                    .ok()
                    .filter(|s| !s.is_empty())
                    .or_else(|| a.string("DisplayName").ok())
                    .unwrap_or_default();
                if !name.is_empty() {
                    d.attachments.push(OlAttachment { name, size: a.int("Size").ok() });
                }
            }
        }
        let smtp = item.mapi(PR_SENDER_SMTP_ADDRESS).ok().and_then(|v| v.as_string()).filter(|s| s.contains('@'));
        d.sender_email = smtp.or_else(|| {
            item.obj("Sender")
                .and_then(|s| s.call_obj("GetExchangeUser", Vec::new()))
                .and_then(|u| u.string("PrimarySmtpAddress"))
                .ok()
                .filter(|s| s.contains('@'))
        });
        Ok(d)
    }

    pub fn html(&self, it: &ItemRef) -> Result<Option<String>> {
        let item = self.item(it)?;
        if item.int("BodyFormat").unwrap_or(2) == 1 {
            return Ok(None); // prostý text
        }
        let h = item.string("HTMLBody").unwrap_or_default();
        Ok(if h.trim().is_empty() { None } else { Some(h) })
    }

    pub fn act(&self, it: &ItemRef, action: Action) -> Result<()> {
        allow_foreground();
        let item = self.item(it)?;
        let target = match action {
            Action::Open => item,
            Action::Reply => item.call_obj("Reply", Vec::new())?,
            Action::ReplyAll => item.call_obj("ReplyAll", Vec::new())?,
            Action::Forward => item.call_obj("Forward", Vec::new())?,
        };
        show(&target)
    }

    pub fn new_message(&self) -> Result<()> {
        allow_foreground();
        let m = self.app.call_obj("CreateItem", vec![Var::i32(0)])?;
        show(&m)
    }
}

/// Zobrazí okno položky a přenese ho do popředí.
fn show(item: &Disp) -> Result<()> {
    item.call("Display", vec![Var::bool(false)])?;
    if let Ok(insp) = item.obj("GetInspector") {
        let _ = insp.call("Activate", Vec::new());
    }
    Ok(())
}

/// Dovolí Outlooku převzít popředí (jinak by okno jen blikalo na hlavním panelu).
fn allow_foreground() {
    unsafe {
        let _ = AllowSetForegroundWindow(ASFW_ANY);
    }
}

fn text(v: Option<&Var>) -> String {
    v.and_then(|v| v.as_string()).unwrap_or_default()
}

fn num(v: Option<&Var>) -> Option<i64> {
    v.and_then(|v| v.as_i64())
}

fn date(v: Option<&Var>) -> Option<i64> {
    v.and_then(|v| v.as_date()).and_then(ole_date_to_unix)
}

fn hex_of(v: Option<&Var>) -> Option<String> {
    let v = v?;
    v.as_string().or_else(|| v.as_bytes().map(|b| hex_upper(&b))).filter(|s| !s.is_empty())
}

/// Řádek tabulky na údaje o zprávě; `get(c)` vrací hodnotu logického sloupce `c`.
fn parse_row<'a>(get: impl Fn(usize) -> Option<&'a Var>) -> Result<OlRow> {
    let entry_id = hex_of(get(C_ENTRY))
        .filter(|e| is_hex_id(e))
        .ok_or_else(|| anyhow!("neplatné EntryID v tabulce složky"))?;
    let (read, has_att) = message_flags(num(get(C_FLAGS)).unwrap_or(1));
    let categories = match get(C_CATEGORIES) {
        Some(v) => match v.as_string() {
            Some(s) => split_categories(&s),
            None => v.as_strings().unwrap_or_default(),
        },
        None => Vec::new(),
    };
    let smtp = text(get(C_SENDER_SMTP));
    let raw = text(get(C_SENDER_EMAIL));
    let sender_email = if smtp.contains('@') {
        smtp
    } else if raw.contains('@') {
        raw
    } else {
        String::new()
    };
    Ok(OlRow {
        entry_id,
        subject: text(get(C_SUBJECT)),
        sender_name: text(get(C_SENDER_NAME)),
        sender_email,
        to_display: text(get(C_TO)),
        cc_display: text(get(C_CC)),
        received: date(get(C_RECEIVED)),
        sent: date(get(C_SENT)),
        modified: date(get(C_MODIFIED)),
        unread: !read,
        has_att,
        flagged: num(get(C_FLAG_STATUS)) == Some(2),
        importance: num(get(C_IMPORTANCE)).unwrap_or(1),
        size: num(get(C_SIZE)),
        categories,
        message_class: text(get(C_CLASS)),
        internet_id: Some(text(get(C_INTERNET_ID))).filter(|s| !s.is_empty()),
        conversation_id: hex_of(get(C_CONVERSATION)),
    })
}

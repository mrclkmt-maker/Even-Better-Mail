//! Synchronizace pošty z klasického Outlooku v tomto počítači do místní databáze.
//!
//! Postup: složky všech úložišť (schránka, připojené PST) → u změněných složek
//! porovnání tabulky zpráv s databází (nové, změněné, odebrané) → dodatečné
//! načtení textů, úplných adres a příloh po malých dávkách.

use crate::store::{Addr, AttachmentInfo, FolderIn, LocalState, MessageIn, Store};
use crate::sync::{update, Progress};
use anyhow::Result;
use posta_outlook::{diag, split_display_names, ItemRef, MailSource, OlAddr, OlFolder, OlRow};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Nejdelší doba dotahování textů v jednom běhu (zbytek při dalším běhu).
pub const DETAILS_BUDGET: Duration = Duration::from_secs(120);
/// Každá složka se projde nejpozději po této době, i když se nezměnil její otisk.
const RESCAN_AFTER: i64 = 30 * 60;
const DETAILS_BATCH: usize = 25;

fn importance(n: i64) -> &'static str {
    match n {
        0 => "low",
        2 => "high",
        _ => "normal",
    }
}

fn addrs(v: Vec<OlAddr>) -> Vec<Addr> {
    v.into_iter().map(|a| Addr { name: a.name, addr: a.addr }).collect()
}

/// Řádek tabulky Outlooku jako zpráva bez textu (text se doplní později).
pub fn row_to_message(r: &OlRow, f: &OlFolder) -> MessageIn {
    MessageIn {
        graph_id: r.entry_id.clone(),
        folder_id: f.entry_id.clone(),
        conversation_id: r.conversation_id.clone(),
        internet_id: r.internet_id.clone(),
        subject: r.subject.clone(),
        from: Addr { name: r.sender_name.clone(), addr: r.sender_email.clone() },
        to: addrs(split_display_names(&r.to_display)),
        cc: addrs(split_display_names(&r.cc_display)),
        bcc: Vec::new(),
        received: r.received.or(r.sent).or(r.modified).unwrap_or(0),
        sent: r.sent,
        is_read: !r.unread,
        flagged: r.flagged,
        has_att: r.has_att,
        importance: importance(r.importance).into(),
        categories: r.categories.clone(),
        preview: String::new(),
        body: None,
        web_link: None,
        size: r.size,
        source: f.source.clone(),
    }
}

fn state_of(r: &OlRow) -> LocalState {
    LocalState {
        graph_id: r.entry_id.clone(),
        is_read: !r.unread,
        flagged: r.flagged,
        importance: importance(r.importance).into(),
        categories: r.categories.clone(),
        ver: r.version(),
    }
}

fn rank(f: &OlFolder) -> u8 {
    match f.well_known.as_deref() {
        Some("inbox") => 0,
        Some("sentitems") => 1,
        Some("archive") => 2,
        Some("drafts") => 3,
        Some("outbox") => 8,
        Some("deleteditems") => 9,
        Some("junkemail") => 10,
        _ if f.source.starts_with("pst:") => 7,
        _ => 5,
    }
}

/// Záznam o posledním průchodu složkou: „otisk|čas“.
fn scan_token(f: &OlFolder, now: i64) -> String {
    format!("{}|{now}", f.state.clone().unwrap_or_else(|| format!("n:{}", f.item_count)))
}

/// Je třeba složku projít? (změnil se otisk, uplynula doba, nebo jde o doručenou poštu)
pub fn needs_scan(f: &OlFolder, previous: Option<&str>, now: i64) -> bool {
    let Some(prev) = previous else { return true };
    let Some((state, ts)) = prev.rsplit_once('|') else { return true };
    let ts: i64 = ts.parse().unwrap_or(0);
    let current = f.state.clone().unwrap_or_else(|| format!("n:{}", f.item_count));
    state != current || now - ts > RESCAN_AFTER || f.well_known.as_deref() == Some("inbox")
}

/// Výsledek průchodu složkou.
struct Scan {
    changed: usize,
    /// Zprávy, které ve složce už nejsou (smažou se až po průchodu všemi složkami,
    /// aby se přesunutá zpráva nesmazala a nenačítala znovu).
    gone: Vec<String>,
    seen: HashSet<String>,
}

/// Porovná zprávy ve složce s databází: nové uloží, změněné upraví.
fn scan_folder(src: &dyn MailSource, store: &mut Store, f: &OlFolder) -> Result<Scan> {
    let rows = src.rows(f)?;
    let known = store.versions_in_folder(&f.entry_id)?;
    let mut ups = Vec::new();
    let mut versions = Vec::new();
    let mut states = Vec::new();
    let mut moved = Vec::new();
    let mut seen = HashSet::with_capacity(rows.len());
    for r in &rows {
        if !seen.insert(r.entry_id.clone()) {
            continue;
        }
        let ver = r.version();
        match known.get(&r.entry_id) {
            Some(v) if *v == ver => {}
            Some(_) => states.push(state_of(r)),
            None if store.has_message(&r.entry_id)? => moved.push(state_of(r)),
            None => {
                ups.push(row_to_message(r, f));
                versions.push((r.entry_id.clone(), ver));
            }
        }
    }
    let gone: Vec<String> = known.keys().filter(|k| !seen.contains(*k)).cloned().collect();
    let changed = ups.len() + states.len() + moved.len();
    store.apply_batch(&ups, &[], None)?;
    store.set_versions(&versions)?;
    for m in &moved {
        store.move_message(&m.graph_id, &f.entry_id)?;
    }
    states.extend(moved);
    store.update_states(&states)?;
    Ok(Scan { changed, gone, seen })
}

/// Doplní texty, adresy a přílohy zpráv, kterým chybí (nejnovější první, s časovým limitem).
fn fill_details(
    src: &dyn MailSource,
    store: &mut Store,
    progress: &Arc<Mutex<Progress>>,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<()> {
    let start = Instant::now();
    let mut left = store.local_missing_details_count()?;
    while left > 0 && !cancel.load(Ordering::Relaxed) && start.elapsed() < budget {
        update(progress, |p| {
            p.phase = format!("Doplňuji texty zpráv (zbývá {left})");
            p.folder = String::new();
        });
        let todo = store.local_missing_details(DETAILS_BATCH)?;
        if todo.is_empty() {
            break;
        }
        let refs: Vec<ItemRef> =
            todo.iter().map(|(e, s)| ItemRef { entry_id: e.clone(), store_id: s.clone() }).collect();
        let got = src.details(&refs)?;
        let mut first_error = None;
        for d in &got {
            if let Some(e) = &d.error {
                // zprávu nelze načíst (např. mezitím přesunuta): neopakovat stále dokola
                first_error.get_or_insert_with(|| e.clone());
                store.set_local_details(&d.entry_id, "", None, None, None)?;
                continue;
            }
            let (to, cc, bcc) = (addrs(d.to.clone()), addrs(d.cc.clone()), addrs(d.bcc.clone()));
            let atts: Vec<AttachmentInfo> = d
                .attachments
                .iter()
                .map(|a| AttachmentInfo { name: a.name.clone(), size: a.size, content_type: None })
                .collect();
            store.set_local_details(&d.entry_id, &d.body, d.sender_email.as_deref(), Some((&to, &cc, &bcc)), Some(&atts))?;
        }
        for r in &refs {
            if !got.iter().any(|d| d.entry_id == r.entry_id) {
                store.set_local_details(&r.entry_id, "", None, None, None)?;
            }
        }
        if let Some(e) = first_error {
            diag::log(format!("některé zprávy nešlo načíst, např.: {e}"));
        }
        left = (left - todo.len() as i64).max(0);
        update(progress, |p| p.messages_saved += todo.len() as u64);
    }
    Ok(())
}

/// Celá synchronizace z Outlooku: složky, zprávy, texty.
pub fn sync_local(
    src: &dyn MailSource,
    store: &mut Store,
    progress: &Arc<Mutex<Progress>>,
    cancel: &AtomicBool,
) -> Result<()> {
    sync_local_with_budget(src, store, progress, cancel, DETAILS_BUDGET)
}

pub fn sync_local_with_budget(
    src: &dyn MailSource,
    store: &mut Store,
    progress: &Arc<Mutex<Progress>>,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<()> {
    update(progress, |p| {
        p.running = true;
        p.phase = "Připojuji se k Outlooku".into();
        p.error = None;
        p.folder = String::new();
        p.folders_done = 0;
        p.folders_total = 0;
        p.messages_saved = 0;
    });
    if let Err(e) = src.refresh() {
        diag::log(format!("odeslat a přijmout se nezdařilo: {e:#}"));
    }
    update(progress, |p| p.phase = "Načítám složky z Outlooku".into());
    let mut folders = src.folders()?;
    let present: HashSet<String> = folders.iter().map(|f| f.entry_id.clone()).collect();
    for id in store.local_folder_ids()? {
        if !present.contains(&id) {
            store.remove_folder(&id)?;
        }
    }
    for f in &folders {
        store.upsert_folder(&FolderIn {
            id: f.entry_id.clone(),
            parent_id: f.parent_id.clone(),
            name: f.name.clone(),
            path: f.path.clone(),
            well_known: f.well_known.clone(),
            total: f.item_count,
            source: f.source.clone(),
        })?;
        store.set_folder_store(&f.entry_id, &f.store_id)?;
    }
    folders.sort_by_key(|f| (rank(f), f.path.to_lowercase()));
    update(progress, |p| {
        p.folders_total = folders.len();
        p.phase = "Načítám poštu z Outlooku".into();
    });

    let now = chrono::Utc::now().timestamp();
    let mut scanned: Vec<&OlFolder> = Vec::new();
    let mut gone: Vec<(String, String)> = Vec::new();
    let mut seen_all: HashSet<String> = HashSet::new();
    for f in &folders {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let previous = store.delta_link(&f.entry_id)?;
        if needs_scan(f, previous.as_deref(), now) {
            update(progress, |p| p.folder = f.path.clone());
            match scan_folder(src, store, f) {
                Ok(scan) => {
                    update(progress, |p| p.messages_saved += scan.changed as u64);
                    gone.extend(scan.gone.into_iter().map(|g| (g, f.entry_id.clone())));
                    seen_all.extend(scan.seen);
                    scanned.push(f);
                }
                Err(e) => diag::log(format!("složku „{}“ nešlo načíst: {e:#}", f.path)),
            }
        }
        update(progress, |p| p.folders_done += 1);
    }
    if !cancel.load(Ordering::Relaxed) {
        // smazat jen zprávy, které nejsou v žádné z prošlých složek (jinak šlo o přesun)
        let mut by_folder: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
        for (gid, folder) in gone.into_iter().filter(|(g, _)| !seen_all.contains(g)) {
            by_folder.entry(folder).or_default().push(gid);
        }
        for (folder, gids) in &by_folder {
            store.apply_batch(&[], gids, Some(folder))?;
        }
        for f in scanned {
            store.set_delta_link(&f.entry_id, Some(&scan_token(f, now)))?;
        }
    }

    fill_details(src, store, progress, cancel, budget)?;

    let now = chrono::Utc::now().timestamp();
    store.meta_set("last_sync", &now.to_string())?;
    update(progress, |p| {
        p.running = false;
        p.phase = if cancel.load(Ordering::Relaxed) { "Přerušeno".into() } else { "Hotovo".into() };
        p.folder = String::new();
        p.last_sync = Some(now);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kdy_prochazet_slozku() {
        let f = OlFolder { state: Some("10:46000.5".into()), item_count: 10, ..Default::default() };
        assert!(needs_scan(&f, None, 1000));
        let tok = scan_token(&f, 1000);
        assert!(!needs_scan(&f, Some(&tok), 1000 + 60));
        assert!(needs_scan(&f, Some(&tok), 1000 + RESCAN_AFTER + 1));
        let g = OlFolder { state: Some("11:46000.6".into()), ..f.clone() };
        assert!(needs_scan(&g, Some(&tok), 1000 + 60));
        let inbox = OlFolder { well_known: Some("inbox".into()), ..f.clone() };
        assert!(needs_scan(&inbox, Some(&tok), 1000 + 60));
        // bez otisku: podle počtu položek
        let h = OlFolder { state: None, item_count: 3, ..Default::default() };
        let tok = scan_token(&h, 50);
        assert!(!needs_scan(&h, Some(&tok), 60));
        let h2 = OlFolder { item_count: 4, ..h.clone() };
        assert!(needs_scan(&h2, Some(&tok), 60));
    }
}

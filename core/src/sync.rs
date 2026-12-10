//! Synchronizace schránky z Microsoft 365 do místní databáze (jen čtení).

use crate::graph::{parse_message, Graph, GraphError};
use crate::store::{FolderIn, Store};
use anyhow::Result;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub running: bool,
    pub phase: String,
    pub folder: String,
    pub folders_done: usize,
    pub folders_total: usize,
    pub messages_saved: u64,
    pub last_sync: Option<i64>,
    pub error: Option<String>,
}

pub const WELL_KNOWN: [&str; 7] = ["inbox", "archive", "sentitems", "drafts", "deleteditems", "junkemail", "outbox"];

pub(crate) fn update(p: &Arc<Mutex<Progress>>, f: impl FnOnce(&mut Progress)) {
    if let Ok(mut g) = p.lock() {
        f(&mut g);
    }
}

/// Uloží obnovený obnovovací token do (šifrované) databáze.
pub fn save_token(graph: &Graph, store: &Store) -> Result<()> {
    let mut s = graph.session.lock().map_err(|_| anyhow::anyhow!("relace je nedostupná"))?;
    if s.dirty {
        if let Some(rt) = &s.tokens.refresh_token {
            store.meta_set("refresh_token", rt)?;
        }
        s.dirty = false;
    }
    Ok(())
}

fn rank(f: &FolderIn) -> u8 {
    match f.well_known.as_deref() {
        Some("inbox") => 0,
        Some("sentitems") => 1,
        Some("archive") => 2,
        Some("drafts") => 3,
        Some("outbox") => 8,
        Some("deleteditems") => 9,
        Some("junkemail") => 10,
        _ => 5,
    }
}

fn sync_folder(
    graph: &Graph,
    store: &mut Store,
    f: &FolderIn,
    progress: &Arc<Mutex<Progress>>,
    cancel: &AtomicBool,
) -> Result<()> {
    let start = Graph::delta_start_url(&f.id);
    let mut url = store.delta_link(&f.id)?.unwrap_or_else(|| start.clone());
    let mut restarted = false;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let page = match graph.delta_page(&url) {
            Ok(p) => p,
            Err(e) => {
                if let Some(g) = e.downcast_ref::<GraphError>() {
                    if g.status == 404 {
                        return Ok(()); // složka mezitím zmizela
                    }
                    let expired = g.status == 410 || g.code.to_lowercase().contains("syncstate");
                    if expired && !restarted {
                        store.set_delta_link(&f.id, None)?;
                        url = start.clone();
                        restarted = true;
                        continue;
                    }
                }
                return Err(e);
            }
        };
        let mut ups = Vec::new();
        let mut removed = Vec::new();
        for item in page["value"].as_array().cloned().unwrap_or_default() {
            match parse_message(&item, &f.id) {
                Some(Ok(m)) => ups.push(m),
                Some(Err(id)) => removed.push(id),
                None => {}
            }
        }
        let n = store.apply_batch(&ups, &removed, Some(&f.id))?;
        update(progress, |p| p.messages_saved += n as u64);
        if let Some(next) = page["@odata.nextLink"].as_str() {
            url = next.to_string();
            continue;
        }
        if let Some(delta) = page["@odata.deltaLink"].as_str() {
            store.set_delta_link(&f.id, Some(delta))?;
        }
        return Ok(());
    }
}

/// Celá synchronizace: složky, zprávy (delta), chybějící texty, názvy příloh.
pub fn sync_all(graph: &Graph, store: &mut Store, progress: &Arc<Mutex<Progress>>, cancel: &AtomicBool) -> Result<()> {
    update(progress, |p| {
        p.running = true;
        p.phase = "Načítám složky".into();
        p.error = None;
        p.folders_done = 0;
        p.messages_saved = 0;
    });

    let mut wk: HashMap<String, String> = HashMap::new();
    for name in WELL_KNOWN {
        if let Some(id) = graph.well_known_id(name)? {
            wk.insert(id, name.to_string());
        }
    }
    let mut folders = graph.all_folders()?;
    for f in folders.iter_mut() {
        f.well_known = wk.get(&f.id).cloned();
    }
    let remote: HashSet<String> = folders.iter().map(|f| f.id.clone()).collect();
    for id in store.folder_ids("m365")? {
        if !remote.contains(&id) {
            store.remove_folder(&id)?;
        }
    }
    for f in &folders {
        store.upsert_folder(f)?;
    }
    folders.sort_by_key(|f| (rank(f), f.path.to_lowercase()));
    update(progress, |p| p.folders_total = folders.len());

    for f in &folders {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        update(progress, |p| {
            p.phase = "Stahuji poštu".into();
            p.folder = f.path.clone();
        });
        sync_folder(graph, store, f, progress, cancel)?;
        save_token(graph, store)?;
        update(progress, |p| p.folders_done += 1);
    }

    update(progress, |p| {
        p.phase = "Doplňuji texty zpráv".into();
        p.folder = String::new();
    });
    while !cancel.load(Ordering::Relaxed) {
        let ids = store.missing_bodies(20)?;
        if ids.is_empty() {
            break;
        }
        let got = graph.bodies(&ids)?;
        let mut done = HashSet::new();
        for (id, body) in got {
            store.set_body(&id, &body)?;
            done.insert(id);
        }
        for id in ids.iter().filter(|i| !done.contains(*i)) {
            store.set_body(id, "")?;
        }
    }

    update(progress, |p| p.phase = "Načítám názvy příloh".into());
    let mut n = 0;
    while !cancel.load(Ordering::Relaxed) && n < 400 {
        let ids = store.messages_without_attachment_info(20)?;
        if ids.is_empty() {
            break;
        }
        for id in ids {
            let atts = graph.attachments(&id).unwrap_or_default();
            store.set_attachments(&id, &atts)?;
            n += 1;
        }
    }
    save_token(graph, store)?;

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

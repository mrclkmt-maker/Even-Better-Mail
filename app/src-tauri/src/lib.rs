//! Aplikace Even Better Mail (Tauri 2): příkazy pro rozhraní nad jádrem `posta-core`.
//!
//! Zdroj pošty: Microsoft 365 (přihlášení, registrace aplikace správcem) nebo
//! klasický Outlook v tomto počítači (bez registrace, jen Windows).

use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use posta_core::auth::{self, AuthConfig, Session, Tokens};
use posta_core::graph::Graph;
use posta_core::store::{is_local_source, Folder, Hit, Label, MessageFull, SearchOptions, SearchResult, Store};
use posta_core::{demo, keys, local, sync};
use posta_outlook::{diag, Action, ItemRef, Worker};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    tenant_id: String,
    client_id: String,
    demo: bool,
    /// "m365", "outlook" nebo prázdné (zatím nevybráno).
    #[serde(default)]
    source: String,
}

struct Inner {
    dir: PathBuf,
    config: Mutex<Config>,
    db: Mutex<Option<Store>>,
    db_error: Mutex<Option<String>>,
    session: Mutex<Option<Arc<Mutex<Session>>>>,
    progress: Arc<Mutex<sync::Progress>>,
    cancel: Arc<AtomicBool>,
    syncing: Arc<AtomicBool>,
    login_cancel: AtomicBool,
    signing_in: AtomicBool,
    outlook: Worker,
}

#[derive(Clone)]
struct AppState(Arc<Inner>);

type R<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn build() -> String {
    match option_env!("EBM_BUILD") {
        Some(b) => format!("0.1.{b}"),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

impl Inner {
    fn config_path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    /// Každý zdroj má vlastní databázi, aby se pošta z různých zdrojů nemíchala.
    fn db_path_for(&self, source: &str) -> PathBuf {
        if source == "outlook" {
            self.dir.join("outlook.db")
        } else {
            self.dir.join("posta.db")
        }
    }

    fn db_path(&self) -> PathBuf {
        let source = self.config.lock().unwrap().source.clone();
        self.db_path_for(&source)
    }

    /// "demo", "outlook" nebo "m365".
    fn source(&self) -> &'static str {
        let c = self.config.lock().unwrap();
        if c.demo {
            "demo"
        } else if c.source == "outlook" {
            "outlook"
        } else {
            "m365"
        }
    }

    fn save_config(&self) -> anyhow::Result<()> {
        let c = self.config.lock().unwrap().clone();
        std::fs::write(self.config_path(), serde_json::to_string_pretty(&c)?)?;
        Ok(())
    }

    fn open_live_store(&self) -> anyhow::Result<Store> {
        let key = keys::db_key(&self.dir)?;
        Store::open(&self.db_path(), Some(&key))
    }

    fn auth_config(&self) -> AuthConfig {
        let c = self.config.lock().unwrap();
        AuthConfig::new(&c.tenant_id, &c.client_id)
    }

    fn last_sync_from(&self, store: &Store) {
        let ls = store.meta_get("last_sync").ok().flatten().and_then(|s| s.parse().ok());
        self.progress.lock().unwrap().last_sync = ls;
    }

    /// Otevře uloženou schránku; u Microsoft 365 obnoví přihlášení z uloženého tokenu.
    fn restore_live(&self) {
        *self.db.lock().unwrap() = None;
        *self.session.lock().unwrap() = None;
        let source = self.config.lock().unwrap().source.clone();
        if source == "outlook" {
            match self.open_live_store() {
                Ok(store) => {
                    self.last_sync_from(&store);
                    *self.db.lock().unwrap() = Some(store);
                    *self.db_error.lock().unwrap() = None;
                }
                Err(e) => *self.db_error.lock().unwrap() = Some(err(e)),
            }
            return;
        }
        if !self.db_path().exists() {
            return;
        }
        match self.open_live_store() {
            Ok(store) => {
                let rt = store.meta_get("refresh_token").ok().flatten();
                let account = store.meta_get("account").ok().flatten();
                if let Some(rt) = rt {
                    let tokens = Tokens {
                        access_token: String::new(),
                        refresh_token: Some(rt),
                        expires_at: 0,
                        account,
                        name: None,
                    };
                    let s = Session::new(self.auth_config(), auth::SCOPES_READ, tokens);
                    *self.session.lock().unwrap() = Some(Arc::new(Mutex::new(s)));
                }
                self.last_sync_from(&store);
                *self.db.lock().unwrap() = Some(store);
                *self.db_error.lock().unwrap() = None;
            }
            Err(e) => *self.db_error.lock().unwrap() = Some(err(e)),
        }
    }

    fn load_demo(&self) -> anyhow::Result<()> {
        let mut s = Store::open_in_memory()?;
        demo::load(&mut s, now())?;
        *self.db.lock().unwrap() = Some(s);
        Ok(())
    }

    /// Smaže místní databázi daného zdroje (soubory DB, -wal, -shm); klíč ponechá.
    fn remove_db_files(&self, source: &str) -> anyhow::Result<()> {
        *self.db.lock().unwrap() = None;
        let base = self.db_path_for(source);
        for suffix in ["", "-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{}", base.display(), suffix));
            if p.exists() {
                std::fs::remove_file(&p)?;
            }
        }
        *self.progress.lock().unwrap() = sync::Progress::default();
        Ok(())
    }

    fn sign_in_blocking(&self, app: &AppHandle) -> anyhow::Result<String> {
        let cfg = self.auth_config();
        let open = |url: &str| -> anyhow::Result<()> {
            app.opener()
                .open_url(url, None::<&str>)
                .map_err(|e| anyhow::anyhow!("prohlížeč nelze otevřít: {e}"))
        };
        let tokens = auth::interactive_login(&cfg, auth::SCOPES_READ, &open, Duration::from_secs(300), &self.login_cancel)?;
        self.stop_sync_and_wait();
        {
            let mut c = self.config.lock().unwrap();
            c.source = "m365".into();
            c.demo = false;
        }
        *self.db.lock().unwrap() = None;
        let upn = tokens.account.clone().unwrap_or_default().to_lowercase();
        let mut store = self.open_live_store()?;
        let previous = store.meta_get("account_upn")?.unwrap_or_default();
        if !previous.is_empty() && !upn.is_empty() && previous != upn {
            // jiná schránka: stará data se s novými nesmí smíchat
            drop(store);
            self.remove_db_files("m365")?;
            store = self.open_live_store()?;
        }
        store.meta_set("account_upn", &upn)?;
        if let Some(rt) = &tokens.refresh_token {
            store.meta_set("refresh_token", rt)?;
        }
        let account = tokens.account.clone().unwrap_or_default();
        store.meta_set("account", &account)?;
        self.last_sync_from(&store);
        *self.db.lock().unwrap() = Some(store);
        *self.db_error.lock().unwrap() = None;
        *self.session.lock().unwrap() = Some(Arc::new(Mutex::new(Session::new(cfg, auth::SCOPES_READ, tokens))));
        self.save_config()?;
        diag::log("přihlášení k Microsoft 365 proběhlo");
        Ok(account)
    }

    fn stop_sync_and_wait(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        for _ in 0..600 {
            if !self.syncing.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn graph(&self) -> anyhow::Result<Graph> {
        let session = self
            .session
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Nejste přihlášen k Microsoft 365."))?;
        Graph::new(session)
    }
}

#[derive(Serialize)]
struct Status {
    configured: bool,
    demo: bool,
    signed_in: bool,
    /// Je k dispozici schránka (ukázka, Outlook nebo přihlášení k Microsoft 365)?
    connected: bool,
    source: String,
    outlook_available: bool,
    account: Option<String>,
    message_count: i64,
    progress: sync::Progress,
    db_error: Option<String>,
    tenant_id: String,
    client_id: String,
}

#[tauri::command]
fn status(state: State<AppState>) -> R<Status> {
    let i = &state.0;
    let c = i.config.lock().unwrap().clone();
    let source = i.source();
    let (account, count, open) = match i.db.lock().unwrap().as_ref() {
        Some(s) => (s.meta_get("account").ok().flatten(), s.message_count().unwrap_or(0), true),
        None => (None, 0, false),
    };
    let signed_in = i.session.lock().unwrap().is_some();
    Ok(Status {
        configured: AuthConfig::new(&c.tenant_id, &c.client_id).validate().is_ok(),
        demo: c.demo,
        signed_in,
        connected: c.demo || (source == "outlook" && open) || (source == "m365" && signed_in),
        source: source.to_string(),
        outlook_available: posta_outlook::AVAILABLE,
        account,
        message_count: count,
        progress: i.progress.lock().unwrap().clone(),
        db_error: i.db_error.lock().unwrap().clone(),
        tenant_id: c.tenant_id,
        client_id: c.client_id,
    })
}

#[tauri::command]
fn save_config(state: State<AppState>, tenant_id: String, client_id: String) -> R<()> {
    let cfg = AuthConfig::new(&tenant_id, &client_id);
    cfg.validate().map_err(err)?;
    {
        let mut c = state.0.config.lock().unwrap();
        c.tenant_id = cfg.tenant_id;
        c.client_id = cfg.client_id;
    }
    state.0.save_config().map_err(err)
}

#[tauri::command]
async fn sign_in(app: AppHandle, state: State<'_, AppState>) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<String> {
        // případné dřívější čekání na přihlášení nejprve ukončit
        inner.login_cancel.store(true, Ordering::SeqCst);
        for _ in 0..50 {
            if !inner.signing_in.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        inner.login_cancel.store(false, Ordering::SeqCst);
        inner.signing_in.store(true, Ordering::SeqCst);
        let res = inner.sign_in_blocking(&app);
        inner.signing_in.store(false, Ordering::SeqCst);
        if let Err(e) = &res {
            diag::log(format!("přihlášení k Microsoft 365: {e:#}"));
        }
        res
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(err)
}

#[tauri::command]
fn cancel_sign_in(state: State<AppState>) {
    state.0.login_cancel.store(true, Ordering::SeqCst);
}

/// Přepne zdroj pošty na klasický Outlook v tomto počítači.
#[tauri::command]
async fn use_outlook(state: State<'_, AppState>) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<String> {
        if !posta_outlook::AVAILABLE {
            anyhow::bail!("Outlook v tomto počítači je dostupný jen ve Windows.");
        }
        let info = inner.outlook.info()?;
        inner.stop_sync_and_wait();
        *inner.session.lock().unwrap() = None;
        *inner.db.lock().unwrap() = None;
        {
            let mut c = inner.config.lock().unwrap();
            c.source = "outlook".into();
            c.demo = false;
        }
        inner.save_config()?;
        let store = inner.open_live_store()?;
        let account = if info.profile.is_empty() {
            format!("Outlook {} v tomto počítači", info.version)
        } else {
            format!("Outlook {} v tomto počítači (profil {})", info.version, info.profile)
        };
        store.meta_set("account", &account)?;
        *inner.progress.lock().unwrap() = sync::Progress::default();
        inner.last_sync_from(&store);
        *inner.db.lock().unwrap() = Some(store);
        *inner.db_error.lock().unwrap() = None;
        diag::log(format!("zdroj pošty: {account}; úložišť: {}", info.stores.len()));
        Ok(account)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(err)
}

#[tauri::command]
fn sign_out(state: State<AppState>) -> R<()> {
    let i = &state.0;
    i.stop_sync_and_wait();
    if i.source() == "outlook" {
        // odpojit Outlook: data zůstávají, příště stačí znovu připojit
        i.config.lock().unwrap().source = String::new();
        i.save_config().map_err(err)?;
        *i.db.lock().unwrap() = None;
        *i.progress.lock().unwrap() = sync::Progress::default();
        return Ok(());
    }
    *i.session.lock().unwrap() = None;
    if let Some(s) = i.db.lock().unwrap().as_ref() {
        s.meta_delete("refresh_token").map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
fn start_sync(state: State<AppState>) -> R<()> {
    let inner = state.0.clone();
    let source = inner.source();
    if source == "demo" {
        return Err("V ukázkovém režimu se nesynchronizuje.".into());
    }
    let session = if source == "m365" {
        Some(inner.session.lock().unwrap().clone().ok_or("Nejste přihlášen.")?)
    } else {
        if inner.db.lock().unwrap().is_none() {
            return Err("Outlook není připojený.".into());
        }
        None
    };
    if inner.syncing.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    inner.cancel.store(false, Ordering::SeqCst);
    std::thread::spawn(move || {
        let res = (|| -> anyhow::Result<()> {
            let mut store = inner.open_live_store()?;
            match session {
                Some(session) => {
                    let graph = Graph::new(session)?;
                    if let Ok((name, mail)) = graph.me() {
                        let _ = store.meta_set("account", &format!("{name} <{mail}>"));
                    }
                    sync::sync_all(&graph, &mut store, &inner.progress, &inner.cancel)
                }
                None => local::sync_local(&inner.outlook, &mut store, &inner.progress, &inner.cancel),
            }
        })();
        if let Err(e) = res {
            let text = err(e);
            diag::log(format!("synchronizace selhala: {text}"));
            let mut p = inner.progress.lock().unwrap();
            p.running = false;
            p.phase = "Chyba".into();
            p.error = Some(text);
        }
        inner.syncing.store(false, Ordering::SeqCst);
    });
    Ok(())
}

#[tauri::command]
fn stop_sync(state: State<AppState>) {
    state.0.cancel.store(true, Ordering::SeqCst);
}

fn with_store<T>(state: &State<AppState>, f: impl FnOnce(&Store) -> anyhow::Result<T>) -> R<T> {
    let g = state.0.db.lock().unwrap();
    let s = g.as_ref().ok_or("Schránka zatím není načtená.")?;
    f(s).map_err(err)
}

#[tauri::command]
fn search(state: State<AppState>, q: String, opts: SearchOptions) -> R<SearchResult> {
    with_store(&state, |s| s.search(&q, &opts, now()))
}

#[tauri::command]
fn message(state: State<AppState>, id: i64) -> R<MessageFull> {
    with_store(&state, |s| s.message(id))
}

#[tauri::command]
fn thread(state: State<AppState>, id: i64) -> R<Vec<Hit>> {
    with_store(&state, |s| s.thread(id))
}

#[tauri::command]
fn folders(state: State<AppState>) -> R<Vec<Folder>> {
    with_store(&state, |s| s.folders())
}

#[tauri::command]
fn labels(state: State<AppState>) -> R<Vec<Label>> {
    with_store(&state, |s| s.labels())
}

/// (ID zprávy u zdroje, zdroj, StoreID, odkaz na Outlook na webu)
fn message_ref(inner: &Inner, id: i64) -> anyhow::Result<(String, String, String, Option<String>)> {
    let g = inner.db.lock().unwrap();
    let s = g.as_ref().ok_or_else(|| anyhow::anyhow!("Schránka není načtená."))?;
    let m = s.message(id)?;
    let store_id = s.local_ref(id)?.map(|r| r.1).unwrap_or_default();
    Ok((m.graph_id, m.source, store_id, m.web_link))
}

#[tauri::command]
async fn message_html(state: State<'_, AppState>, id: i64) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<String> {
        let (gid, source, store_id, _) = message_ref(&inner, id)?;
        if is_local_source(&source) {
            return inner
                .outlook
                .html(&ItemRef { entry_id: gid, store_id })?
                .ok_or_else(|| anyhow::anyhow!("Zpráva je jen prostý text; zobrazený text je úplný."));
        }
        if source != "m365" {
            anyhow::bail!("U ukázkových dat původní podoba není.");
        }
        let graph = inner.graph()?;
        let html = graph.message_html(&gid)?;
        if let Some(store) = inner.db.lock().unwrap().as_ref() {
            let _ = sync::save_token(&graph, store);
        }
        Ok(html)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(err)
}

/// Otevře zprávu v klasickém Outlooku, případně okno odpovědi či přeposlání.
/// Vrací poznámku pro uživatele (např. že se zpráva otevřela na webu).
#[tauri::command]
async fn outlook_action(app: AppHandle, state: State<'_, AppState>, id: i64, action: String) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<String> {
        let act = Action::parse(&action).ok_or_else(|| anyhow::anyhow!("neznámá akce {action}"))?;
        let (gid, source, store_id, web_link) = message_ref(&inner, id)?;
        if is_local_source(&source) {
            inner.outlook.act(&ItemRef { entry_id: gid, store_id }, act)?;
            return Ok(String::new());
        }
        if source != "m365" {
            anyhow::bail!("U ukázkových dat to nejde.");
        }
        let attempt = (|| -> anyhow::Result<()> {
            if !posta_outlook::AVAILABLE {
                anyhow::bail!("Klasický Outlook je k dispozici jen ve Windows.");
            }
            let graph = inner.graph()?;
            let entry_id = graph.outlook_entry_id(&gid)?;
            inner.outlook.act(&ItemRef { entry_id, store_id: String::new() }, act)
        })();
        match attempt {
            Ok(()) => Ok(String::new()),
            Err(e) => {
                diag::log(format!("akce v Outlooku u zprávy z Microsoft 365: {e:#}"));
                if act == Action::Open {
                    if let Some(url) = web_link.filter(|u| u.starts_with("https://outlook.")) {
                        app.opener().open_url(url, None::<&str>).map_err(|e| anyhow::anyhow!("{e}"))?;
                        return Ok("Klasický Outlook se nepodařilo použít, zpráva se otevřela v Outlooku na webu.".into());
                    }
                }
                Err(e.context("Akce v Outlooku se nezdařila (je potřeba klasický Outlook přihlášený ke stejné schránce)"))
            }
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(err)
}

#[tauri::command]
async fn outlook_new_message(state: State<'_, AppState>) -> R<()> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || inner.outlook.new_message())
        .await
        .map_err(|e| e.to_string())?
        .map_err(err)
}

/// Přehled pro řešení potíží (bez textů zpráv a hesel).
#[tauri::command]
async fn diagnostics(state: State<'_, AppState>) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> String {
        let mut out = String::new();
        let fmt_time = |t: i64| {
            chrono::DateTime::from_timestamp(t, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M:%S").to_string())
                .unwrap_or_default()
        };
        let _ = writeln!(out, "Even Better Mail {} – {} {}", build(), std::env::consts::OS, std::env::consts::ARCH);
        let source = inner.source();
        let _ = writeln!(
            out,
            "Zdroj pošty: {}",
            match source {
                "demo" => "ukázková data",
                "outlook" => "Outlook v tomto počítači",
                _ if inner.session.lock().unwrap().is_some() => "Microsoft 365 (přihlášeno)",
                _ => "Microsoft 365 (nepřihlášeno)",
            }
        );
        if let Some(s) = inner.db.lock().unwrap().as_ref() {
            let _ = writeln!(out, "Účet: {}", s.meta_get("account").ok().flatten().unwrap_or_default());
            let _ = writeln!(out, "Zpráv v počítači: {}", s.message_count().unwrap_or(0));
            if source == "outlook" {
                let _ = writeln!(out, "Zpráv bez načteného textu: {}", s.local_missing_details_count().unwrap_or(0));
            }
        }
        if let Some(e) = inner.db_error.lock().unwrap().as_ref() {
            let _ = writeln!(out, "Chyba místních dat: {e}");
        }
        {
            let p = inner.progress.lock().unwrap();
            let _ = writeln!(
                out,
                "Synchronizace: {}{}{}",
                if p.running { "probíhá – " } else { "" },
                p.phase,
                p.last_sync.map(|t| format!(", naposledy {}", fmt_time(t))).unwrap_or_default()
            );
            if let Some(e) = &p.error {
                let _ = writeln!(out, "Poslední chyba: {e}");
            }
        }
        if source == "outlook" {
            match inner.outlook.info() {
                Ok(info) => {
                    let _ = writeln!(out, "Outlook: verze {}, profil „{}“", info.version, info.profile);
                    for s in info.stores {
                        let _ = writeln!(
                            out,
                            "  úložiště: {} ({}){}",
                            s.name,
                            s.kind,
                            s.file.map(|f| format!(", soubor {f}")).unwrap_or_default()
                        );
                    }
                }
                Err(e) => {
                    let _ = writeln!(out, "Outlook: {e:#}");
                }
            }
        }
        let _ = writeln!(out, "\nZáznam událostí:");
        let lines = diag::lines();
        if lines.is_empty() {
            let _ = writeln!(out, "  (prázdný)");
        }
        for (t, line) in lines {
            let _ = writeln!(out, "{}  {line}", fmt_time(t as i64));
        }
        out
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn use_demo(state: State<AppState>) -> R<()> {
    let i = &state.0;
    i.stop_sync_and_wait();
    *i.session.lock().unwrap() = None;
    i.load_demo().map_err(err)?;
    i.config.lock().unwrap().demo = true;
    i.save_config().map_err(err)
}

#[tauri::command]
fn leave_demo(state: State<AppState>) -> R<()> {
    let i = &state.0;
    i.config.lock().unwrap().demo = false;
    i.save_config().map_err(err)?;
    i.restore_live();
    Ok(())
}

#[tauri::command]
fn wipe_local_data(state: State<AppState>) -> R<()> {
    let i = &state.0;
    i.stop_sync_and_wait();
    *i.session.lock().unwrap() = None;
    i.remove_db_files("m365").map_err(err)?;
    i.remove_db_files("outlook").map_err(err)?;
    keys::forget_db_key(&i.dir).map_err(err)?;
    *i.db_error.lock().unwrap() = None;
    {
        let mut c = i.config.lock().unwrap();
        c.demo = false;
        c.source = String::new();
    }
    i.save_config().map_err(err)
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let config: Config = std::fs::read_to_string(dir.join("config.json"))
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            let inner = Inner {
                dir,
                config: Mutex::new(config.clone()),
                db: Mutex::new(None),
                db_error: Mutex::new(None),
                session: Mutex::new(None),
                progress: Arc::new(Mutex::new(sync::Progress::default())),
                cancel: Arc::new(AtomicBool::new(false)),
                syncing: Arc::new(AtomicBool::new(false)),
                login_cancel: AtomicBool::new(false),
                signing_in: AtomicBool::new(false),
                outlook: Worker::new(),
            };
            diag::log(format!("spuštěno, verze {}", build()));
            if config.demo {
                if let Err(e) = inner.load_demo() {
                    *inner.db_error.lock().unwrap() = Some(err(e));
                }
            } else {
                inner.restore_live();
            }
            app.manage(AppState(Arc::new(inner)));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            status,
            save_config,
            sign_in,
            cancel_sign_in,
            use_outlook,
            sign_out,
            start_sync,
            stop_sync,
            search,
            message,
            thread,
            folders,
            labels,
            message_html,
            outlook_action,
            outlook_new_message,
            diagnostics,
            use_demo,
            leave_demo,
            wipe_local_data
        ])
        .run(tauri::generate_context!())
        .expect("aplikaci Even Better Mail se nepodařilo spustit");
}

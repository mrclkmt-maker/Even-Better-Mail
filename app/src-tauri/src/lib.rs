//! Aplikace Even Better Mail (Tauri 2): příkazy pro rozhraní nad jádrem `posta-core`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use posta_core::auth::{self, AuthConfig, Session, Tokens};
use posta_core::graph::Graph;
use posta_core::store::{Folder, Hit, Label, MessageFull, SearchOptions, SearchResult, Store};
use posta_core::{demo, keys, sync};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};
use tauri_plugin_opener::OpenerExt;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Config {
    tenant_id: String,
    client_id: String,
    demo: bool,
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

impl Inner {
    fn config_path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    fn db_path(&self) -> PathBuf {
        self.dir.join("posta.db")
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

    /// Otevře uloženou schránku a obnoví přihlášení z uloženého tokenu.
    fn restore_live(&self) {
        *self.db.lock().unwrap() = None;
        *self.session.lock().unwrap() = None;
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
                if let Ok(Some(ls)) = store.meta_get("last_sync") {
                    self.progress.lock().unwrap().last_sync = ls.parse().ok();
                }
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

    /// Smaže místní databázi (soubory DB, -wal, -shm); klíč ponechá.
    fn remove_db_files(&self) -> anyhow::Result<()> {
        *self.db.lock().unwrap() = None;
        for suffix in ["", "-wal", "-shm"] {
            let p = PathBuf::from(format!("{}{}", self.db_path().display(), suffix));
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
        let upn = tokens.account.clone().unwrap_or_default().to_lowercase();
        let mut store = self.open_live_store()?;
        let previous = store.meta_get("account_upn")?.unwrap_or_default();
        if !previous.is_empty() && !upn.is_empty() && previous != upn {
            // jiná schránka: stará data se s novými nesmí smíchat
            drop(store);
            self.remove_db_files()?;
            store = self.open_live_store()?;
        }
        store.meta_set("account_upn", &upn)?;
        if let Some(rt) = &tokens.refresh_token {
            store.meta_set("refresh_token", rt)?;
        }
        let account = tokens.account.clone().unwrap_or_default();
        store.meta_set("account", &account)?;
        *self.db.lock().unwrap() = Some(store);
        *self.db_error.lock().unwrap() = None;
        *self.session.lock().unwrap() = Some(Arc::new(Mutex::new(Session::new(cfg, auth::SCOPES_READ, tokens))));
        self.config.lock().unwrap().demo = false;
        self.save_config()?;
        Ok(account)
    }

    fn stop_sync_and_wait(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        for _ in 0..200 {
            if !self.syncing.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[derive(Serialize)]
struct Status {
    configured: bool,
    demo: bool,
    signed_in: bool,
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
    let (account, count) = match i.db.lock().unwrap().as_ref() {
        Some(s) => (s.meta_get("account").ok().flatten(), s.message_count().unwrap_or(0)),
        None => (None, 0),
    };
    Ok(Status {
        configured: AuthConfig::new(&c.tenant_id, &c.client_id).validate().is_ok(),
        demo: c.demo,
        signed_in: i.session.lock().unwrap().is_some(),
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

#[tauri::command]
fn sign_out(state: State<AppState>) -> R<()> {
    let i = &state.0;
    i.stop_sync_and_wait();
    *i.session.lock().unwrap() = None;
    if let Some(s) = i.db.lock().unwrap().as_ref() {
        s.meta_delete("refresh_token").map_err(err)?;
    }
    Ok(())
}

#[tauri::command]
fn start_sync(state: State<AppState>) -> R<()> {
    let inner = state.0.clone();
    if inner.config.lock().unwrap().demo {
        return Err("V ukázkovém režimu se nesynchronizuje.".into());
    }
    let session = inner.session.lock().unwrap().clone().ok_or("Nejste přihlášen.")?;
    if inner.syncing.swap(true, Ordering::SeqCst) {
        return Ok(());
    }
    inner.cancel.store(false, Ordering::SeqCst);
    std::thread::spawn(move || {
        let res = (|| -> anyhow::Result<()> {
            let graph = Graph::new(session)?;
            let mut store = inner.open_live_store()?;
            if let Ok((name, mail)) = graph.me() {
                let _ = store.meta_set("account", &format!("{name} <{mail}>"));
            }
            sync::sync_all(&graph, &mut store, &inner.progress, &inner.cancel)
        })();
        if let Err(e) = res {
            let mut p = inner.progress.lock().unwrap();
            p.running = false;
            p.phase = "Chyba".into();
            p.error = Some(err(e));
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

#[tauri::command]
async fn message_html(state: State<'_, AppState>, id: i64) -> R<String> {
    let inner = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || -> anyhow::Result<String> {
        let (gid, source) = {
            let g = inner.db.lock().unwrap();
            let s = g.as_ref().ok_or_else(|| anyhow::anyhow!("Schránka není načtená."))?;
            let m = s.message(id)?;
            (m.graph_id, m.source)
        };
        if source != "m365" {
            anyhow::bail!("Původní podoba je dostupná jen u pošty z Microsoft 365.");
        }
        let session = inner
            .session
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Nejste přihlášen."))?;
        let graph = Graph::new(session)?;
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
    i.remove_db_files().map_err(err)?;
    keys::forget_db_key(&i.dir).map_err(err)?;
    *i.db_error.lock().unwrap() = None;
    i.config.lock().unwrap().demo = false;
    i.save_config().map_err(err)
}

#[tauri::command]
fn open_in_outlook(app: AppHandle, url: String) -> R<()> {
    let ok = ["https://outlook.office.com/", "https://outlook.office365.com/", "https://outlook.live.com/"]
        .iter()
        .any(|p| url.starts_with(p));
    if !ok {
        return Err("Odkaz nevede do Outlooku na webu.".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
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
            };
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
            sign_out,
            start_sync,
            stop_sync,
            search,
            message,
            thread,
            folders,
            labels,
            message_html,
            use_demo,
            leave_demo,
            wipe_local_data,
            open_in_outlook
        ])
        .run(tauri::generate_context!())
        .expect("aplikaci Even Better Mail se nepodařilo spustit");
}

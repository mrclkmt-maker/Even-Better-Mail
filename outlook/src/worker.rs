//! Jediné vlákno, které mluví s Outlookem; ostatní mu posílají úlohy a čekají na výsledek.
//! Spojení drží po celou dobu běhu aplikace, takže Outlook spuštěný na pozadí zůstává
//! spuštěný a průběžně stahuje novou poštu.

#[cfg(windows)]
use crate::diag;
use crate::model::*;
use anyhow::{anyhow, Result};
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

#[cfg(windows)]
use crate::win::OutlookSession;
#[cfg(not(windows))]
use crate::stub::OutlookSession;

/// Co udělat se zprávou v Outlooku.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Open,
    Reply,
    ReplyAll,
    Forward,
}

impl Action {
    pub fn parse(s: &str) -> Option<Action> {
        match s {
            "open" => Some(Action::Open),
            "reply" => Some(Action::Reply),
            "replyAll" | "reply_all" => Some(Action::ReplyAll),
            "forward" => Some(Action::Forward),
            _ => None,
        }
    }
}

type Job = Box<dyn FnOnce(&mut Option<OutlookSession>) + Send>;

/// Přístup k Outlooku z libovolného vlákna aplikace.
pub struct Worker {
    tx: Mutex<Option<mpsc::Sender<Job>>>,
}

impl Default for Worker {
    fn default() -> Self {
        Worker::new()
    }
}

const SHORT: Duration = Duration::from_secs(90);
const LONG: Duration = Duration::from_secs(20 * 60);

impl Worker {
    pub fn new() -> Worker {
        Worker { tx: Mutex::new(None) }
    }

    /// Vrátí odesílač úloh; vlákno se spustí při první potřebě.
    #[cfg(windows)]
    fn sender(&self) -> Result<mpsc::Sender<Job>> {
        let mut g = self.tx.lock().map_err(|_| anyhow!("vlákno pro Outlook je nedostupné"))?;
        if let Some(tx) = g.as_ref() {
            return Ok(tx.clone());
        }
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new().name("outlook".into()).spawn(move || {
            crate::win::init_thread();
            let mut slot: Option<OutlookSession> = None;
            while let Ok(job) = rx.recv() {
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(&mut slot)));
                if r.is_err() {
                    diag::log("úloha pro Outlook skončila chybou programu; spojení se obnoví");
                    slot = None;
                }
            }
        })?;
        *g = Some(tx.clone());
        Ok(tx)
    }

    #[cfg(windows)]
    fn run<T: Send + 'static>(
        &self,
        what: &'static str,
        timeout: Duration,
        f: impl Fn(&OutlookSession) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let (rtx, rrx) = mpsc::channel();
        let job: Job = Box::new(move |slot: &mut Option<OutlookSession>| {
            let res = crate::win::with_session(slot, &f);
            if let Err(e) = &res {
                diag::log(format!("Outlook – {what}: {e:#}"));
            }
            let _ = rtx.send(res);
        });
        let tx = self.sender()?;
        if tx.send(job).is_err() {
            // vlákno skončilo; příště se spustí znovu
            if let Ok(mut g) = self.tx.lock() {
                *g = None;
            }
            return Err(anyhow!("spojení s Outlookem bylo přerušeno, zkuste to znovu"));
        }
        match rrx.recv_timeout(timeout) {
            Ok(r) => r,
            Err(mpsc::RecvTimeoutError::Timeout) => Err(anyhow!(
                "Outlook neodpovídá ({what}). Zkontrolujte, zda v Outlooku nečeká okno s dotazem nebo potvrzením."
            )),
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(anyhow!("spojení s Outlookem bylo přerušeno")),
        }
    }

    #[cfg(not(windows))]
    fn run<T: Send + 'static>(
        &self,
        _what: &'static str,
        _timeout: Duration,
        _f: impl Fn(&OutlookSession) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let _ = &self.tx;
        Err(anyhow!(crate::stub::ONLY_WINDOWS))
    }

    /// Verze Outlooku, profil a úložiště (zároveň ověří, že se lze připojit).
    pub fn info(&self) -> Result<OutlookInfo> {
        self.run("zjištění údajů o Outlooku", SHORT, |s| s.info())
    }

    /// Otevře zprávu v Outlooku, případně rovnou okno odpovědi či přeposlání.
    pub fn act(&self, item: &ItemRef, action: Action) -> Result<()> {
        let it = item.clone();
        self.run("otevření zprávy v Outlooku", SHORT, move |s| s.act(&it, action))
    }

    /// Okno nové zprávy v Outlooku (s výchozím podpisem).
    pub fn new_message(&self) -> Result<()> {
        self.run("nová zpráva v Outlooku", SHORT, |s| s.new_message())
    }

    /// Původní podoba zprávy (HTML), pokud ji zpráva má.
    pub fn html(&self, item: &ItemRef) -> Result<Option<String>> {
        let it = item.clone();
        self.run("načtení původní podoby", SHORT, move |s| s.html(&it))
    }
}

impl MailSource for Worker {
    fn refresh(&self) -> Result<()> {
        self.run("odeslat a přijmout", SHORT, |s| s.refresh())
    }

    fn folders(&self) -> Result<Vec<OlFolder>> {
        self.run("seznam složek", LONG, |s| s.folders())
    }

    fn rows(&self, folder: &OlFolder) -> Result<Vec<OlRow>> {
        let f = folder.clone();
        self.run("načtení složky", LONG, move |s| s.rows(&f))
    }

    fn details(&self, items: &[ItemRef]) -> Result<Vec<OlDetails>> {
        let v = items.to_vec();
        self.run("načtení textů zpráv", LONG, move |s| Ok(s.details(&v)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn akce() {
        assert_eq!(Action::parse("replyAll"), Some(Action::ReplyAll));
        assert_eq!(Action::parse("x"), None);
    }

    #[cfg(not(windows))]
    #[test]
    fn mimo_windows_srozumitelna_chyba() {
        let w = Worker::new();
        let e = w.info().unwrap_err().to_string();
        assert!(e.contains("Windows"), "{e}");
    }
}

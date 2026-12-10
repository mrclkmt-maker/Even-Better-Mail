//! Mimo Windows Outlook k dispozici není; tyto metody se nikdy nevolají
//! (pracovní vlákno vrátí chybu dřív), slouží jen k překladu.

use crate::model::*;
use crate::worker::Action;
use anyhow::{bail, Result};

pub const ONLY_WINDOWS: &str = "Outlook v tomto počítači je dostupný jen ve Windows.";

pub struct OutlookSession;

#[allow(dead_code)]
impl OutlookSession {
    pub fn info(&self) -> Result<OutlookInfo> {
        bail!(ONLY_WINDOWS)
    }
    pub fn act(&self, _item: &ItemRef, _action: Action) -> Result<()> {
        bail!(ONLY_WINDOWS)
    }
    pub fn new_message(&self) -> Result<()> {
        bail!(ONLY_WINDOWS)
    }
    pub fn html(&self, _item: &ItemRef) -> Result<Option<String>> {
        bail!(ONLY_WINDOWS)
    }
    pub fn refresh(&self) -> Result<()> {
        bail!(ONLY_WINDOWS)
    }
    pub fn folders(&self) -> Result<Vec<OlFolder>> {
        bail!(ONLY_WINDOWS)
    }
    pub fn rows(&self, _folder: &OlFolder) -> Result<Vec<OlRow>> {
        bail!(ONLY_WINDOWS)
    }
    pub fn details(&self, _items: &[ItemRef]) -> Vec<OlDetails> {
        Vec::new()
    }
}

//! Pošta z klasického Outlooku v tomto počítači (jen Windows).
//!
//! Aplikace čte poštu přes objektový model Outlooku (COM). Nepotřebuje registraci
//! v Microsoft Entra ani souhlas správce: vidí totéž, co má Outlook – schránku
//! i připojené datové soubory PST. Odpovědi a přeposlání otevírá v Outlooku.

pub mod diag;
pub mod model;
mod worker;

#[cfg(windows)]
mod win;
#[cfg(not(windows))]
mod stub;

pub use model::*;
pub use worker::{Action, Worker};

/// Je napojení na Outlook v tomto systému k dispozici (jen Windows)?
pub const AVAILABLE: bool = cfg!(windows);

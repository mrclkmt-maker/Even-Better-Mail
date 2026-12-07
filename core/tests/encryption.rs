//! Šifrovaná databáze: bez správného klíče ji nelze přečíst.
#![cfg(feature = "encrypt")]

use posta_core::demo;
use posta_core::store::{SearchOptions, Store};

#[test]
fn sifrovana_databaze() {
    let dir = std::env::temp_dir().join(format!("posta-enc-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("posta.db");
    let key = [7u8; 32];
    {
        let mut s = Store::open(&path, Some(&key)).unwrap();
        demo::load(&mut s, 1_800_000_000).unwrap();
        let r = s.search("117/2026", &SearchOptions::default(), 1_800_000_000).unwrap();
        assert_eq!(r.total, 3);
    }
    // obsah souboru není čitelný jako text
    let raw = std::fs::read(&path).unwrap();
    assert!(!raw.windows(7).any(|w| w == b"SQLite "), "hlavička SQLite by neměla být vidět");
    assert!(!String::from_utf8_lossy(&raw).contains("Dvořáková"));
    // špatný klíč
    assert!(Store::open(&path, Some(&[8u8; 32])).is_err());
    // správný klíč
    let s = Store::open(&path, Some(&key)).unwrap();
    assert!(s.message_count().unwrap() > 20);
    let _ = std::fs::remove_dir_all(&dir);
}

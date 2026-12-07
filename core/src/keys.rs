//! Klíč k šifrované databázi. Ve Windows je uložen ve Správci přihlašovacích údajů
//! (chráněn přihlášením uživatele Windows); jinde v souboru (jen pro vývoj).

use anyhow::{anyhow, Result};
use rand::RngCore;
use std::path::Path;

const SERVICE: &str = "cz.marcelkmet.posta";
const USER: &str = "db-key";

fn new_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut k);
    k
}

fn decode(h: &str) -> Result<[u8; 32]> {
    let v = hex::decode(h.trim())?;
    v.try_into().map_err(|_| anyhow!("klíč databáze má chybnou délku"))
}

/// Načte klíč databáze, případně vytvoří nový.
pub fn db_key(app_dir: &Path) -> Result<[u8; 32]> {
    #[cfg(windows)]
    {
        use anyhow::Context;
        let _ = app_dir;
        let entry = keyring::Entry::new(SERVICE, USER).context("úložiště klíčů Windows je nedostupné")?;
        match entry.get_password() {
            Ok(h) => decode(&h),
            Err(keyring::Error::NoEntry) => {
                let k = new_key();
                entry
                    .set_password(&hex::encode(k))
                    .context("klíč nelze uložit do Správce přihlašovacích údajů")?;
                Ok(k)
            }
            Err(e) => Err(e).context("klíč nelze načíst ze Správce přihlašovacích údajů"),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (SERVICE, USER);
        let p = app_dir.join("db.key");
        if p.exists() {
            return decode(&std::fs::read_to_string(&p)?);
        }
        std::fs::create_dir_all(app_dir)?;
        let k = new_key();
        std::fs::write(&p, hex::encode(k))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(k)
    }
}

/// Smaže klíč (při mazání místních dat).
pub fn forget_db_key(app_dir: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        let _ = app_dir;
        if let Ok(entry) = keyring::Entry::new(SERVICE, USER) {
            let _ = entry.delete_credential();
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let p = app_dir.join("db.key");
        if p.exists() {
            std::fs::remove_file(p)?;
        }
        Ok(())
    }
}

//! Krátký záznam událostí a chyb pro přehled „Diagnostika“ (bez textů zpráv).

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX: usize = 400;

static LOG: Mutex<VecDeque<(u64, String)>> = Mutex::new(VecDeque::new());

/// Zapíše řádek do záznamu (nejstarší řádky se zahazují).
pub fn log(msg: impl Into<String>) {
    let t = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    if let Ok(mut g) = LOG.lock() {
        if g.len() >= MAX {
            g.pop_front();
        }
        g.push_back((t, msg.into()));
    }
}

/// Záznamy od nejstaršího: (unixový čas, text).
pub fn lines() -> Vec<(u64, String)> {
    LOG.lock().map(|g| g.iter().cloned().collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn zaznam() {
        super::log("první");
        super::log(String::from("druhý"));
        let v = super::lines();
        assert!(v.iter().any(|(_, t)| t == "první"));
        assert!(v.iter().any(|(_, t)| t == "druhý"));
    }
}

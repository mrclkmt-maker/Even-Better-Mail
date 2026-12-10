//! Napojení na klasický Outlook přes COM (pozdní vazba přes IDispatch).

mod disp;
mod session;

pub use session::OutlookSession;

use crate::diag;
use anyhow::Result;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

/// Připraví pracovní vlákno pro COM (vícevláknový apartment; volání do Outlooku
/// se zařazují do jeho hlavního vlákna).
pub fn init_thread() {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if hr.is_err() {
        diag::log(format!("CoInitializeEx selhalo: 0x{:08X}", hr.0 as u32));
    }
}

/// Provede úlohu nad spojením s Outlookem; po ztrátě spojení (Outlook byl ukončen)
/// se jednou připojí znovu.
pub fn with_session<T>(slot: &mut Option<OutlookSession>, f: &dyn Fn(&OutlookSession) -> Result<T>) -> Result<T> {
    let mut attempt = 0;
    loop {
        if slot.is_none() {
            *slot = Some(OutlookSession::connect()?);
        }
        let res = f(slot.as_ref().expect("spojení"));
        match res {
            Err(e) if attempt == 0 && disp::is_disconnected(&e) => {
                diag::log(format!("spojení s Outlookem se přerušilo, připojuji znovu ({e:#})"));
                *slot = None;
                attempt += 1;
            }
            other => return other,
        }
    }
}

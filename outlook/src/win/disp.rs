//! Pozdní vazba COM: volání vlastností a metod podle jména (IDispatch), hodnoty VARIANT
//! a pole SAFEARRAY.

use anyhow::{anyhow, bail, Result};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::time::Duration;
use windows::core::{Interface, BSTR, GUID, PCWSTR};
use windows::Win32::Foundation::{DISP_E_EXCEPTION, DISP_E_PARAMNOTFOUND, VARIANT_BOOL};
use windows::Win32::System::Com::{
    IDispatch, DISPATCH_FLAGS, DISPATCH_METHOD, DISPATCH_PROPERTYGET, DISPPARAMS, EXCEPINFO, SAFEARRAY,
};
use windows::Win32::System::Ole::{
    SafeArrayAccessData, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound,
    SafeArrayGetVartype, SafeArrayUnaccessData,
};
use windows::Win32::System::Variant::{
    VariantClear, VARENUM, VARIANT, VARIANT_0_0, VARIANT_0_0_0, VT_ARRAY, VT_BOOL, VT_BSTR, VT_DATE, VT_DISPATCH,
    VT_ERROR, VT_I4, VT_UI1, VT_UNKNOWN, VT_VARIANT,
};

const LOCALE_USER_DEFAULT: u32 = 0x0400;

/// Chyba volání COM se zachovaným kódem HRESULT.
#[derive(Debug)]
pub struct ComError {
    pub hr: u32,
    pub what: String,
    pub text: String,
}

impl std::fmt::Display for ComError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} (0x{:08X})", self.what, self.text.trim(), self.hr)
    }
}

impl std::error::Error for ComError {}

/// Chyby, po kterých je třeba se k Outlooku připojit znovu (Outlook byl ukončen).
pub fn is_disconnected(e: &anyhow::Error) -> bool {
    e.chain().any(|c| {
        c.downcast_ref::<ComError>().is_some_and(|c| {
            matches!(
                c.hr,
                0x8001_0108 // RPC_E_DISCONNECTED
                    | 0x8001_0007 // RPC_E_SERVER_DIED
                    | 0x8001_0012 // RPC_E_SERVER_DIED_DNE
                    | 0x8007_06BA // RPC_S_SERVER_UNAVAILABLE
                    | 0x8007_06BE // RPC_S_CALL_FAILED
                    | 0x8004_01FD // CO_E_OBJNOTCONNECTED
            )
        })
    })
}

/// Outlook je zaneprázdněný (např. zobrazuje okno) – volání má smysl zopakovat.
fn is_busy(hr: u32) -> bool {
    matches!(hr, 0x8001_0001 /* RPC_E_CALL_REJECTED */ | 0x8001_010A /* RPC_E_SERVERCALL_RETRYLATER */)
}

// ---------- VARIANT ----------

/// Vlastněná hodnota VARIANT (při zániku se uvolní).
#[repr(transparent)]
pub struct Var(pub VARIANT);

impl Drop for Var {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&mut self.0);
        }
    }
}

impl Var {
    pub fn empty() -> Var {
        Var(VARIANT::default())
    }

    fn with(vt: VARENUM, set: impl FnOnce(&mut VARIANT_0_0_0)) -> Var {
        let mut v = VARIANT::default();
        unsafe {
            let inner: &mut VARIANT_0_0 = &mut v.Anonymous.Anonymous;
            inner.vt = vt;
            set(&mut inner.Anonymous);
        }
        Var(v)
    }

    pub fn i32(x: i32) -> Var {
        Var::with(VT_I4, |u| u.lVal = x)
    }

    pub fn bool(b: bool) -> Var {
        Var::with(VT_BOOL, |u| u.boolVal = VARIANT_BOOL(if b { -1 } else { 0 }))
    }

    pub fn str(s: &str) -> Var {
        Var::with(VT_BSTR, |u| u.bstrVal = ManuallyDrop::new(BSTR::from(s)))
    }

    /// Vynechaný nepovinný parametr.
    pub fn missing() -> Var {
        Var::with(VT_ERROR, |u| u.scode = DISP_E_PARAMNOTFOUND.0)
    }

    pub fn vt(&self) -> u16 {
        unsafe { self.0.Anonymous.Anonymous.vt.0 }
    }

    fn u(&self) -> &VARIANT_0_0_0 {
        unsafe { &self.0.Anonymous.Anonymous.Anonymous }
    }

    pub fn as_string(&self) -> Option<String> {
        if self.vt() == VT_BSTR.0 {
            Some(unsafe { self.u().bstrVal.to_string() })
        } else {
            None
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        let u = self.u();
        unsafe {
            Some(match self.vt() {
                2 => u.iVal as i64,
                3 => u.lVal as i64,
                4 => u.fltVal as i64,
                5 => u.dblVal as i64,
                11 => (u.boolVal.0 != 0) as i64,
                16 => u.cVal as i64,
                17 => u.bVal as i64,
                18 => u.uiVal as i64,
                19 => u.ulVal as i64,
                20 => u.llVal,
                21 => u.ullVal as i64,
                22 => u.intVal as i64,
                23 => u.uintVal as i64,
                8 => return self.as_string().and_then(|s| s.trim().parse().ok()),
                _ => return None,
            })
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        if self.vt() == VT_BOOL.0 {
            Some(unsafe { self.u().boolVal.0 != 0 })
        } else {
            self.as_i64().map(|v| v != 0)
        }
    }

    pub fn as_date(&self) -> Option<f64> {
        if self.vt() == VT_DATE.0 {
            Some(unsafe { self.u().date })
        } else {
            None
        }
    }

    pub fn as_dispatch(&self) -> Option<Disp> {
        let vt = self.vt();
        unsafe {
            if vt == VT_DISPATCH.0 {
                let d: &Option<IDispatch> = &self.u().pdispVal;
                d.clone().map(Disp)
            } else if vt == VT_UNKNOWN.0 {
                let u: &Option<windows::core::IUnknown> = &self.u().punkVal;
                u.as_ref().and_then(|u| u.cast::<IDispatch>().ok()).map(Disp)
            } else {
                None
            }
        }
    }

    fn parray(&self) -> Option<*mut SAFEARRAY> {
        if self.vt() & VT_ARRAY.0 == 0 {
            return None;
        }
        let p = unsafe { self.u().parray };
        if p.is_null() {
            None
        } else {
            Some(p)
        }
    }

    /// Binární hodnota (pole bajtů).
    pub fn as_bytes(&self) -> Option<Vec<u8>> {
        if self.vt() != (VT_ARRAY.0 | VT_UI1.0) {
            return None;
        }
        let psa = self.parray()?;
        unsafe {
            if SafeArrayGetDim(psa) != 1 {
                return None;
            }
            let (l, u) = bounds(psa, 1).ok()?;
            let n = (u - l + 1).max(0) as usize;
            let mut p: *mut c_void = std::ptr::null_mut();
            SafeArrayAccessData(psa, &mut p).ok()?;
            let out = if p.is_null() { Vec::new() } else { std::slice::from_raw_parts(p as *const u8, n).to_vec() };
            let _ = SafeArrayUnaccessData(psa);
            Some(out)
        }
    }

    /// Jednorozměrné pole hodnot (např. Row.GetValues, vícehodnotové vlastnosti).
    pub fn array_1d(&self) -> Result<Vec<Var>> {
        let psa = self.parray().ok_or_else(|| anyhow!("hodnota není pole (typ 0x{:X})", self.vt()))?;
        unsafe {
            if SafeArrayGetDim(psa) != 1 {
                bail!("pole nemá jeden rozměr");
            }
            let (l, u) = bounds(psa, 1)?;
            let base = SafeArrayGetVartype(psa).map(|v| v.0).unwrap_or(self.vt() & 0x0FFF);
            let mut out = Vec::with_capacity((u - l + 1).max(0) as usize);
            for i in l..=u {
                out.push(element(psa, &[i], base)?);
            }
            Ok(out)
        }
    }

    /// Seznam textů: pole textů nebo jediný text.
    pub fn as_strings(&self) -> Option<Vec<String>> {
        if self.vt() & VT_ARRAY.0 == 0 {
            return self.as_string().map(|s| vec![s]);
        }
        let items = self.array_1d().ok()?;
        Some(items.iter().filter_map(|v| v.as_string()).collect())
    }
}

unsafe fn bounds(psa: *const SAFEARRAY, dim: u32) -> Result<(i32, i32)> {
    Ok((SafeArrayGetLBound(psa, dim)?, SafeArrayGetUBound(psa, dim)?))
}

/// Jeden prvek pole jako VARIANT (u polí textů nebo čísel se zabalí).
unsafe fn element(psa: *const SAFEARRAY, idx: &[i32], base: u16) -> Result<Var> {
    match base {
        12 => {
            // VT_VARIANT
            let mut v = Var::empty();
            SafeArrayGetElement(psa, idx.as_ptr(), &mut v.0 as *mut VARIANT as *mut c_void)?;
            Ok(v)
        }
        8 => {
            // VT_BSTR
            let mut b = BSTR::new();
            SafeArrayGetElement(psa, idx.as_ptr(), &mut b as *mut BSTR as *mut c_void)?;
            Ok(Var::with(VT_BSTR, |u| u.bstrVal = ManuallyDrop::new(b)))
        }
        3 => {
            let mut x: i32 = 0;
            SafeArrayGetElement(psa, idx.as_ptr(), &mut x as *mut i32 as *mut c_void)?;
            Ok(Var::i32(x))
        }
        other => bail!("nepodporovaný typ prvku pole 0x{other:X}"),
    }
}

/// Dvourozměrné pole z Table.GetArray jako řádky × sloupce.
///
/// Které rozměry jsou řádky a v jakém pořadí se předávají indexy, se ověřuje za běhu
/// (podle počtu sloupců a zkušebního čtení posledního prvku); výsledek pořadí si volající
/// pamatuje v `order` pro další dávky.
pub fn rows_2d(v: &Var, ncols: usize, order: &mut Option<bool>) -> Result<Vec<Vec<Var>>> {
    if v.vt() != (VT_ARRAY.0 | VT_VARIANT.0) {
        bail!("GetArray vrátil neočekávaný typ 0x{:X}", v.vt());
    }
    let psa = v.parray().ok_or_else(|| anyhow!("GetArray vrátil prázdné pole"))?;
    unsafe {
        if SafeArrayGetDim(psa) != 2 {
            bail!("GetArray nevrátil dvourozměrné pole");
        }
        let (l1, u1) = bounds(psa, 1)?;
        let (l2, u2) = bounds(psa, 2)?;
        let n1 = (u1 - l1 + 1).max(0) as usize;
        let n2 = (u2 - l2 + 1).max(0) as usize;
        if n1 == 0 || n2 == 0 {
            return Ok(Vec::new());
        }
        // Podle dokumentace je to pole(řádek, sloupec): sloupce jsou 2. rozměr.
        let cols_dim2 = !(n1 == ncols && n2 != ncols);
        let (nrows, ncols_real, rl, cl) = if cols_dim2 { (n1, n2, l1, l2) } else { (n2, n1, l2, l1) };
        let idx = |row: i32, col: i32, swap: bool| -> [i32; 2] {
            let (d1, d2) = if cols_dim2 { (row, col) } else { (col, row) };
            if swap {
                [d2, d1]
            } else {
                [d1, d2]
            }
        };
        if order.is_none() && nrows != ncols_real {
            // index mimo rozsah vrací chybu: platné je jen jedno pořadí
            let (lr, lc) = (rl + nrows as i32 - 1, cl + ncols_real as i32 - 1);
            let plain = element(psa, &idx(lr, lc, false), 12).is_ok();
            let swapped = element(psa, &idx(lr, lc, true), 12).is_ok();
            if plain != swapped {
                *order = Some(swapped);
            }
        }
        // výchozí podle dokumentace: rgIndices[0] je pravý (poslední) rozměr
        let swap = order.unwrap_or(true);
        let mut out = Vec::with_capacity(nrows);
        for r in 0..nrows {
            let mut row = Vec::with_capacity(ncols_real);
            for c in 0..ncols_real {
                row.push(element(psa, &idx(rl + r as i32, cl + c as i32, swap), 12)?);
            }
            out.push(row);
        }
        Ok(out)
    }
}

// ---------- IDispatch ----------

/// Objekt Outlooku volaný podle jmen vlastností a metod.
#[derive(Clone)]
pub struct Disp(pub IDispatch);

fn take_excep(ex: &mut EXCEPINFO) -> (Option<String>, i32) {
    unsafe {
        if let Some(fill) = ex.pfnDeferredFillIn {
            let _ = fill(ex);
        }
        let desc = ManuallyDrop::take(&mut ex.bstrDescription);
        let _src = ManuallyDrop::take(&mut ex.bstrSource);
        let _help = ManuallyDrop::take(&mut ex.bstrHelpFile);
        let d = desc.to_string();
        let d = d.trim();
        (if d.is_empty() { None } else { Some(d.to_string()) }, ex.scode)
    }
}

impl Disp {
    pub fn dispid(&self, name: &str) -> Result<i32> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let names = [PCWSTR(wide.as_ptr())];
        let mut id = 0i32;
        unsafe { self.0.GetIDsOfNames(&GUID::zeroed(), names.as_ptr(), 1, LOCALE_USER_DEFAULT, &mut id) }.map_err(
            |e| ComError { hr: e.code().0 as u32, what: name.to_string(), text: "člen objektu nenalezen".into() },
        )?;
        Ok(id)
    }

    pub fn invoke_id(&self, name: &str, id: i32, flags: DISPATCH_FLAGS, mut args: Vec<Var>) -> Result<Var> {
        // parametry se předávají v opačném pořadí
        args.reverse();
        let params = DISPPARAMS {
            rgvarg: if args.is_empty() { std::ptr::null_mut() } else { args.as_mut_ptr() as *mut VARIANT },
            rgdispidNamedArgs: std::ptr::null_mut(),
            cArgs: args.len() as u32,
            cNamedArgs: 0,
        };
        let mut attempt = 0;
        loop {
            let mut result = Var::empty();
            let mut ex = EXCEPINFO::default();
            let mut argerr = 0u32;
            let r = unsafe {
                self.0.Invoke(
                    id,
                    &GUID::zeroed(),
                    LOCALE_USER_DEFAULT,
                    flags,
                    &params,
                    Some(&mut result.0),
                    Some(&mut ex),
                    Some(&mut argerr),
                )
            };
            let (desc, scode) = take_excep(&mut ex);
            match r {
                Ok(()) => return Ok(result),
                Err(e) => {
                    let hr = e.code().0 as u32;
                    if is_busy(hr) && attempt < 40 {
                        attempt += 1;
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    let (code, text) = if e.code() == DISP_E_EXCEPTION {
                        (if scode != 0 { scode as u32 } else { hr }, desc.unwrap_or_else(|| e.message()))
                    } else {
                        (hr, e.message())
                    };
                    return Err(ComError { hr: code, what: name.to_string(), text }.into());
                }
            }
        }
    }

    pub fn invoke(&self, name: &str, flags: DISPATCH_FLAGS, args: Vec<Var>) -> Result<Var> {
        let id = self.dispid(name)?;
        self.invoke_id(name, id, flags, args)
    }

    /// Hodnota vlastnosti.
    pub fn get(&self, name: &str) -> Result<Var> {
        self.invoke(name, DISPATCH_PROPERTYGET, Vec::new())
    }

    /// Vlastnost s parametry (např. Item(1)).
    pub fn get_with(&self, name: &str, args: Vec<Var>) -> Result<Var> {
        self.invoke(name, DISPATCH_FLAGS(DISPATCH_METHOD.0 | DISPATCH_PROPERTYGET.0), args)
    }

    /// Volání metody.
    pub fn call(&self, name: &str, args: Vec<Var>) -> Result<Var> {
        self.invoke(name, DISPATCH_METHOD, args)
    }

    pub fn obj(&self, name: &str) -> Result<Disp> {
        object(self.get(name)?, name)
    }

    pub fn call_obj(&self, name: &str, args: Vec<Var>) -> Result<Disp> {
        object(self.call(name, args)?, name)
    }

    /// Prvek kolekce (číslováno od 1).
    pub fn item(&self, index: i64) -> Result<Disp> {
        object(self.get_with("Item", vec![Var::i32(index as i32)])?, "Item")
    }

    pub fn string(&self, name: &str) -> Result<String> {
        Ok(self.get(name)?.as_string().unwrap_or_default())
    }

    pub fn int(&self, name: &str) -> Result<i64> {
        self.get(name)?.as_i64().ok_or_else(|| anyhow!("{name}: hodnota není číslo"))
    }

    pub fn boolean(&self, name: &str) -> Result<bool> {
        self.get(name)?.as_bool().ok_or_else(|| anyhow!("{name}: hodnota není ano/ne"))
    }

    pub fn count(&self) -> Result<i64> {
        self.int("Count")
    }

    /// Vlastnost MAPI přes PropertyAccessor.GetProperty (schéma „http://schemas.microsoft.com/…“).
    pub fn mapi(&self, schema: &str) -> Result<Var> {
        self.obj("PropertyAccessor")?.call("GetProperty", vec![Var::str(schema)])
    }
}

fn object(v: Var, name: &str) -> Result<Disp> {
    v.as_dispatch().ok_or_else(|| anyhow!("{name}: Outlook nevrátil objekt"))
}

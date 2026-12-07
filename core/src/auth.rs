//! Přihlášení k Microsoft 365: OAuth 2.0 (authorization code + PKCE) přes systémový
//! prohlížeč a návrat na http://localhost (port si aplikace volí sama).
//! Heslo aplikace nikdy nevidí; dostane jen přístupový a obnovovací token.

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use rand::distributions::Alphanumeric;
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Srozumitelné vysvětlení nejčastějších chyb přihlášení Microsoft Entra (kódy AADSTS).
/// Vrací číslo chyby a vysvětlení; neznámé kódy vrací `None`.
pub fn explain(message: &str) -> Option<(String, &'static str)> {
    let code: String = message.split("AADSTS").nth(1)?.chars().take_while(|c| c.is_ascii_digit()).collect();
    let hint = match code.as_str() {
        "50105" => "Váš účet není k aplikaci přiřazen. Správce ho přidá v Microsoft Entra (Enterprise applications → aplikace → Users and groups).",
        "700016" => "Aplikace s tímto ID v adresáři neexistuje. Zkontrolujte ID aplikace (klienta) a ID adresáře (tenantu).",
        "90002" => "Adresář (tenant) s tímto ID neexistuje. Zkontrolujte ID adresáře.",
        "65001" | "90094" => "Chybí souhlas správce za organizaci. Správce ho udělí v registraci aplikace (API permissions → Grant admin consent).",
        "65004" => "Souhlas s přístupem aplikace byl v prohlížeči odmítnut.",
        "50011" => "Registrace aplikace nemá správnou adresu pro návrat. Správce doplní http://localhost u platformy Mobile and desktop applications.",
        "7000218" => "Adresa pro návrat je v registraci aplikace zřejmě vedena u platformy Web. Musí být u platformy Mobile and desktop applications.",
        "50020" | "90072" => "Přihlásili jste se účtem, který do adresáře kanceláře nepatří. Zvolte pracovní účet.",
        "53003" => "Přístup blokují zásady podmíněného přístupu organizace (Conditional Access). Obraťte se na správce.",
        "700082" | "50173" | "50133" | "70000" | "50076" | "50079" => {
            "Platnost přihlášení skončila. Přihlaste se znovu (Účet → Uložit a přihlásit se)."
        }
        "50057" => "Účet je zakázaný. Obraťte se na správce.",
        "50053" => "Účet je dočasně uzamčen kvůli opakovaným pokusům o přihlášení. Zkuste to později.",
        _ => return None,
    };
    Some((code, hint))
}

/// Text chyby z přihlašovací služby: srozumitelné vysvětlení, je-li známé, jinak původní hlášení.
fn describe(error: &str, description: &str) -> String {
    let first = description.lines().next().unwrap_or("").trim();
    match explain(first) {
        Some((code, hint)) => format!("{hint} (kód AADSTS{code})"),
        None if first.is_empty() => error.to_string(),
        None => format!("{error}: {first}"),
    }
}

/// Oprávnění prototypu: jen čtení pošty.
pub const SCOPES_READ: &[&str] = &["openid", "profile", "offline_access", "User.Read", "Mail.Read"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AuthConfig {
    pub tenant_id: String,
    pub client_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    pub refresh_token: Option<String>,
    /// Unixový čas vypršení přístupového tokenu.
    pub expires_at: i64,
    pub account: Option<String>,
    pub name: Option<String>,
}

fn is_guid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

impl AuthConfig {
    pub fn new(tenant_id: &str, client_id: &str) -> Self {
        AuthConfig { tenant_id: tenant_id.trim().to_string(), client_id: client_id.trim().to_string() }
    }

    pub fn validate(&self) -> Result<()> {
        if !is_guid(&self.client_id) {
            bail!("ID aplikace (klienta) musí mít tvar xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx");
        }
        let t = &self.tenant_id;
        if !(is_guid(t) || (t.contains('.') && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))) {
            bail!("ID adresáře (tenantu) musí mít tvar xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx nebo název domény");
        }
        Ok(())
    }

    fn endpoint(&self, what: &str) -> String {
        format!("https://login.microsoftonline.com/{}/oauth2/v2.0/{what}", self.tenant_id)
    }
}

fn random_string(n: usize) -> String {
    rand::thread_rng().sample_iter(&Alphanumeric).take(n).map(char::from).collect()
}

fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<i64>,
    id_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

fn id_claims(id_token: &str) -> (Option<String>, Option<String>) {
    let payload = id_token.split('.').nth(1).unwrap_or("");
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')) else {
        return (None, None);
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return (None, None);
    };
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
    (s("preferred_username").or_else(|| s("upn")), s("name"))
}

fn http() -> Result<reqwest::blocking::Client> {
    Ok(reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("EvenBetterMail/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

fn token_request(cfg: &AuthConfig, form: &[(&str, &str)], previous: Option<&Tokens>) -> Result<Tokens> {
    let resp = http()?.post(cfg.endpoint("token")).form(form).send().context("Microsoft 365 nedostupný")?;
    let tr: TokenResponse = resp.json().context("neočekávaná odpověď přihlašovací služby")?;
    if let Some(err) = tr.error {
        bail!("Přihlášení odmítnuto: {}", describe(&err, &tr.error_description.unwrap_or_default()));
    }
    let access_token = tr.access_token.ok_or_else(|| anyhow!("chybí přístupový token"))?;
    let (account, name) = match &tr.id_token {
        Some(t) => id_claims(t),
        None => (previous.and_then(|p| p.account.clone()), previous.and_then(|p| p.name.clone())),
    };
    Ok(Tokens {
        access_token,
        refresh_token: tr.refresh_token.or_else(|| previous.and_then(|p| p.refresh_token.clone())),
        expires_at: chrono::Utc::now().timestamp() + tr.expires_in.unwrap_or(3600) - 120,
        account,
        name,
    })
}

const PAGE_OK: &str = "<!doctype html><meta charset=utf-8><title>Even Better Mail</title><body style=\"font-family:Segoe UI,sans-serif;padding:3em\"><h2>Přihlášení proběhlo.</h2><p>Okno můžete zavřít a vrátit se do aplikace Even Better Mail.</p>";

fn respond(mut stream: &TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

enum Callback {
    Code(String),
    Error(String),
}

fn read_callback(stream: TcpStream, state: &str) -> Option<Callback> {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut line = String::new();
    BufReader::new(&stream).read_line(&mut line).ok()?;
    let target = line.split_whitespace().nth(1)?.to_string();
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    let params: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
    let get = |k: &str| params.iter().find(|(a, _)| a == k).map(|(_, b)| b.clone());
    if let Some(err) = get("error") {
        let text = describe(&err, &get("error_description").unwrap_or_default());
        respond(&stream, "200 OK", &format!("<!doctype html><meta charset=utf-8><title>Even Better Mail</title><body style=\"font-family:Segoe UI,sans-serif;padding:3em\"><h2>Přihlášení se nezdařilo</h2><p>{}</p><p>Okno můžete zavřít a vrátit se do aplikace Even Better Mail.</p>", html_escape(&text)));
        return Some(Callback::Error(text));
    }
    match (get("code"), get("state")) {
        (Some(code), Some(st)) if st == state => {
            respond(&stream, "200 OK", PAGE_OK);
            Some(Callback::Code(code))
        }
        (Some(_), _) => {
            respond(&stream, "400 Bad Request", "Neplatný požadavek.");
            Some(Callback::Error("nesouhlasí kontrolní hodnota přihlášení".into()))
        }
        _ => {
            respond(&stream, "404 Not Found", "");
            None
        }
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Interaktivní přihlášení: otevře prohlížeč a počká na návrat (nejdéle `timeout`,
/// nebo dokud není nastaveno `cancel`).
pub fn interactive_login(
    cfg: &AuthConfig,
    scopes: &[&str],
    open_browser: &dyn Fn(&str) -> Result<()>,
    timeout: Duration,
    cancel: &AtomicBool,
) -> Result<Tokens> {
    cfg.validate()?;
    let v4 = TcpListener::bind("127.0.0.1:0").context("nelze otevřít místní port pro přihlášení")?;
    let port = v4.local_addr()?.port();
    let v6 = TcpListener::bind(("::1", port)).ok();
    let mut listeners = vec![v4];
    listeners.extend(v6);
    for l in &listeners {
        l.set_nonblocking(true)?;
    }
    let redirect = format!("http://localhost:{port}");
    let verifier = random_string(64);
    let state = random_string(32);
    let scope = scopes.join(" ");
    let url = url::Url::parse_with_params(
        &cfg.endpoint("authorize"),
        &[
            ("client_id", cfg.client_id.as_str()),
            ("response_type", "code"),
            ("redirect_uri", redirect.as_str()),
            ("response_mode", "query"),
            ("scope", scope.as_str()),
            ("state", state.as_str()),
            ("code_challenge", pkce_challenge(&verifier).as_str()),
            ("code_challenge_method", "S256"),
            ("prompt", "select_account"),
        ],
    )?;
    open_browser(url.as_str())?;

    let deadline = Instant::now() + timeout;
    let code = 'wait: loop {
        if cancel.load(Ordering::SeqCst) {
            bail!("Přihlášení zrušeno.");
        }
        if Instant::now() > deadline {
            bail!("Přihlášení nebylo dokončeno včas.");
        }
        for l in &listeners {
            if let Ok((stream, _)) = l.accept() {
                match read_callback(stream, &state) {
                    Some(Callback::Code(c)) => break 'wait c,
                    Some(Callback::Error(e)) => bail!("Přihlášení se nezdařilo: {e}"),
                    None => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    };

    token_request(
        cfg,
        &[
            ("client_id", cfg.client_id.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("code_verifier", verifier.as_str()),
            ("scope", scope.as_str()),
        ],
        None,
    )
}

/// Obnovení přístupového tokenu.
pub fn refresh(cfg: &AuthConfig, scopes: &[&str], previous: &Tokens) -> Result<Tokens> {
    let rt = previous.refresh_token.as_deref().ok_or_else(|| anyhow!("chybí obnovovací token, přihlaste se znovu"))?;
    let scope = scopes.join(" ");
    token_request(
        cfg,
        &[
            ("client_id", cfg.client_id.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", rt),
            ("scope", scope.as_str()),
        ],
        Some(previous),
    )
}

/// Přihlášená relace: drží tokeny a podle potřeby je obnovuje.
pub struct Session {
    pub cfg: AuthConfig,
    pub scopes: Vec<String>,
    pub tokens: Tokens,
    /// Obnovovací token se změnil a je třeba ho uložit.
    pub dirty: bool,
}

impl Session {
    pub fn new(cfg: AuthConfig, scopes: &[&str], tokens: Tokens) -> Self {
        Session { cfg, scopes: scopes.iter().map(|s| s.to_string()).collect(), tokens, dirty: false }
    }

    pub fn access_token(&mut self, force_refresh: bool) -> Result<String> {
        let now = chrono::Utc::now().timestamp();
        if force_refresh || self.tokens.access_token.is_empty() || now >= self.tokens.expires_at {
            let scopes: Vec<&str> = self.scopes.iter().map(|s| s.as_str()).collect();
            let new = refresh(&self.cfg, &scopes, &self.tokens)?;
            if new.refresh_token != self.tokens.refresh_token {
                self.dirty = true;
            }
            self.tokens = new;
        }
        Ok(self.tokens.access_token.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kontrola_identifikatoru() {
        assert!(AuthConfig::new("contoso.onmicrosoft.com", "11111111-2222-3333-4444-555555555555").validate().is_ok());
        assert!(AuthConfig::new("11111111-2222-3333-4444-555555555555", "abc").validate().is_err());
    }

    #[test]
    fn pkce_podle_rfc7636() {
        // příklad z RFC 7636, příloha B
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn vysvetleni_chyb() {
        let (code, hint) = explain("AADSTS50105: The signed in user is not assigned to a role.").unwrap();
        assert_eq!(code, "50105");
        assert!(hint.contains("není k aplikaci přiřazen"));
        assert!(explain("AADSTS99999999: neznámá").is_none());
        assert!(explain("bez kódu").is_none());
        assert!(describe("invalid_grant", "AADSTS700082: The refresh token has expired.\r\nTrace ID: x").contains("Přihlaste se znovu"));
        assert_eq!(describe("access_denied", ""), "access_denied");
        assert_eq!(describe("x", "Něco jiného\nřádek 2"), "x: Něco jiného");
    }

    #[test]
    fn zruseni_prihlaseni() {
        let cancel = AtomicBool::new(true);
        let cfg = AuthConfig::new("contoso.onmicrosoft.com", "11111111-2222-3333-4444-555555555555");
        let r = interactive_login(&cfg, SCOPES_READ, &|_| Ok(()), Duration::from_secs(5), &cancel);
        assert!(r.unwrap_err().to_string().contains("zrušeno"));
    }

    #[test]
    fn navrat_z_prohlizece() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let h = std::thread::spawn(move || {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.write_all(b"GET /?code=ABC&state=xyz HTTP/1.1\r\nHost: localhost\r\n\r\n").unwrap();
            let mut out = String::new();
            let _ = std::io::Read::read_to_string(&mut s, &mut out);
            out
        });
        let (stream, _) = l.accept().unwrap();
        match read_callback(stream, "xyz") {
            Some(Callback::Code(c)) => assert_eq!(c, "ABC"),
            _ => panic!("kód nepřišel"),
        }
        assert!(h.join().unwrap().contains("Přihlášení proběhlo"));
    }
}

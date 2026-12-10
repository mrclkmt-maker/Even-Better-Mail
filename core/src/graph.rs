//! Klient Microsoft Graph pro poštu (jen čtení v prototypu).

use crate::auth::Session;
use crate::store::{Addr, AttachmentInfo, FolderIn, MessageIn};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const BASE: &str = "https://graph.microsoft.com/v1.0";

const MESSAGE_SELECT: &str = "subject,from,toRecipients,ccRecipients,bccRecipients,receivedDateTime,sentDateTime,isRead,flag,categories,hasAttachments,importance,bodyPreview,body,conversationId,internetMessageId,parentFolderId,webLink";

/// Chyba Graphu s HTTP stavem (např. 410 = neplatný delta odkaz).
#[derive(Debug)]
pub struct GraphError {
    pub status: u16,
    pub code: String,
    pub message: String,
}

impl std::fmt::Display for GraphError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Microsoft Graph {}: {} {}", self.status, self.code, self.message)
    }
}

impl std::error::Error for GraphError {}

pub struct Graph {
    http: reqwest::blocking::Client,
    pub session: Arc<Mutex<Session>>,
}

fn seg(id: &str) -> String {
    url::form_urlencoded::byte_serialize(id.as_bytes()).collect()
}

impl Graph {
    pub fn new(session: Arc<Mutex<Session>>) -> Result<Graph> {
        let http = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(120))
            .user_agent(concat!("EvenBetterMail/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Graph { http, session })
    }

    fn token(&self, force: bool) -> Result<String> {
        self.session.lock().map_err(|_| anyhow!("relace je nedostupná"))?.access_token(force)
    }

    fn send(&self, build: &dyn Fn(&str) -> reqwest::blocking::RequestBuilder) -> Result<Value> {
        let mut force = false;
        for attempt in 0..8 {
            let token = self.token(force)?;
            let resp = match build(&token).send() {
                Ok(r) => r,
                Err(e) if attempt < 5 => {
                    std::thread::sleep(Duration::from_secs(2 + attempt as u64 * 3));
                    let _ = e;
                    continue;
                }
                Err(e) => return Err(e).context("Microsoft 365 je nedostupný"),
            };
            let status = resp.status().as_u16();
            match status {
                200..=299 => return Ok(resp.json().unwrap_or(Value::Null)),
                401 if !force => {
                    force = true;
                    continue;
                }
                429 | 503 | 504 => {
                    let wait = resp
                        .headers()
                        .get("Retry-After")
                        .and_then(|v| v.to_str().ok())
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(5 + attempt as u64 * 5);
                    std::thread::sleep(Duration::from_secs(wait.min(300)));
                    continue;
                }
                _ => {
                    let v: Value = resp.json().unwrap_or(Value::Null);
                    let code = v["error"]["code"].as_str().unwrap_or("").to_string();
                    let message = v["error"]["message"].as_str().unwrap_or("").to_string();
                    return Err(GraphError { status, code, message }.into());
                }
            }
        }
        bail!("Microsoft 365 opakovaně odmítl požadavek (přetížení), zkuste to později")
    }

    pub fn get(&self, url: &str, prefer: &str) -> Result<Value> {
        self.send(&|t| {
            let mut r = self.http.get(url).bearer_auth(t);
            if !prefer.is_empty() {
                r = r.header("Prefer", prefer);
            }
            r
        })
    }

    pub fn post(&self, url: &str, body: &Value) -> Result<Value> {
        self.send(&|t| self.http.post(url).bearer_auth(t).json(body))
    }

    /// EntryID zprávy pro klasický Outlook (šestnáctkově) z neměnného ID Graphu.
    /// Stačí stávající oprávnění User.Read.
    pub fn outlook_entry_id(&self, graph_id: &str) -> Result<String> {
        let v = self.post(
            &format!("{BASE}/me/translateExchangeIds"),
            &json!({"inputIds": [graph_id], "sourceIdType": "restImmutableEntryId", "targetIdType": "entryId"}),
        )?;
        let t = v["value"][0]["targetId"]
            .as_str()
            .ok_or_else(|| anyhow!("Microsoft 365 nevrátil identifikátor zprávy pro Outlook"))?;
        entry_id_hex(t)
    }

    pub fn me(&self) -> Result<(String, String)> {
        let v = self.get(&format!("{BASE}/me?$select=displayName,mail,userPrincipalName"), "")?;
        let name = v["displayName"].as_str().unwrap_or("").to_string();
        let mail = v["mail"].as_str().or(v["userPrincipalName"].as_str()).unwrap_or("").to_string();
        Ok((name, mail))
    }

    /// ID známé složky (inbox, archive, sentitems…); `None`, pokud neexistuje.
    pub fn well_known_id(&self, name: &str) -> Result<Option<String>> {
        match self.get(&format!("{BASE}/me/mailFolders/{name}?$select=id"), "IdType=\"ImmutableId\"") {
            Ok(v) => Ok(v["id"].as_str().map(|s| s.to_string())),
            Err(e) => match e.downcast_ref::<GraphError>() {
                Some(g) if g.status == 404 => Ok(None),
                _ => Err(e),
            },
        }
    }

    /// Všechny složky pošty včetně podsložek, s cestou „Doručená pošta/Soud“.
    pub fn all_folders(&self) -> Result<Vec<FolderIn>> {
        let mut out = Vec::new();
        let mut stack: Vec<(Option<String>, String)> = vec![(None, String::new())];
        while let Some((parent, parent_path)) = stack.pop() {
            let mut url = match &parent {
                None => format!("{BASE}/me/mailFolders?$top=250&$select=id,displayName,parentFolderId,childFolderCount,totalItemCount"),
                Some(p) => format!(
                    "{BASE}/me/mailFolders/{}/childFolders?$top=250&$select=id,displayName,parentFolderId,childFolderCount,totalItemCount",
                    seg(p)
                ),
            };
            loop {
                let v = self.get(&url, "IdType=\"ImmutableId\"")?;
                for f in v["value"].as_array().cloned().unwrap_or_default() {
                    let id = f["id"].as_str().unwrap_or("").to_string();
                    let name = f["displayName"].as_str().unwrap_or("").to_string();
                    let path = if parent_path.is_empty() { name.clone() } else { format!("{parent_path}/{name}") };
                    if f["childFolderCount"].as_i64().unwrap_or(0) > 0 {
                        stack.push((Some(id.clone()), path.clone()));
                    }
                    out.push(FolderIn {
                        id,
                        parent_id: parent.clone(),
                        name,
                        path,
                        well_known: None,
                        total: f["totalItemCount"].as_i64().unwrap_or(0),
                        source: "m365".into(),
                    });
                }
                match v["@odata.nextLink"].as_str() {
                    Some(n) => url = n.to_string(),
                    None => break,
                }
            }
        }
        Ok(out)
    }

    pub fn delta_start_url(folder_id: &str) -> String {
        format!("{BASE}/me/mailFolders/{}/messages/delta?$select={MESSAGE_SELECT}", seg(folder_id))
    }

    pub fn delta_page(&self, url: &str) -> Result<Value> {
        self.get(url, "IdType=\"ImmutableId\", odata.maxpagesize=100, outlook.body-content-type=\"text\"")
    }

    /// Původní podoba zprávy (HTML) pro zobrazení.
    pub fn message_html(&self, graph_id: &str) -> Result<String> {
        let v = self.get(
            &format!("{BASE}/me/messages/{}?$select=body", seg(graph_id)),
            "IdType=\"ImmutableId\", outlook.body-content-type=\"html\"",
        )?;
        Ok(v["body"]["content"].as_str().unwrap_or("").to_string())
    }

    pub fn attachments(&self, graph_id: &str) -> Result<Vec<AttachmentInfo>> {
        let v = self.get(
            &format!("{BASE}/me/messages/{}/attachments?$select=name,size,contentType,isInline", seg(graph_id)),
            "IdType=\"ImmutableId\"",
        )?;
        Ok(v["value"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .filter(|a| !a["isInline"].as_bool().unwrap_or(false))
            .map(|a| AttachmentInfo {
                name: a["name"].as_str().unwrap_or("").to_string(),
                size: a["size"].as_i64(),
                content_type: a["contentType"].as_str().map(|s| s.to_string()),
            })
            .collect())
    }

    /// Těla zpráv (text) dávkou až 20 požadavků.
    pub fn bodies(&self, ids: &[String]) -> Result<Vec<(String, String)>> {
        let requests: Vec<Value> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                json!({
                    "id": i.to_string(),
                    "method": "GET",
                    "url": format!("/me/messages/{}?$select=body", seg(id)),
                    "headers": {"Prefer": "IdType=\"ImmutableId\", outlook.body-content-type=\"text\""}
                })
            })
            .collect();
        let payload = json!({ "requests": requests });
        let v = self.send(&|t| self.http.post(format!("{BASE}/$batch")).bearer_auth(t).json(&payload))?;
        let mut out = Vec::new();
        for r in v["responses"].as_array().cloned().unwrap_or_default() {
            let i: usize = r["id"].as_str().and_then(|s| s.parse().ok()).unwrap_or(usize::MAX);
            if let Some(id) = ids.get(i) {
                let status = r["status"].as_u64().unwrap_or(0);
                let body = if status == 200 { body_text(&r["body"]["body"]) } else { String::new() };
                out.push((id.clone(), body));
            }
        }
        Ok(out)
    }
}

fn addr(v: &Value) -> Addr {
    Addr {
        name: v["emailAddress"]["name"].as_str().unwrap_or("").to_string(),
        addr: v["emailAddress"]["address"].as_str().unwrap_or("").to_string(),
    }
}

fn addrs(v: &Value) -> Vec<Addr> {
    v.as_array().map(|a| a.iter().map(addr).collect()).unwrap_or_default()
}

fn ts(v: &Value) -> Option<i64> {
    v.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp())
}

/// Text těla zprávy; je-li tělo v HTML, převede se na prostý text.
pub fn body_text(body: &Value) -> String {
    let content = body["content"].as_str().unwrap_or("");
    if body["contentType"].as_str() == Some("html") {
        html_to_text(content)
    } else {
        content.to_string()
    }
}

/// Jednoduchý převod HTML na text (pro index; zobrazení HTML řeší rozhraní zvlášť).
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let lower = html.to_ascii_lowercase();
    let mut i = 0usize;
    let bytes = html.as_bytes();
    while i < html.len() {
        if bytes[i] == b'<' {
            let rest = &lower[i..];
            for skip in ["<script", "<style", "<head"] {
                if rest.starts_with(skip) {
                    let end_tag = format!("</{}", &skip[1..]);
                    if let Some(e) = rest.find(&end_tag) {
                        i += e;
                    }
                }
            }
            let end = match html[i..].find('>') {
                Some(e) => i + e + 1,
                None => html.len(),
            };
            let tag = &lower[i..end];
            if tag.starts_with("<br") || tag.starts_with("</p") || tag.starts_with("</div") || tag.starts_with("</tr") || tag.starts_with("</li") || tag.starts_with("</h") {
                out.push('\n');
            } else if tag.starts_with("<td") || tag.starts_with("<th") {
                out.push(' ');
            }
            i = end;
        } else {
            let next = html[i..].find('<').map(|n| i + n).unwrap_or(html.len());
            out.push_str(&decode_entities(&html[i..next]));
            i = next;
        }
    }
    let mut cleaned = String::with_capacity(out.len());
    let mut blank = 0;
    for line in out.lines() {
        let l = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if l.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        cleaned.push_str(&l);
        cleaned.push('\n');
    }
    cleaned.trim().to_string()
}

fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        rest = &rest[p..];
        let end = rest.find(';').filter(|&e| e <= 10);
        match end {
            Some(e) => {
                let ent = &rest[1..e];
                let rep = match ent {
                    "nbsp" => Some(' '),
                    "amp" => Some('&'),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32)
                    }
                    _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                    _ => None,
                };
                match rep {
                    Some(c) => {
                        out.push(c);
                        rest = &rest[e + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = &rest[1..];
                    }
                }
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Binární ID z translateExchangeIds na šestnáctkový zápis Outlooku.
/// Formát: base64 bezpečné pro URL (`-` místo `+`, `_` místo `/`), bez `=`
/// a s číslicí na konci, kolik znaků `=` bylo odebráno.
pub fn entry_id_hex(s: &str) -> Result<String> {
    use base64::Engine;
    let s = s.trim();
    let std_alphabet = |t: &str| -> String { t.chars().map(|c| match c { '-' => '+', '_' => '/', c => c }).collect() };
    let mut candidates = Vec::new();
    if let Some(last) = s.chars().last().and_then(|c| c.to_digit(10)) {
        let body = &s[..s.len() - 1];
        if last <= 2 && (body.len() + last as usize).is_multiple_of(4) {
            candidates.push(format!("{}{}", std_alphabet(body), "=".repeat(last as usize)));
        }
    }
    let mut plain = std_alphabet(s.trim_end_matches('='));
    while plain.len() % 4 != 0 {
        plain.push('=');
    }
    candidates.push(plain);
    for c in candidates {
        if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(c.as_bytes()) {
            if !bytes.is_empty() {
                return Ok(hex::encode_upper(bytes));
            }
        }
    }
    bail!("neplatný identifikátor zprávy pro Outlook")
}

/// Zpráva z odpovědi Graphu; `Err(id)` = zpráva byla ze složky odebrána.
pub fn parse_message(v: &Value, folder_id: &str) -> Option<std::result::Result<MessageIn, String>> {
    let id = v["id"].as_str()?.to_string();
    if v.get("@removed").is_some() {
        return Some(Err(id));
    }
    let body = if v.get("body").is_some() { Some(body_text(&v["body"])) } else { None };
    Some(Ok(MessageIn {
        graph_id: id,
        folder_id: v["parentFolderId"].as_str().unwrap_or(folder_id).to_string(),
        conversation_id: v["conversationId"].as_str().map(|s| s.to_string()),
        internet_id: v["internetMessageId"].as_str().map(|s| s.to_string()),
        subject: v["subject"].as_str().unwrap_or("").to_string(),
        from: addr(&v["from"]),
        to: addrs(&v["toRecipients"]),
        cc: addrs(&v["ccRecipients"]),
        bcc: addrs(&v["bccRecipients"]),
        received: ts(&v["receivedDateTime"]).unwrap_or(0),
        sent: ts(&v["sentDateTime"]),
        is_read: v["isRead"].as_bool().unwrap_or(false),
        flagged: v["flag"]["flagStatus"].as_str() == Some("flagged"),
        has_att: v["hasAttachments"].as_bool().unwrap_or(false),
        importance: v["importance"].as_str().unwrap_or("normal").to_string(),
        categories: v["categories"]
            .as_array()
            .map(|a| a.iter().filter_map(|c| c.as_str().map(|s| s.to_string())).collect())
            .unwrap_or_default(),
        preview: v["bodyPreview"].as_str().unwrap_or("").to_string(),
        body,
        web_link: v["webLink"].as_str().map(|s| s.to_string()),
        size: None,
        source: "m365".into(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entryid_z_graphu() {
        // bajty 00 01 FE FF 10 → base64 „AAH+/xA=“ → podle Graphu „AAH-_xA1“
        assert_eq!(entry_id_hex("AAH-_xA1").unwrap(), "0001FEFF10");
        // bez koncové číslice (jiný zápis) i se znaky „=“
        assert_eq!(entry_id_hex("AAH-_xA=").unwrap(), "0001FEFF10");
        assert_eq!(entry_id_hex("AAH-_xA").unwrap(), "0001FEFF10");
        // bez výplně (číslice 0) a se dvěma odebranými „=“ (číslice 2)
        assert_eq!(entry_id_hex("AAEC0").unwrap(), "000102");
        assert_eq!(entry_id_hex("AAECAw2").unwrap(), "00010203");
        assert!(entry_id_hex("").is_err());
    }

    #[test]
    fn html_na_text() {
        let t = html_to_text("<html><head><style>p{}</style></head><body><p>Dobrý&nbsp;den,</p><p>smlouva &amp; plná moc<br>v&#283;c</p><script>x()</script></body></html>");
        assert_eq!(t, "Dobrý den,\nsmlouva & plná moc\nvěc");
    }

    #[test]
    fn zprava_z_graphu() {
        let v: Value = serde_json::from_str(
            r#"{"id":"AAA=","subject":"Výzva","from":{"emailAddress":{"name":"Jan","address":"jan@x.example"}},
                "toRecipients":[{"emailAddress":{"name":"Vy","address":"vy@x.example"}}],
                "receivedDateTime":"2026-12-07T10:00:00Z","isRead":false,"flag":{"flagStatus":"flagged"},
                "categories":["Soud"],"hasAttachments":true,"body":{"contentType":"text","content":"Text"},
                "conversationId":"C1","parentFolderId":"F1"}"#,
        )
        .unwrap();
        let m = parse_message(&v, "X").unwrap().unwrap();
        assert_eq!(m.folder_id, "F1");
        assert!(m.flagged && m.has_att && !m.is_read);
        assert_eq!(m.categories, vec!["Soud".to_string()]);
        assert_eq!(m.body.as_deref(), Some("Text"));
        let r: Value = serde_json::from_str(r#"{"id":"BBB","@removed":{"reason":"deleted"}}"#).unwrap();
        assert_eq!(parse_message(&r, "X").unwrap().unwrap_err(), "BBB");
    }
}

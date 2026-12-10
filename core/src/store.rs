//! Místní databáze (SQLite, volitelně šifrovaná SQLCipherem), fulltextový index a hledání.

use crate::query::{self, Node, Person, Scope};
use crate::text::{self, fold};
use anyhow::{anyhow, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::time::Instant;

/// Kolik znaků těla zprávy se indexuje.
pub const BODY_INDEX_LIMIT: usize = 200_000;
const SEP: char = '\u{1f}';

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Addr {
    pub name: String,
    pub addr: String,
}

impl Addr {
    pub fn new(name: &str, addr: &str) -> Self {
        Addr { name: name.to_string(), addr: addr.to_string() }
    }
    fn text(&self) -> String {
        format!("{} {}", self.name, self.addr)
    }
}

#[derive(Debug, Clone, Default)]
pub struct MessageIn {
    pub graph_id: String,
    pub folder_id: String,
    pub conversation_id: Option<String>,
    pub internet_id: Option<String>,
    pub subject: String,
    pub from: Addr,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub bcc: Vec<Addr>,
    pub received: i64,
    pub sent: Option<i64>,
    pub is_read: bool,
    pub flagged: bool,
    pub has_att: bool,
    pub importance: String,
    pub categories: Vec<String>,
    pub preview: String,
    /// `None` = beze změny (delta nemusí tělo obsahovat).
    pub body: Option<String>,
    pub web_link: Option<String>,
    pub size: Option<i64>,
    pub source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FolderIn {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub path: String,
    pub well_known: Option<String>,
    pub total: i64,
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Folder {
    pub id: String,
    pub parent_id: Option<String>,
    pub name: String,
    pub path: String,
    pub well_known: Option<String>,
    pub total_remote: i64,
    pub count: i64,
    pub unread: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Label {
    pub name: String,
    pub count: i64,
    pub unread: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentInfo {
    pub name: String,
    pub size: Option<i64>,
    pub content_type: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct SearchOptions {
    pub limit: usize,
    pub group_conversations: bool,
    /// Hledání během psaní: poslední slovo se bere i jako začátek slova.
    pub live: bool,
    pub sort_by_date: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hit {
    pub id: i64,
    pub subject: String,
    pub from_name: String,
    pub from_addr: String,
    /// První adresát (pro odeslanou poštu).
    pub to_first: String,
    pub received: i64,
    pub snippet: String,
    pub folder: String,
    pub well_known: Option<String>,
    pub categories: Vec<String>,
    pub is_read: bool,
    pub flagged: bool,
    pub has_att: bool,
    pub thread_count: usize,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    pub hits: Vec<Hit>,
    pub total: usize,
    pub took_ms: u128,
    pub highlight: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MessageFull {
    pub id: i64,
    pub graph_id: String,
    pub conversation_id: Option<String>,
    pub subject: String,
    pub from: Addr,
    pub to: Vec<Addr>,
    pub cc: Vec<Addr>,
    pub received: i64,
    pub folder: String,
    pub categories: Vec<String>,
    pub is_read: bool,
    pub flagged: bool,
    pub has_att: bool,
    pub body: String,
    pub web_link: Option<String>,
    pub attachments: Vec<AttachmentInfo>,
    pub source: String,
}

/// Měnitelný stav zprávy z Outlooku (přečtení, příznak, kategorie, důležitost).
#[derive(Debug, Clone, Default)]
pub struct LocalState {
    pub graph_id: String,
    pub is_read: bool,
    pub flagged: bool,
    pub importance: String,
    pub categories: Vec<String>,
    pub ver: String,
}

/// Zdroj „Outlook v tomto počítači“: schránka nebo datový soubor PST.
pub fn is_local_source(source: &str) -> bool {
    source == "outlook" || source.starts_with("pst:")
}

const LOCAL_SQL: &str = "(source='outlook' OR source LIKE 'pst:%')";

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT);
CREATE TABLE IF NOT EXISTS folders(
  id TEXT PRIMARY KEY,
  parent_id TEXT,
  name TEXT NOT NULL,
  path TEXT NOT NULL,
  well_known TEXT,
  delta_link TEXT,
  total INTEGER NOT NULL DEFAULT 0,
  source TEXT NOT NULL DEFAULT 'm365'
);
CREATE TABLE IF NOT EXISTS messages(
  id INTEGER PRIMARY KEY,
  graph_id TEXT NOT NULL UNIQUE,
  folder_id TEXT NOT NULL,
  conversation_id TEXT,
  internet_id TEXT,
  subject TEXT NOT NULL DEFAULT '',
  from_name TEXT NOT NULL DEFAULT '',
  from_addr TEXT NOT NULL DEFAULT '',
  to_json TEXT NOT NULL DEFAULT '[]',
  cc_json TEXT NOT NULL DEFAULT '[]',
  bcc_json TEXT NOT NULL DEFAULT '[]',
  from_fold TEXT NOT NULL DEFAULT '',
  to_fold TEXT NOT NULL DEFAULT '',
  cc_fold TEXT NOT NULL DEFAULT '',
  bcc_fold TEXT NOT NULL DEFAULT '',
  received INTEGER NOT NULL DEFAULT 0,
  sent INTEGER,
  is_read INTEGER NOT NULL DEFAULT 0,
  flagged INTEGER NOT NULL DEFAULT 0,
  has_att INTEGER NOT NULL DEFAULT 0,
  importance TEXT NOT NULL DEFAULT 'normal',
  categories TEXT NOT NULL DEFAULT '',
  cat_norm TEXT NOT NULL DEFAULT '',
  preview TEXT NOT NULL DEFAULT '',
  body TEXT,
  web_link TEXT,
  size INTEGER,
  source TEXT NOT NULL DEFAULT 'm365',
  text_hash INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS ix_msg_received ON messages(received);
CREATE INDEX IF NOT EXISTS ix_msg_folder ON messages(folder_id, received);
CREATE INDEX IF NOT EXISTS ix_msg_conv ON messages(conversation_id);
CREATE INDEX IF NOT EXISTS ix_msg_internet ON messages(internet_id);
CREATE TABLE IF NOT EXISTS attachments(
  message_id INTEGER NOT NULL,
  name TEXT NOT NULL,
  name_fold TEXT NOT NULL,
  size INTEGER,
  content_type TEXT
);
CREATE INDEX IF NOT EXISTS ix_att_msg ON attachments(message_id);
CREATE VIRTUAL TABLE IF NOT EXISTS fts_fold USING fts5(
  subject, people, body, content='', contentless_delete=1,
  tokenize='unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE IF NOT EXISTS fts_stem USING fts5(
  subject, people, body, alt, content='', contentless_delete=1,
  tokenize='unicode61 remove_diacritics 2');
CREATE VIRTUAL TABLE IF NOT EXISTS fts_tri USING fts5(
  codes, content='', contentless_delete=1,
  tokenize='trigram remove_diacritics 1');
"#;

type Scores = HashMap<i64, f64>;

pub struct Store {
    conn: Connection,
}

fn fts_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}

fn like_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

/// Normalizace názvu štítku: bez diakritiky, mezery a podtržítka jako pomlčky.
pub fn label_norm(s: &str) -> String {
    let f = fold(s.trim());
    let mut out = String::with_capacity(f.len());
    let mut dash = false;
    for c in f.chars() {
        if c.is_whitespace() || c == '-' || c == '_' {
            if !dash && !out.is_empty() {
                out.push('-');
            }
            dash = true;
        } else {
            out.push(c);
            dash = false;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn addrs_json(v: &[Addr]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".into())
}

fn addrs_fold(v: &[Addr]) -> String {
    fold(&v.iter().map(|a| a.text()).collect::<Vec<_>>().join(" ; "))
}

fn split_cats(s: &str) -> Vec<String> {
    s.split(SEP).filter(|c| !c.is_empty()).map(|c| c.to_string()).collect()
}

impl Store {
    /// Otevře (nebo založí) databázi; `key` = 32bajtový klíč pro SQLCipher.
    pub fn open(path: &Path, key: Option<&[u8; 32]>) -> Result<Store> {
        let conn = Connection::open(path).with_context(|| format!("nelze otevřít {}", path.display()))?;
        Self::init(conn, key)
    }

    pub fn open_in_memory() -> Result<Store> {
        Self::init(Connection::open_in_memory()?, None)
    }

    fn init(conn: Connection, key: Option<&[u8; 32]>) -> Result<Store> {
        if let Some(k) = key {
            #[cfg(feature = "encrypt")]
            conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", hex::encode(k)))?;
            #[cfg(not(feature = "encrypt"))]
            let _ = k;
        }
        conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
            .context("databázi nelze přečíst (chybný klíč nebo poškozený soubor)")?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;")?;
        conn.execute_batch(SCHEMA).context("nelze vytvořit tabulky (chybí FTS5?)")?;
        Self::add_column(&conn, "messages", "ver", "TEXT")?;
        Self::add_column(&conn, "folders", "store_id", "TEXT")?;
        Ok(Store { conn })
    }

    /// Doplní sloupec do tabulky z dřívější verze aplikace.
    fn add_column(conn: &Connection, table: &str, column: &str, ty: &str) -> Result<()> {
        let mut st = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = st.query_map([], |r| r.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
        if !names.iter().any(|n| n == column) {
            conn.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {ty}"))?;
        }
        Ok(())
    }

    // ---------- meta a tajné hodnoty (jsou v šifrované databázi) ----------

    pub fn meta_get(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn meta_set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO meta(key,value) VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn meta_delete(&self, key: &str) -> Result<()> {
        self.conn.execute("DELETE FROM meta WHERE key=?1", [key])?;
        Ok(())
    }

    // ---------- složky ----------

    pub fn upsert_folder(&self, f: &FolderIn) -> Result<()> {
        self.conn.execute(
            "INSERT INTO folders(id,parent_id,name,path,well_known,total,source) VALUES(?1,?2,?3,?4,?5,?6,?7)
             ON CONFLICT(id) DO UPDATE SET parent_id=excluded.parent_id, name=excluded.name, path=excluded.path,
               well_known=COALESCE(excluded.well_known, folders.well_known), total=excluded.total, source=excluded.source",
            params![f.id, f.parent_id, f.name, f.path, f.well_known, f.total, f.source],
        )?;
        Ok(())
    }

    pub fn folder_ids(&self, source: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare("SELECT id FROM folders WHERE source=?1")?;
        let v = st.query_map([source], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(v)
    }

    /// Odstraní složku a všechny její zprávy (např. složka smazaná v Outlooku).
    pub fn remove_folder(&mut self, id: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let ids: Vec<i64> = {
            let mut st = tx.prepare("SELECT id FROM messages WHERE folder_id=?1")?;
            let v = st.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
            v
        };
        for mid in ids {
            Self::unindex(&tx, mid)?;
            tx.execute("DELETE FROM attachments WHERE message_id=?1", [mid])?;
            tx.execute("DELETE FROM messages WHERE id=?1", [mid])?;
        }
        tx.execute("DELETE FROM folders WHERE id=?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn delta_link(&self, folder_id: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT delta_link FROM folders WHERE id=?1", [folder_id], |r| r.get(0))
            .optional()?
            .flatten())
    }

    pub fn set_delta_link(&self, folder_id: &str, link: Option<&str>) -> Result<()> {
        self.conn.execute("UPDATE folders SET delta_link=?2 WHERE id=?1", params![folder_id, link])?;
        Ok(())
    }

    pub fn folders(&self) -> Result<Vec<Folder>> {
        let mut st = self.conn.prepare(
            "SELECT f.id, f.parent_id, f.name, f.path, f.well_known, f.total,
                    COUNT(m.id), COALESCE(SUM(CASE WHEN m.is_read=0 THEN 1 ELSE 0 END),0)
             FROM folders f LEFT JOIN messages m ON m.folder_id=f.id
             GROUP BY f.id ORDER BY f.path COLLATE NOCASE",
        )?;
        let v = st
            .query_map([], |r| {
                Ok(Folder {
                    id: r.get(0)?,
                    parent_id: r.get(1)?,
                    name: r.get(2)?,
                    path: r.get(3)?,
                    well_known: r.get(4)?,
                    total_remote: r.get(5)?,
                    count: r.get(6)?,
                    unread: r.get(7)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(v)
    }

    // ---------- zprávy ----------

    /// Uloží dávku změn v jedné transakci; vrací počet uložených zpráv.
    /// `removed_from_folder`: odebrané zprávy se mažou jen v této složce (přesun mezi
    /// složkami se v deltě projeví jako odebrání z jedné a přidání do druhé).
    pub fn apply_batch(
        &mut self,
        upserts: &[MessageIn],
        removed_graph_ids: &[String],
        removed_from_folder: Option<&str>,
    ) -> Result<usize> {
        let tx = self.conn.transaction()?;
        for gid in removed_graph_ids {
            if let Some(f) = removed_from_folder {
                let here: Option<i64> = tx
                    .query_row("SELECT id FROM messages WHERE graph_id=?1 AND folder_id=?2", params![gid, f], |r| r.get(0))
                    .optional()?;
                if here.is_none() {
                    continue;
                }
            }
            Self::delete_message_tx(&tx, gid)?;
        }
        for m in upserts {
            Self::upsert_tx(&tx, m)?;
        }
        tx.commit()?;
        Ok(upserts.len())
    }

    fn delete_message_tx(tx: &rusqlite::Transaction, graph_id: &str) -> Result<()> {
        let id: Option<i64> = tx
            .query_row("SELECT id FROM messages WHERE graph_id=?1", [graph_id], |r| r.get(0))
            .optional()?;
        if let Some(id) = id {
            Self::unindex(tx, id)?;
            tx.execute("DELETE FROM attachments WHERE message_id=?1", [id])?;
            tx.execute("DELETE FROM messages WHERE id=?1", [id])?;
        }
        Ok(())
    }

    fn unindex(tx: &rusqlite::Transaction, id: i64) -> Result<()> {
        tx.execute("DELETE FROM fts_fold WHERE rowid=?1", [id])?;
        tx.execute("DELETE FROM fts_stem WHERE rowid=?1", [id])?;
        tx.execute("DELETE FROM fts_tri WHERE rowid=?1", [id])?;
        Ok(())
    }

    fn people_text(m: &MessageIn) -> String {
        let mut v = vec![m.from.text()];
        v.extend(m.to.iter().map(|a| a.text()));
        v.extend(m.cc.iter().map(|a| a.text()));
        v.extend(m.bcc.iter().map(|a| a.text()));
        v.join(" ; ")
    }

    fn index(tx: &rusqlite::Transaction, id: i64, subject: &str, people: &str, body: &str) -> Result<()> {
        let body = text::clip(body, BODY_INDEX_LIMIT);
        tx.execute(
            "INSERT INTO fts_fold(rowid, subject, people, body) VALUES(?1,?2,?3,?4)",
            params![id, subject, people, body],
        )?;
        let (sp, sa) = text::stem_text(subject);
        let (pp, pa) = text::stem_text(people);
        let (bp, ba) = text::stem_text(body);
        let alt = [sa, pa, ba].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
        tx.execute(
            "INSERT INTO fts_stem(rowid, subject, people, body, alt) VALUES(?1,?2,?3,?4,?5)",
            params![id, sp, pp, bp, alt],
        )?;
        let codes = text::codes(&format!("{subject}\n{body}"));
        tx.execute("INSERT INTO fts_tri(rowid, codes) VALUES(?1,?2)", params![id, codes])?;
        Ok(())
    }

    fn upsert_tx(tx: &rusqlite::Transaction, m: &MessageIn) -> Result<i64> {
        let existing: Option<(i64, i64, Option<String>)> = tx
            .query_row(
                "SELECT id, text_hash, body FROM messages WHERE graph_id=?1",
                [&m.graph_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let body: String = match (&m.body, &existing) {
            (Some(b), _) => b.clone(),
            (None, Some((_, _, Some(old)))) => old.clone(),
            _ => String::new(),
        };
        let people = Self::people_text(m);
        let mut h = DefaultHasher::new();
        (&m.subject, &people, &body).hash(&mut h);
        let hash = h.finish() as i64;

        let cats = m.categories.join(&SEP.to_string());
        let cat_norm = if m.categories.is_empty() {
            String::new()
        } else {
            format!(
                "{SEP}{}{SEP}",
                m.categories.iter().map(|c| label_norm(c)).collect::<Vec<_>>().join(&SEP.to_string())
            )
        };
        let body_opt: Option<&str> = if body.is_empty() && m.body.is_none() { None } else { Some(&body) };
        let (to_json, cc_json, bcc_json) = (addrs_json(&m.to), addrs_json(&m.cc), addrs_json(&m.bcc));
        let from_fold = fold(&m.from.text());
        let (to_fold, cc_fold, bcc_fold) = (addrs_fold(&m.to), addrs_fold(&m.cc), addrs_fold(&m.bcc));
        let (is_read, flagged, has_att) = (m.is_read as i64, m.flagged as i64, m.has_att as i64);

        let values = params![
            m.graph_id,
            m.folder_id,
            m.conversation_id,
            m.internet_id,
            m.subject,
            m.from.name,
            m.from.addr,
            to_json,
            cc_json,
            bcc_json,
            from_fold,
            to_fold,
            cc_fold,
            bcc_fold,
            m.received,
            m.sent,
            is_read,
            flagged,
            has_att,
            m.importance,
            cats,
            cat_norm,
            m.preview,
            body_opt,
            m.web_link,
            m.size,
            m.source,
            hash,
        ];

        match existing {
            Some((id, old_hash, _)) => {
                tx.execute(
                    "UPDATE messages SET graph_id=?1, folder_id=?2, conversation_id=?3, internet_id=?4, subject=?5,
                       from_name=?6, from_addr=?7, to_json=?8, cc_json=?9, bcc_json=?10, from_fold=?11, to_fold=?12,
                       cc_fold=?13, bcc_fold=?14, received=?15, sent=?16, is_read=?17, flagged=?18, has_att=?19,
                       importance=?20, categories=?21, cat_norm=?22, preview=?23, body=COALESCE(?24, body),
                       web_link=?25, size=COALESCE(?26, size), source=?27, text_hash=?28
                     WHERE id=?29",
                    rusqlite::params_from_iter(values.iter().copied().chain(std::iter::once(&id as &dyn rusqlite::ToSql))),
                )?;
                if old_hash != hash {
                    Self::unindex(tx, id)?;
                    Self::index(tx, id, &m.subject, &people, &body)?;
                }
                Ok(id)
            }
            None => {
                tx.execute(
                    "INSERT INTO messages(graph_id, folder_id, conversation_id, internet_id, subject, from_name, from_addr,
                       to_json, cc_json, bcc_json, from_fold, to_fold, cc_fold, bcc_fold, received, sent, is_read, flagged,
                       has_att, importance, categories, cat_norm, preview, body, web_link, size, source, text_hash)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28)",
                    values,
                )?;
                let id = tx.last_insert_rowid();
                Self::index(tx, id, &m.subject, &people, &body)?;
                Ok(id)
            }
        }
    }

    /// Zprávy, kterým chybí tělo (dotáhne se zvlášť).
    pub fn missing_bodies(&self, limit: usize) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare("SELECT graph_id FROM messages WHERE body IS NULL AND source='m365' ORDER BY received DESC LIMIT ?1")?;
        let v = st
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(v)
    }

    pub fn set_body(&mut self, graph_id: &str, body: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        let row: Option<(i64, String)> = tx
            .query_row("SELECT id, subject FROM messages WHERE graph_id=?1", [graph_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some((id, subject)) = row {
            let (from_name, from_addr, to_json, cc_json, bcc_json): (String, String, String, String, String) = tx
                .query_row(
                    "SELECT from_name, from_addr, to_json, cc_json, bcc_json FROM messages WHERE id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )?;
            let tmp = MessageIn {
                from: Addr { name: from_name, addr: from_addr },
                to: serde_json::from_str(&to_json).unwrap_or_default(),
                cc: serde_json::from_str(&cc_json).unwrap_or_default(),
                bcc: serde_json::from_str(&bcc_json).unwrap_or_default(),
                ..Default::default()
            };
            let people = Self::people_text(&tmp);
            tx.execute("UPDATE messages SET body=?2 WHERE id=?1", params![id, body])?;
            Self::unindex(&tx, id)?;
            Self::index(&tx, id, &subject, &people, body)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn messages_without_attachment_info(&self, limit: usize) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(
            "SELECT m.graph_id FROM messages m WHERE m.has_att=1 AND m.source='m365'
               AND NOT EXISTS (SELECT 1 FROM attachments a WHERE a.message_id=m.id)
               AND NOT EXISTS (SELECT 1 FROM meta WHERE key='att_done:'||m.graph_id)
             ORDER BY m.received DESC LIMIT ?1",
        )?;
        let v = st
            .query_map([limit as i64], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(v)
    }

    pub fn set_attachments(&mut self, graph_id: &str, atts: &[AttachmentInfo]) -> Result<()> {
        let tx = self.conn.transaction()?;
        let id: Option<i64> = tx
            .query_row("SELECT id FROM messages WHERE graph_id=?1", [graph_id], |r| r.get(0))
            .optional()?;
        if let Some(id) = id {
            tx.execute("DELETE FROM attachments WHERE message_id=?1", [id])?;
            for a in atts {
                tx.execute(
                    "INSERT INTO attachments(message_id,name,name_fold,size,content_type) VALUES(?1,?2,?3,?4,?5)",
                    params![id, a.name, fold(&a.name), a.size, a.content_type],
                )?;
            }
            if atts.is_empty() {
                tx.execute(
                    "INSERT OR REPLACE INTO meta(key,value) VALUES('att_done:'||?1,'1')",
                    [graph_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn message_count(&self) -> Result<i64> {
        Ok(self.conn.query_row("SELECT count(*) FROM messages", [], |r| r.get(0))?)
    }

    pub fn graph_id_of(&self, id: i64) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT graph_id FROM messages WHERE id=?1", [id], |r| r.get(0))
            .optional()?)
    }

    pub fn labels(&self) -> Result<Vec<Label>> {
        let mut st = self.conn.prepare("SELECT categories, is_read FROM messages WHERE categories != ''")?;
        let mut map: HashMap<String, (i64, i64)> = HashMap::new();
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
        for row in rows {
            let (cats, read) = row?;
            for c in split_cats(&cats) {
                let e = map.entry(c).or_insert((0, 0));
                e.0 += 1;
                if read == 0 {
                    e.1 += 1;
                }
            }
        }
        let mut v: Vec<Label> = map.into_iter().map(|(name, (count, unread))| Label { name, count, unread }).collect();
        v.sort_by(|a, b| fold(&a.name).cmp(&fold(&b.name)));
        Ok(v)
    }

    pub fn message(&self, id: i64) -> Result<MessageFull> {
        let mut m = self.conn.query_row(
            "SELECT m.id, m.graph_id, m.conversation_id, m.subject, m.from_name, m.from_addr, m.to_json, m.cc_json,
                    m.received, COALESCE(f.path,''), m.categories, m.is_read, m.flagged, m.has_att,
                    COALESCE(m.body, m.preview), m.web_link, m.source
             FROM messages m LEFT JOIN folders f ON f.id=m.folder_id WHERE m.id=?1",
            [id],
            |r| {
                Ok(MessageFull {
                    id: r.get(0)?,
                    graph_id: r.get(1)?,
                    conversation_id: r.get(2)?,
                    subject: r.get(3)?,
                    from: Addr { name: r.get(4)?, addr: r.get(5)? },
                    to: serde_json::from_str(&r.get::<_, String>(6)?).unwrap_or_default(),
                    cc: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or_default(),
                    received: r.get(8)?,
                    folder: r.get(9)?,
                    categories: split_cats(&r.get::<_, String>(10)?),
                    is_read: r.get::<_, i64>(11)? != 0,
                    flagged: r.get::<_, i64>(12)? != 0,
                    has_att: r.get::<_, i64>(13)? != 0,
                    body: r.get(14)?,
                    web_link: r.get(15)?,
                    attachments: vec![],
                    source: r.get(16)?,
                })
            },
        )?;
        let mut st = self
            .conn
            .prepare("SELECT name, size, content_type FROM attachments WHERE message_id=?1 ORDER BY rowid")?;
        m.attachments = st
            .query_map([id], |r| Ok(AttachmentInfo { name: r.get(0)?, size: r.get(1)?, content_type: r.get(2)? }))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(m)
    }

    /// Ostatní zprávy téže konverzace (od nejstarší).
    pub fn thread(&self, id: i64) -> Result<Vec<Hit>> {
        let conv: Option<String> = self
            .conn
            .query_row("SELECT conversation_id FROM messages WHERE id=?1", [id], |r| r.get(0))
            .optional()?
            .flatten();
        let ids: Vec<i64> = match conv {
            Some(c) => {
                let mut st = self
                    .conn
                    .prepare("SELECT id FROM messages WHERE conversation_id=?1 ORDER BY received ASC")?;
                let v = st.query_map([c], |r| r.get(0))?.collect::<rusqlite::Result<Vec<i64>>>()?;
                v
            }
            None => vec![id],
        };
        ids.into_iter().map(|i| self.hit(i, 0.0, 1, &[], &[])).collect()
    }

    // ---------- pošta z Outlooku v tomto počítači ----------

    pub fn local_folder_ids(&self) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(&format!("SELECT id FROM folders WHERE {LOCAL_SQL}"))?;
        let v = st.query_map([], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(v)
    }

    pub fn set_folder_store(&self, folder_id: &str, store_id: &str) -> Result<()> {
        self.conn.execute("UPDATE folders SET store_id=?2 WHERE id=?1", params![folder_id, store_id])?;
        Ok(())
    }

    /// Zprávy ve složce: ID → otisk stavu.
    pub fn versions_in_folder(&self, folder_id: &str) -> Result<HashMap<String, String>> {
        let mut st = self.conn.prepare("SELECT graph_id, COALESCE(ver,'') FROM messages WHERE folder_id=?1")?;
        let v = st
            .query_map([folder_id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        Ok(v)
    }

    pub fn has_message(&self, graph_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM messages WHERE graph_id=?1", [graph_id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    pub fn set_versions(&mut self, v: &[(String, String)]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for (gid, ver) in v {
            tx.execute("UPDATE messages SET ver=?2 WHERE graph_id=?1", params![gid, ver])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Zpráva přesunutá do jiné složky beze změny ID.
    pub fn move_message(&self, graph_id: &str, folder_id: &str) -> Result<()> {
        self.conn.execute("UPDATE messages SET folder_id=?2 WHERE graph_id=?1", params![graph_id, folder_id])?;
        Ok(())
    }

    /// Změna stavu zpráv (přečtení, příznak, kategorie) bez přepsání textu a adres.
    pub fn update_states(&mut self, v: &[LocalState]) -> Result<()> {
        let tx = self.conn.transaction()?;
        for s in v {
            let cats = s.categories.join(&SEP.to_string());
            let cat_norm = if s.categories.is_empty() {
                String::new()
            } else {
                format!(
                    "{SEP}{}{SEP}",
                    s.categories.iter().map(|c| label_norm(c)).collect::<Vec<_>>().join(&SEP.to_string())
                )
            };
            tx.execute(
                "UPDATE messages SET is_read=?2, flagged=?3, importance=?4, categories=?5, cat_norm=?6, ver=?7 WHERE graph_id=?1",
                params![s.graph_id, s.is_read as i64, s.flagged as i64, s.importance, cats, cat_norm, s.ver],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Zprávy z Outlooku, kterým chybí text (nejnovější první): (EntryID, StoreID).
    pub fn local_missing_details(&self, limit: usize) -> Result<Vec<(String, String)>> {
        let mut st = self.conn.prepare(
            "SELECT m.graph_id, COALESCE(f.store_id,'') FROM messages m LEFT JOIN folders f ON f.id=m.folder_id
             WHERE m.body IS NULL AND (m.source='outlook' OR m.source LIKE 'pst:%')
             ORDER BY m.received DESC LIMIT ?1",
        )?;
        let v = st
            .query_map([limit as i64], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<Vec<(String, String)>>>()?;
        Ok(v)
    }

    pub fn local_missing_details_count(&self) -> Result<i64> {
        Ok(self.conn.query_row(
            &format!("SELECT count(*) FROM messages WHERE body IS NULL AND {LOCAL_SQL}"),
            [],
            |r| r.get(0),
        )?)
    }

    /// Doplní text zprávy z Outlooku, úplné adresáty a přílohy a znovu ji zaindexuje.
    /// `recipients = None` ponechá adresáty beze změny (zprávu se nepodařilo načíst).
    pub fn set_local_details(
        &mut self,
        graph_id: &str,
        body: &str,
        sender_email: Option<&str>,
        recipients: Option<(&[Addr], &[Addr], &[Addr])>,
        attachments: Option<&[AttachmentInfo]>,
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        type Row = (i64, String, String, String, String, String, String);
        let row: Option<Row> = tx
            .query_row(
                "SELECT id, subject, from_name, from_addr, to_json, cc_json, bcc_json FROM messages WHERE graph_id=?1",
                [graph_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .optional()?;
        let Some((id, subject, from_name, from_addr, to_json, cc_json, bcc_json)) = row else {
            return Ok(());
        };
        let from = Addr { name: from_name, addr: sender_email.map(|s| s.to_string()).unwrap_or(from_addr) };
        let (to, cc, bcc): (Vec<Addr>, Vec<Addr>, Vec<Addr>) = match recipients {
            Some((t, c, b)) => (t.to_vec(), c.to_vec(), b.to_vec()),
            None => (
                serde_json::from_str(&to_json).unwrap_or_default(),
                serde_json::from_str(&cc_json).unwrap_or_default(),
                serde_json::from_str(&bcc_json).unwrap_or_default(),
            ),
        };
        let preview: String = body.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
        tx.execute(
            "UPDATE messages SET body=?2, preview=?3, from_addr=?4, from_fold=?5, to_json=?6, cc_json=?7, bcc_json=?8,
               to_fold=?9, cc_fold=?10, bcc_fold=?11 WHERE id=?1",
            params![
                id,
                body,
                preview,
                from.addr,
                fold(&from.text()),
                addrs_json(&to),
                addrs_json(&cc),
                addrs_json(&bcc),
                addrs_fold(&to),
                addrs_fold(&cc),
                addrs_fold(&bcc)
            ],
        )?;
        if let Some(atts) = attachments {
            tx.execute("DELETE FROM attachments WHERE message_id=?1", [id])?;
            for a in atts {
                tx.execute(
                    "INSERT INTO attachments(message_id,name,name_fold,size,content_type) VALUES(?1,?2,?3,?4,?5)",
                    params![id, a.name, fold(&a.name), a.size, a.content_type],
                )?;
            }
            // příznak přílohy jen u skutečných příloh (ne u obrázků vložených do textu)
            tx.execute("UPDATE messages SET has_att=?2 WHERE id=?1", params![id, !atts.is_empty() as i64])?;
        }
        let tmp = MessageIn { from, to, cc, bcc, ..Default::default() };
        let people = Self::people_text(&tmp);
        let mut h = DefaultHasher::new();
        (&subject, &people, body).hash(&mut h);
        tx.execute("UPDATE messages SET text_hash=?2 WHERE id=?1", params![id, h.finish() as i64])?;
        Self::unindex(&tx, id)?;
        Self::index(&tx, id, &subject, &people, body)?;
        tx.commit()?;
        Ok(())
    }

    /// Odkaz na zprávu v Outlooku: (EntryID, StoreID, zdroj).
    pub fn local_ref(&self, id: i64) -> Result<Option<(String, String, String)>> {
        Ok(self
            .conn
            .query_row(
                "SELECT m.graph_id, COALESCE(f.store_id,''), m.source FROM messages m LEFT JOIN folders f ON f.id=m.folder_id
                 WHERE m.id=?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
    }

    // ---------- hledání ----------

    fn id_set<P: rusqlite::Params>(&self, sql: &str, p: P) -> Result<Scores> {
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = st.query_map(p, |r| r.get::<_, i64>(0))?;
        let mut out = Scores::new();
        for r in rows {
            out.insert(r?, 0.0);
        }
        Ok(out)
    }

    fn universe(&self) -> Result<Scores> {
        self.id_set("SELECT id FROM messages", params![])
    }

    /// Doplní body ze shod ve fulltextové tabulce; chyby syntaxe FTS se ignorují.
    fn collect(&self, scores: &mut Scores, table: &str, q: &str, tier: f64) -> Result<()> {
        let sql = match table {
            "fts_fold" => "SELECT rowid, bm25(fts_fold, 4.0, 2.0, 1.0) FROM fts_fold WHERE fts_fold MATCH ?1",
            "fts_stem" => "SELECT rowid, bm25(fts_stem, 4.0, 2.0, 1.0, 0.5) FROM fts_stem WHERE fts_stem MATCH ?1",
            "fts_tri" => "SELECT rowid, bm25(fts_tri) FROM fts_tri WHERE fts_tri MATCH ?1",
            _ => return Err(anyhow!("neznámá tabulka")),
        };
        let mut st = self.conn.prepare_cached(sql)?;
        let rows = match st.query_map([q], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))) {
            Ok(r) => r,
            Err(_) => return Ok(()),
        };
        for r in rows {
            let Ok((id, bm)) = r else { return Ok(()) };
            let s = tier + ((-bm).clamp(0.0, 20.0) / 20.0) * 0.5;
            let e = scores.entry(id).or_insert(0.0);
            if s > *e {
                *e = s;
            }
        }
        Ok(())
    }

    fn text_leaf(&self, text_q: &str, phrase: bool, prefix: bool, scope: &Scope) -> Result<Scores> {
        let mut scores = Scores::new();
        let words = text::words(text_q);
        if words.is_empty() {
            return Ok(scores);
        }
        let col = match scope {
            Scope::Any => None,
            Scope::Subject => Some("subject"),
            Scope::Body => Some("body"),
        };
        let with_col = |expr: String, default_cols: &str| -> String {
            match col {
                Some(c) => format!("{c} : {expr}"),
                None if default_cols.is_empty() => expr,
                None => format!("{default_cols} : {expr}"),
            }
        };

        // 1) slova bez diakritiky (přesná slova, fráze, začátky slov)
        let phrase_q = fts_quote(&words.join(" "));
        let fold_q = if prefix { format!("{phrase_q} *") } else { phrase_q };
        self.collect(&mut scores, "fts_fold", &with_col(fold_q, ""), 2.0)?;

        if !prefix {
            // 2) kmeny (české tvary)
            if phrase || words.len() > 1 {
                let stems: Vec<String> = words.iter().map(|w| text::stem_variants(w).0).collect();
                let q = with_col(fts_quote(&stems.join(" ")), "{subject people body}");
                self.collect(&mut scores, "fts_stem", &q, 1.5)?;
            } else {
                let st = text::stem_term(text_q);
                let ors = st.iter().map(|s| fts_quote(s)).collect::<Vec<_>>().join(" OR ");
                let q = with_col(format!("({ors})"), "{subject people body alt}");
                self.collect(&mut scores, "fts_stem", &q, 1.5)?;
                // 3) začátek kmene (např. „náj“ najde nájem, nájmu, nájemní)
                let (stem0, _) = text::stem_variants(words[0]);
                let wlen = words[0].chars().count();
                let slen = stem0.chars().count();
                if slen >= 4 || (slen >= 3 && wlen >= 5) {
                    let q = with_col(format!("{} *", fts_quote(&stem0)), "");
                    self.collect(&mut scores, "fts_fold", &q, 1.0)?;
                }
            }
        }

        // 4) část čísla (spisové značky, IČO, faktury)
        let compact: String = text_q.chars().filter(|c| !c.is_whitespace()).collect();
        if col.is_none() && compact.chars().count() >= 3 && compact.chars().any(|c| c.is_ascii_digit()) {
            self.collect(&mut scores, "fts_tri", &fts_quote(text_q.trim()), 1.2)?;
        }
        Ok(scores)
    }

    fn eval(&self, n: &Node) -> Result<Scores> {
        Ok(match n {
            Node::All | Node::Invalid(_) => self.universe()?,
            Node::And(v) => {
                let mut acc: Option<Scores> = None;
                for p in v.iter().filter(|x| !matches!(x, Node::Not(_) | Node::Invalid(_))) {
                    let s = self.eval(p)?;
                    acc = Some(match acc {
                        None => s,
                        Some(a) => a
                            .into_iter()
                            .filter_map(|(k, x)| s.get(&k).map(|y| (k, x + y)))
                            .collect(),
                    });
                    if acc.as_ref().is_some_and(|a| a.is_empty()) {
                        return Ok(Scores::new());
                    }
                }
                let mut acc = match acc {
                    Some(a) => a,
                    None => self.universe()?,
                };
                for x in v.iter() {
                    if let Node::Not(inner) = x {
                        let s = self.eval(inner)?;
                        acc.retain(|k, _| !s.contains_key(k));
                    }
                }
                acc
            }
            Node::Or(v) => {
                let mut acc = Scores::new();
                for p in v {
                    for (k, s) in self.eval(p)? {
                        let e = acc.entry(k).or_insert(s);
                        if s > *e {
                            *e = s;
                        }
                    }
                }
                acc
            }
            Node::Not(inner) => {
                let s = self.eval(inner)?;
                let mut u = self.universe()?;
                u.retain(|k, _| !s.contains_key(k));
                u
            }
            Node::Text { text, phrase, prefix, scope } => self.text_leaf(text, *phrase, *prefix, scope)?,
            Node::Person(p, v) => {
                let col = match p {
                    Person::From => "from_fold",
                    Person::To => "to_fold",
                    Person::Cc => "cc_fold",
                    Person::Bcc => "bcc_fold",
                };
                let pat = format!("%{}%", like_escape(&fold(v)));
                self.id_set(&format!("SELECT id FROM messages WHERE {col} LIKE ?1 ESCAPE '\\'"), [&pat])?
            }
            Node::Label(v) => {
                let norm = label_norm(v);
                let exact = format!("%{SEP}{}{SEP}%", like_escape(&norm));
                let nested = format!("%{SEP}{}/%", like_escape(&norm));
                self.id_set(
                    "SELECT id FROM messages WHERE cat_norm LIKE ?1 ESCAPE '\\' OR cat_norm LIKE ?2 ESCAPE '\\'",
                    params![exact, nested],
                )?
            }
            Node::In(v) => self.eval_in(v)?,
            Node::Is(v) => {
                let cond = match v.as_str() {
                    "unread" | "neprectene" | "neprectena" => "is_read=0",
                    "read" | "prectene" | "prectena" => "is_read=1",
                    "starred" | "flagged" | "hvezdicka" | "oznacene" | "priznak" => "flagged=1",
                    "unstarred" | "unflagged" => "flagged=0",
                    "important" | "dulezite" => "importance='high'",
                    _ => return Ok(Scores::new()),
                };
                self.id_set(&format!("SELECT id FROM messages WHERE {cond}"), params![])?
            }
            Node::Has(v) => {
                let cond = match v.as_str() {
                    "attachment" | "attachments" | "prilohu" | "priloha" | "prilohy" => "has_att=1",
                    "userlabels" | "stitek" | "stitky" => "categories != ''",
                    "nouserlabels" | "bezstitku" => "categories = ''",
                    "star" | "flag" | "priznak" => "flagged=1",
                    _ => return Ok(Scores::new()),
                };
                self.id_set(&format!("SELECT id FROM messages WHERE {cond}"), params![])?
            }
            Node::Filename(v) => {
                let pat = format!("%{}%", like_escape(&fold(v)));
                self.id_set(
                    "SELECT DISTINCT message_id FROM attachments WHERE name_fold LIKE ?1 ESCAPE '\\'",
                    [&pat],
                )?
            }
            Node::After(t) => self.id_set("SELECT id FROM messages WHERE received >= ?1", [t])?,
            Node::Before(t) => self.id_set("SELECT id FROM messages WHERE received < ?1", [t])?,
            Node::Larger(b) => self.id_set("SELECT id FROM messages WHERE size >= ?1", [b])?,
            Node::Smaller(b) => self.id_set("SELECT id FROM messages WHERE size < ?1", [b])?,
        })
    }

    fn eval_in(&self, v: &str) -> Result<Scores> {
        let f = label_norm(v);
        let wk = match f.as_str() {
            "inbox" | "dorucena" | "dorucena-posta" | "prijata" => Some("inbox"),
            "archive" | "archiv" => Some("archive"),
            "sent" | "odeslana" | "odeslana-posta" | "odeslane" => Some("sentitems"),
            "drafts" | "koncepty" | "rozepsane" => Some("drafts"),
            "trash" | "deleted" | "kos" | "odstranena" | "odstranena-posta" => Some("deleteditems"),
            "spam" | "junk" | "nevyzadana" | "nevyzadana-posta" => Some("junkemail"),
            _ => None,
        };
        if let Some(wk) = wk {
            return self.id_set(
                "SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id WHERE f.well_known=?1",
                [wk],
            );
        }
        match f.as_str() {
            "anywhere" | "vsude" | "vse" | "all" => self.universe(),
            "pst" => self.id_set("SELECT id FROM messages WHERE source LIKE 'pst:%'", params![]),
            _ => {
                let mut st = self.conn.prepare_cached("SELECT id, path FROM folders")?;
                let ids: Vec<String> = st
                    .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
                    .filter_map(|r| r.ok())
                    .filter(|(_, path)| {
                        let p = fold(path);
                        let needle = fold(v);
                        p == needle || p.ends_with(&format!("/{needle}")) || p.contains(&needle)
                    })
                    .map(|(id, _)| id)
                    .collect();
                let mut out = Scores::new();
                for id in ids {
                    out.extend(self.id_set("SELECT id FROM messages WHERE folder_id=?1", [&id])?);
                }
                Ok(out)
            }
        }
    }

    fn hidden_ids(&self) -> Result<HashSet<i64>> {
        let s = self.id_set(
            "SELECT m.id FROM messages m JOIN folders f ON f.id=m.folder_id
             WHERE f.well_known IN ('deleteditems','junkemail')",
            params![],
        )?;
        Ok(s.into_keys().collect())
    }

    fn hit(&self, id: i64, score: f64, thread_count: usize, terms: &[String], stems: &[String]) -> Result<Hit> {
        let mut st = self.conn.prepare_cached(
            "SELECT m.subject, m.from_name, m.from_addr, m.received, m.preview, COALESCE(m.body,''),
                    COALESCE(f.name,''), f.well_known, m.categories, m.is_read, m.flagged, m.has_att, m.to_json
             FROM messages m LEFT JOIN folders f ON f.id=m.folder_id WHERE m.id=?1",
        )?;
        let h = st.query_row([id], |r| {
            let preview: String = r.get(4)?;
            let body: String = r.get(5)?;
            let to: Vec<Addr> = serde_json::from_str(&r.get::<_, String>(12)?).unwrap_or_default();
            let to_first = to
                .first()
                .map(|a| if a.name.is_empty() { a.addr.clone() } else { a.name.clone() })
                .unwrap_or_default();
            Ok(Hit {
                id,
                subject: r.get(0)?,
                from_name: r.get(1)?,
                from_addr: r.get(2)?,
                to_first,
                received: r.get(3)?,
                snippet: snippet(if body.is_empty() { &preview } else { &body }, terms, stems),
                folder: r.get(6)?,
                well_known: r.get(7)?,
                categories: split_cats(&r.get::<_, String>(8)?),
                is_read: r.get::<_, i64>(9)? != 0,
                flagged: r.get::<_, i64>(10)? != 0,
                has_att: r.get::<_, i64>(11)? != 0,
                thread_count,
                score,
            })
        })?;
        Ok(h)
    }

    /// Hledání podle dotazu se syntaxí Gmailu.
    pub fn search(&self, q: &str, opts: &SearchOptions, now: i64) -> Result<SearchResult> {
        let t0 = Instant::now();
        let limit = if opts.limit == 0 { 100 } else { opts.limit };
        let mut ast = query::parse(q, now);
        if opts.live && !q.ends_with(char::is_whitespace) {
            mark_last_prefix(&mut ast);
        }
        let mut warnings = Vec::new();
        ast.invalid(&mut warnings);
        let warnings = warnings.into_iter().map(|w| format!("Nerozumím části dotazu: {w}")).collect();

        let mut scores = self.eval(&ast)?;
        if !ast.has_in() {
            let hidden = self.hidden_ids()?;
            scores.retain(|k, _| !hidden.contains(k));
        }

        // podklady pro zvýraznění a přesnou shodu s diakritikou
        let mut terms_raw = Vec::new();
        ast.positive_terms(&mut terms_raw);
        let mut terms_fold: Vec<String> = Vec::new();
        let mut stems: Vec<String> = Vec::new();
        for t in &terms_raw {
            for w in text::words(t) {
                terms_fold.push(fold(w));
                let (p, a) = text::stem_variants(w);
                stems.push(p);
                if let Some(a) = a {
                    stems.push(a);
                }
            }
        }
        terms_fold.sort();
        terms_fold.dedup();
        stems.sort();
        stems.dedup();

        let mut ranked: Vec<(i64, f64, i64, Option<String>)> = Vec::with_capacity(scores.len());
        {
            let mut st = self
                .conn
                .prepare_cached("SELECT received, conversation_id FROM messages WHERE id=?1")?;
            for (id, s) in &scores {
                let (rec, conv): (i64, Option<String>) = st.query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
                let age_days = ((now - rec).max(0) as f64) / 86_400.0;
                let recency = 0.3 * (-age_days / 365.0).exp();
                ranked.push((*id, s + recency, rec, conv));
            }
        }
        let by_date = opts.sort_by_date || terms_raw.is_empty();
        let sort = |v: &mut Vec<(i64, f64, i64, Option<String>)>| {
            if by_date {
                v.sort_by(|a, b| b.2.cmp(&a.2));
            } else {
                v.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal).then(b.2.cmp(&a.2)));
            }
        };
        sort(&mut ranked);

        // bonus za přesnou shodu včetně diakritiky (u nejlepších kandidátů)
        let exact_terms: Vec<String> = terms_raw
            .iter()
            .map(|t| t.to_lowercase())
            .filter(|t| fold(t) != *t)
            .collect();
        if !exact_terms.is_empty() && !by_date {
            let mut st = self
                .conn
                .prepare_cached("SELECT lower(subject) || ' ' || lower(COALESCE(body, preview)) FROM messages WHERE id=?1")?;
            for item in ranked.iter_mut().take(300) {
                let txt: String = st.query_row([item.0], |r| r.get(0))?;
                let txt = txt.to_lowercase();
                if exact_terms.iter().any(|t| txt.contains(t.as_str())) {
                    item.1 += 0.6;
                }
            }
            sort(&mut ranked);
        }

        let total = ranked.len();
        let mut hits = Vec::new();
        if opts.group_conversations {
            let mut counts: HashMap<String, usize> = HashMap::new();
            for r in &ranked {
                if let Some(c) = &r.3 {
                    *counts.entry(c.clone()).or_insert(0) += 1;
                }
            }
            let mut seen: HashSet<String> = HashSet::new();
            for r in &ranked {
                if hits.len() >= limit {
                    break;
                }
                let n = match &r.3 {
                    Some(c) => {
                        if !seen.insert(c.clone()) {
                            continue;
                        }
                        counts.get(c).copied().unwrap_or(1)
                    }
                    None => 1,
                };
                hits.push(self.hit(r.0, r.1, n, &terms_fold, &stems)?);
            }
        } else {
            for r in ranked.iter().take(limit) {
                hits.push(self.hit(r.0, r.1, 1, &terms_fold, &stems)?);
            }
        }

        let mut highlight = terms_fold.clone();
        highlight.extend(stems.iter().filter(|s| s.chars().count() >= 3).cloned());
        highlight.sort();
        highlight.dedup();
        Ok(SearchResult { hits, total, took_ms: t0.elapsed().as_millis(), highlight, warnings })
    }
}

/// Poslední volné slovo dotazu (při psaní) se hledá i jako začátek slova.
fn mark_last_prefix(n: &mut Node) {
    match n {
        Node::Text { text, phrase: false, prefix: false, scope: Scope::Any } => {
            let orig = Node::Text { text: text.clone(), phrase: false, prefix: false, scope: Scope::Any };
            let pre = Node::Text { text: text.clone(), phrase: false, prefix: true, scope: Scope::Any };
            *n = Node::Or(vec![orig, pre]);
        }
        Node::And(v) => {
            if let Some(last) = v.last_mut() {
                mark_last_prefix(last);
            }
        }
        _ => {}
    }
}

/// Výňatek z textu kolem prvního nalezeného slova.
fn snippet(body: &str, terms: &[String], stems: &[String]) -> String {
    let clean: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut pos: Option<usize> = None;
    if !terms.is_empty() || !stems.is_empty() {
        let mut word_start: Option<usize> = None;
        for (i, c) in clean.char_indices().chain(std::iter::once((clean.len(), ' '))) {
            if c.is_alphanumeric() {
                if word_start.is_none() {
                    word_start = Some(i);
                }
            } else if let Some(ws) = word_start.take() {
                let f = fold(&clean[ws..i]);
                let hit = terms.iter().any(|t| f == *t || (t.chars().count() >= 3 && f.starts_with(t.as_str())))
                    || stems.iter().any(|s| s.chars().count() >= 3 && f.starts_with(s.as_str()));
                if hit {
                    pos = Some(ws);
                    break;
                }
            }
        }
    }
    let chars: Vec<char> = clean.chars().collect();
    let char_pos = pos.map(|p| clean[..p].chars().count()).unwrap_or(0);
    let start = char_pos.saturating_sub(60);
    let end = (start + 220).min(chars.len());
    let mut s: String = chars[start..end].iter().collect();
    if start > 0 {
        s = format!("…{s}");
    }
    if end < chars.len() {
        s.push('…');
    }
    s
}

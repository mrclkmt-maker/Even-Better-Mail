//! Rozbor hledacího dotazu se syntaxí Gmailu (a českými zkratkami).
//!
//! Příklady: `smlouva from:novak after:2026/01/01 has:attachment`,
//! `"kupní smlouva" -label:Archiv`, `nájem OR pacht`, `subject:(výzva úhrada)`.

use crate::text::fold;
use chrono::{Local, NaiveDate, TimeZone};

#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    Any,
    Subject,
    Body,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Person {
    From,
    To,
    Cc,
    Bcc,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    All,
    And(Vec<Node>),
    Or(Vec<Node>),
    Not(Box<Node>),
    Text { text: String, phrase: bool, prefix: bool, scope: Scope },
    Person(Person, String),
    Label(String),
    In(String),
    Is(String),
    Has(String),
    Filename(String),
    After(i64),
    Before(i64),
    Larger(i64),
    Smaller(i64),
    Invalid(String),
}

impl Node {
    /// Obsahuje dotaz omezení na složku (in:)?
    pub fn has_in(&self) -> bool {
        match self {
            Node::In(_) => true,
            Node::And(v) | Node::Or(v) => v.iter().any(|n| n.has_in()),
            Node::Not(n) => n.has_in(),
            _ => false,
        }
    }

    /// Kladné textové výrazy (pro zvýraznění a výňatky).
    pub fn positive_terms(&self, out: &mut Vec<String>) {
        match self {
            Node::Text { text, .. } => out.push(text.clone()),
            Node::And(v) | Node::Or(v) => v.iter().for_each(|n| n.positive_terms(out)),
            _ => {}
        }
    }

    /// Chybné části dotazu (pro upozornění v rozhraní).
    pub fn invalid(&self, out: &mut Vec<String>) {
        match self {
            Node::Invalid(s) => out.push(s.clone()),
            Node::And(v) | Node::Or(v) => v.iter().for_each(|n| n.invalid(out)),
            Node::Not(n) => n.invalid(out),
            _ => {}
        }
    }
}

#[derive(Clone, Copy)]
enum Field {
    Person(Person),
    Subject,
    Body,
    Label,
    In,
    Is,
    Has,
    Filename,
    After,
    Before,
    OlderThan,
    NewerThan,
    Larger,
    Smaller,
}

fn field_of(name: &str) -> Option<Field> {
    let f = fold(name);
    Some(match f.as_str() {
        "from" | "od" => Field::Person(Person::From),
        "to" | "komu" => Field::Person(Person::To),
        "cc" | "kopie" => Field::Person(Person::Cc),
        "bcc" | "skryta" => Field::Person(Person::Bcc),
        "subject" | "predmet" => Field::Subject,
        "body" | "text" | "telo" => Field::Body,
        "label" | "category" | "kategorie" | "stitek" => Field::Label,
        "in" | "ve" | "slozka" => Field::In,
        "is" | "je" => Field::Is,
        "has" | "ma" => Field::Has,
        "filename" | "soubor" | "priloha" => Field::Filename,
        "after" | "newer" | "po" => Field::After,
        "before" | "older" | "pred" => Field::Before,
        "older_than" | "starsi_nez" => Field::OlderThan,
        "newer_than" | "novejsi_nez" => Field::NewerThan,
        "larger" | "size" | "vetsi" => Field::Larger,
        "smaller" | "mensi" => Field::Smaller,
        _ => return None,
    })
}

/// Začátek dne (místní čas) jako unixový čas.
pub fn day_start(d: NaiveDate) -> i64 {
    let dt = d.and_hms_opt(0, 0, 0).expect("platný čas");
    match Local.from_local_datetime(&dt) {
        chrono::LocalResult::Single(t) => t.timestamp(),
        chrono::LocalResult::Ambiguous(a, _) => a.timestamp(),
        chrono::LocalResult::None => dt.and_utc().timestamp(),
    }
}

pub fn parse_date(s: &str) -> Option<NaiveDate> {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let t = t.trim_end_matches('.');
    for fmt in ["%Y/%m/%d", "%Y-%m-%d", "%Y.%m.%d", "%d.%m.%Y", "%d/%m/%Y"] {
        if let Ok(d) = NaiveDate::parse_from_str(t, fmt) {
            return Some(d);
        }
    }
    // rok/měsíc nebo jen rok
    let parts: Vec<&str> = t.split(['/', '-', '.']).collect();
    match parts.as_slice() {
        [y, m] if y.len() == 4 => NaiveDate::from_ymd_opt(y.parse().ok()?, m.parse().ok()?, 1),
        [y] if y.len() == 4 => NaiveDate::from_ymd_opt(y.parse().ok()?, 1, 1),
        _ => None,
    }
}

fn parse_duration_secs(s: &str) -> Option<i64> {
    let s = fold(s);
    let num: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    let unit: String = s.chars().skip_while(|c| c.is_ascii_digit()).collect();
    let n: i64 = num.parse().ok()?;
    let day = 86_400;
    let mult = match unit.as_str() {
        "d" | "dn" | "dny" | "dni" => day,
        "w" | "t" | "tydny" | "tydnu" => 7 * day,
        "m" | "mes" => 30 * day,
        "y" | "r" | "let" | "roky" => 365 * day,
        _ => return None,
    };
    Some(n * mult)
}

fn parse_size(s: &str) -> Option<i64> {
    let s = fold(s);
    let num: String = s.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let unit: String = s.chars().skip_while(|c| c.is_ascii_digit() || *c == '.').collect();
    let n: f64 = num.parse().ok()?;
    let mult = match unit.trim_end_matches('b') {
        "" => 1.0,
        "k" => 1024.0,
        "m" => 1024.0 * 1024.0,
        "g" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * mult) as i64)
}

struct Parser<'a> {
    s: Vec<char>,
    i: usize,
    now: i64,
    _src: &'a str,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(|c| c.is_whitespace()) {
            self.i += 1;
        }
    }

    fn at_keyword(&self, kw: &str) -> bool {
        let k: Vec<char> = kw.chars().collect();
        let end = self.i + k.len();
        end <= self.s.len()
            && self.s[self.i..end] == k[..]
            && self.s.get(end).map_or(true, |c| c.is_whitespace() || *c == '(' || *c == '"')
    }

    fn at_or(&self) -> bool {
        self.at_keyword("OR") || self.peek() == Some('|')
    }

    fn skip_or(&mut self) {
        if self.peek() == Some('|') {
            self.i += 1;
        } else {
            self.i += 2;
        }
    }

    /// Posloupnost výrazů spojených implicitním AND. Jako v Gmailu váže OR těsněji:
    /// `a b OR c` = `a (b OR c)`.
    fn parse_and(&mut self) -> Node {
        let mut items = Vec::new();
        loop {
            self.skip_ws();
            match self.peek() {
                None | Some(')') | Some('}') => break,
                _ => {}
            }
            if self.at_keyword("AND") {
                self.i += 3;
                continue;
            }
            if self.at_or() {
                self.skip_or(); // OR bez levého operandu
                continue;
            }
            if let Some(n) = self.parse_orterm() {
                items.push(n);
            }
        }
        match items.len() {
            0 => Node::All,
            1 => items.pop().unwrap(),
            _ => Node::And(items),
        }
    }

    fn parse_orterm(&mut self) -> Option<Node> {
        let first = self.parse_unary()?;
        let mut items = vec![first];
        loop {
            let save = self.i;
            self.skip_ws();
            if !self.at_or() {
                self.i = save;
                break;
            }
            self.skip_or();
            self.skip_ws();
            match self.parse_unary() {
                Some(n) => items.push(n),
                None => break,
            }
        }
        Some(if items.len() == 1 { items.pop().unwrap() } else { Node::Or(items) })
    }

    fn parse_unary(&mut self) -> Option<Node> {
        if self.peek() == Some('-') {
            self.i += 1;
            if self.peek().map_or(true, |c| c.is_whitespace()) {
                return None; // osamocená pomlčka
            }
            return self.parse_primary().map(|n| Node::Not(Box::new(n)));
        }
        self.parse_primary()
    }

    fn read_quoted(&mut self) -> String {
        // kurzor na úvodní uvozovce
        self.i += 1;
        let start = self.i;
        while self.peek().is_some_and(|c| c != '"') {
            self.i += 1;
        }
        let out: String = self.s[start..self.i].iter().collect();
        if self.peek() == Some('"') {
            self.i += 1;
        }
        out
    }

    fn read_bare(&mut self) -> String {
        let start = self.i;
        while self
            .peek()
            .is_some_and(|c| !c.is_whitespace() && !matches!(c, '(' | ')' | '{' | '}' | '"'))
        {
            self.i += 1;
        }
        self.s[start..self.i].iter().collect()
    }

    fn parse_primary(&mut self) -> Option<Node> {
        self.skip_ws();
        match self.peek()? {
            '(' => {
                self.i += 1;
                let n = self.parse_and();
                self.skip_ws();
                if self.peek() == Some(')') {
                    self.i += 1;
                }
                Some(n)
            }
            '{' => {
                self.i += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws();
                    match self.peek() {
                        None => break,
                        Some('}') => {
                            self.i += 1;
                            break;
                        }
                        _ => {}
                    }
                    if let Some(n) = self.parse_unary() {
                        items.push(n);
                    } else if self.peek().is_some_and(|c| c == ')') {
                        self.i += 1;
                    }
                }
                Some(if items.len() == 1 { items.pop().unwrap() } else { Node::Or(items) })
            }
            ')' | '}' => {
                self.i += 1;
                None
            }
            '"' => {
                let p = self.read_quoted();
                let p = p.trim().to_string();
                if p.is_empty() {
                    None
                } else {
                    Some(Node::Text { text: p, phrase: true, prefix: false, scope: Scope::Any })
                }
            }
            _ => {
                let start = self.i;
                let word = self.read_bare();
                if let Some(colon) = word.find(':') {
                    let (name, rest) = word.split_at(colon);
                    if let Some(field) = field_of(name) {
                        let rest = &rest[1..];
                        if rest.is_empty() {
                            // hodnota v uvozovkách nebo v závorce
                            return match self.peek() {
                                Some('"') => {
                                    let v = self.read_quoted();
                                    Some(self.make_field(field, &v, true))
                                }
                                Some('(') => {
                                    self.i += 1;
                                    let inner = self.parse_and();
                                    self.skip_ws();
                                    if self.peek() == Some(')') {
                                        self.i += 1;
                                    }
                                    Some(self.apply_field(field, inner))
                                }
                                _ => Some(Node::Invalid(self.s[start..self.i].iter().collect())),
                            };
                        }
                        return Some(self.make_field(field, rest, false));
                    }
                }
                if word.is_empty() {
                    self.i += 1;
                    return None;
                }
                let (text, prefix) = match word.strip_suffix('*') {
                    Some(t) if !t.is_empty() => (t.to_string(), true),
                    _ => (word.clone(), false),
                };
                Some(Node::Text { text, phrase: false, prefix, scope: Scope::Any })
            }
        }
    }

    /// Pole aplikované na skupinu, např. `subject:(výzva úhrada)`.
    fn apply_field(&self, field: Field, n: Node) -> Node {
        match n {
            Node::And(v) => Node::And(v.into_iter().map(|x| self.apply_field(field, x)).collect()),
            Node::Or(v) => Node::Or(v.into_iter().map(|x| self.apply_field(field, x)).collect()),
            Node::Not(x) => Node::Not(Box::new(self.apply_field(field, *x))),
            Node::Text { text, phrase, .. } => self.make_field(field, &text, phrase),
            other => other,
        }
    }

    fn make_field(&self, field: Field, value: &str, quoted: bool) -> Node {
        let v = value.trim();
        let invalid = || Node::Invalid(value.to_string());
        if v.is_empty() {
            return invalid();
        }
        match field {
            Field::Person(p) => Node::Person(p, v.to_string()),
            Field::Subject => Node::Text { text: v.to_string(), phrase: quoted, prefix: false, scope: Scope::Subject },
            Field::Body => Node::Text { text: v.to_string(), phrase: quoted, prefix: false, scope: Scope::Body },
            Field::Label => Node::Label(v.to_string()),
            Field::In => Node::In(v.to_string()),
            Field::Is => Node::Is(fold(v)),
            Field::Has => Node::Has(fold(v)),
            Field::Filename => Node::Filename(v.to_string()),
            Field::After => parse_date(v).map(|d| Node::After(day_start(d))).unwrap_or_else(invalid),
            Field::Before => parse_date(v).map(|d| Node::Before(day_start(d))).unwrap_or_else(invalid),
            Field::OlderThan => parse_duration_secs(v).map(|d| Node::Before(self.now - d)).unwrap_or_else(invalid),
            Field::NewerThan => parse_duration_secs(v).map(|d| Node::After(self.now - d)).unwrap_or_else(invalid),
            Field::Larger => parse_size(v).map(Node::Larger).unwrap_or_else(invalid),
            Field::Smaller => parse_size(v).map(Node::Smaller).unwrap_or_else(invalid),
        }
    }
}

/// Rozbor dotazu; `now` = aktuální unixový čas (pro older_than / newer_than).
pub fn parse(query: &str, now: i64) -> Node {
    let mut p = Parser { s: query.chars().collect(), i: 0, now, _src: query };
    let mut parts = Vec::new();
    loop {
        let n = p.parse_and();
        if n != Node::All {
            parts.push(n);
        }
        p.skip_ws();
        match p.peek() {
            None => break,
            Some(_) => p.i += 1, // nadbytečná ')' nebo '}'
        }
    }
    match parts.len() {
        0 => Node::All,
        1 => parts.pop().unwrap(),
        _ => Node::And(parts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: &str) -> Node {
        Node::Text { text: s.into(), phrase: false, prefix: false, scope: Scope::Any }
    }

    #[test]
    fn slova_a_operatory() {
        let n = parse("smlouva from:novak has:attachment", 0);
        assert_eq!(
            n,
            Node::And(vec![t("smlouva"), Node::Person(Person::From, "novak".into()), Node::Has("attachment".into())])
        );
    }

    #[test]
    fn fraze_negace_nebo() {
        let n = parse("\"kupní smlouva\" -Brno nájem OR pacht", 0);
        assert_eq!(
            n,
            Node::And(vec![
                Node::Text { text: "kupní smlouva".into(), phrase: true, prefix: false, scope: Scope::Any },
                Node::Not(Box::new(t("Brno"))),
                Node::Or(vec![t("nájem"), t("pacht")]),
            ])
        );
    }

    #[test]
    fn ceske_aliasy_a_uvozovky() {
        let n = parse("od:Dvořáková štítek:\"Čeká na odpověď\" předmět:(výzva úhrada)", 0);
        match n {
            Node::And(v) => {
                assert_eq!(v[0], Node::Person(Person::From, "Dvořáková".into()));
                assert_eq!(v[1], Node::Label("Čeká na odpověď".into()));
                assert!(matches!(&v[2], Node::And(x) if x.len() == 2));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn data() {
        let a = parse("after:2026/01/15", 0);
        let b = parse("po:15.1.2026", 0);
        let c = parse("after:\"15. 1. 2026\"", 0);
        assert_eq!(a, b);
        assert_eq!(a, c);
        assert!(matches!(parse("older_than:2d", 1_000_000), Node::Before(x) if x == 1_000_000 - 172_800));
        assert!(matches!(parse("after:blabla", 0), Node::Invalid(_)));
    }

    #[test]
    fn slozene_zavorky_a_predpona() {
        let n = parse("(smlouv* OR dohod*) in:archive", 0);
        match n {
            Node::And(v) => {
                assert!(matches!(&v[0], Node::Or(x) if x.len() == 2));
                assert_eq!(v[1], Node::In("archive".into()));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn url_neni_pole() {
        assert_eq!(parse("https://example.com", 0), t("https://example.com"));
    }
}

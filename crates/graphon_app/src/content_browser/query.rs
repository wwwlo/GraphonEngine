//! Structured query parser/evaluator for Content Browser 2.0.
//!
//! Text search and the Advanced Filters UI both compile to this representation.

use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::asset_db::{AssetEntry, AssetImportStatus};
use crate::refs_index::RefsIndex;

#[derive(Clone, Debug, PartialEq)]
pub enum QueryExpr {
    True,
    Term(QueryTerm),
    Not(Box<QueryExpr>),
    And(Vec<QueryExpr>),
    Or(Vec<QueryExpr>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryField {
    Any,
    Name,
    Path,
    Type,
    Ext,
    Tag,
    Size,
    Modified,
    Created,
    Used,
    Missing,
    Duplicate,
    Uid,
    Dependency,
    ReferencedBy,
    ImportStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompareOp {
    Contains,
    Eq,
    Lt,
    Gt,
}

#[derive(Clone, Debug, PartialEq)]
pub struct QueryTerm {
    pub field: QueryField,
    pub op: CompareOp,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueryError {
    pub position: usize,
    pub message: String,
}

impl std::fmt::Display for QueryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} at {}", self.message, self.position)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Word(String),
    And,
    Or,
    Not,
    LParen,
    RParen,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    pos: usize,
}

fn tokenize(input: &str) -> Result<Vec<Token>, QueryError> {
    let chars: Vec<(usize, char)> = input.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < chars.len() {
        let (byte_pos, ch) = chars[i];
        if ch.is_whitespace() {
            i += 1;
            continue;
        }
        match ch {
            '(' => {
                out.push(Token {
                    kind: TokenKind::LParen,
                    pos: byte_pos,
                });
                i += 1;
                continue;
            }
            ')' => {
                out.push(Token {
                    kind: TokenKind::RParen,
                    pos: byte_pos,
                });
                i += 1;
                continue;
            }
            '!' => {
                out.push(Token {
                    kind: TokenKind::Not,
                    pos: byte_pos,
                });
                i += 1;
                continue;
            }
            _ => {}
        }

        let start = byte_pos;
        let mut word = String::new();
        let mut quote: Option<char> = None;
        let mut quoted = false;
        while i < chars.len() {
            let (_, c) = chars[i];
            if let Some(q) = quote {
                if c == q {
                    quote = None;
                } else if c == '\\' && i + 1 < chars.len() {
                    let (_, next) = chars[i + 1];
                    if next == q || next == '\\' {
                        word.push(next);
                        i += 1;
                    } else {
                        word.push(c);
                    }
                } else {
                    word.push(c);
                }
                i += 1;
                continue;
            }
            if c == '"' || c == '\'' {
                quoted = true;
                quote = Some(c);
                i += 1;
                continue;
            }
            if c.is_whitespace() || matches!(c, '(' | ')' | '!') {
                break;
            }
            word.push(c);
            i += 1;
        }
        if quote.is_some() {
            return Err(QueryError {
                position: start,
                message: "unterminated quoted string".into(),
            });
        }
        if word.is_empty() {
            continue;
        }
        let kind = if !quoted && word.eq_ignore_ascii_case("AND") {
            TokenKind::And
        } else if !quoted && word.eq_ignore_ascii_case("OR") {
            TokenKind::Or
        } else {
            TokenKind::Word(word)
        };
        out.push(Token { kind, pos: start });
    }
    Ok(out)
}

struct Parser {
    tokens: Vec<Token>,
    index: usize,
}

impl Parser {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.index)
    }

    fn take(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.index).cloned()?;
        self.index += 1;
        Some(token)
    }

    fn parse(mut self) -> Result<QueryExpr, QueryError> {
        if self.tokens.is_empty() {
            return Ok(QueryExpr::True);
        }
        let expr = self.parse_or()?;
        if let Some(token) = self.peek() {
            return Err(QueryError {
                position: token.pos,
                message: "unexpected token".into(),
            });
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<QueryExpr, QueryError> {
        let mut items = vec![self.parse_and()?];
        while matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Or)) {
            self.take();
            items.push(self.parse_and()?);
        }
        Ok(if items.len() == 1 {
            items.pop().unwrap()
        } else {
            QueryExpr::Or(items)
        })
    }

    fn parse_and(&mut self) -> Result<QueryExpr, QueryError> {
        let mut items = vec![self.parse_unary()?];
        loop {
            match self.peek().map(|t| &t.kind) {
                Some(TokenKind::And) => {
                    self.take();
                    items.push(self.parse_unary()?);
                }
                Some(TokenKind::Word(_)) | Some(TokenKind::Not) | Some(TokenKind::LParen) => {
                    // whitespace adjacency is implicit AND
                    items.push(self.parse_unary()?);
                }
                _ => break,
            }
        }
        Ok(if items.len() == 1 {
            items.pop().unwrap()
        } else {
            QueryExpr::And(items)
        })
    }

    fn parse_unary(&mut self) -> Result<QueryExpr, QueryError> {
        if matches!(self.peek().map(|t| &t.kind), Some(TokenKind::Not)) {
            self.take();
            return Ok(QueryExpr::Not(Box::new(self.parse_unary()?)));
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<QueryExpr, QueryError> {
        let Some(token) = self.take() else {
            return Err(QueryError {
                position: 0,
                message: "expected expression".into(),
            });
        };
        match token.kind {
            TokenKind::Word(word) => Ok(QueryExpr::Term(parse_term(&word))),
            TokenKind::LParen => {
                let expr = self.parse_or()?;
                match self.take() {
                    Some(Token {
                        kind: TokenKind::RParen,
                        ..
                    }) => Ok(expr),
                    Some(other) => Err(QueryError {
                        position: other.pos,
                        message: "expected ')'".into(),
                    }),
                    None => Err(QueryError {
                        position: token.pos,
                        message: "missing ')'".into(),
                    }),
                }
            }
            TokenKind::RParen => Err(QueryError {
                position: token.pos,
                message: "unexpected ')'".into(),
            }),
            TokenKind::And | TokenKind::Or => Err(QueryError {
                position: token.pos,
                message: "operator without left operand".into(),
            }),
            TokenKind::Not => unreachable!(),
        }
    }
}

fn parse_term(raw: &str) -> QueryTerm {
    let Some((field_raw, mut value)) = raw.split_once(':') else {
        return QueryTerm {
            field: QueryField::Any,
            op: CompareOp::Contains,
            value: raw.to_string(),
        };
    };
    let field = match field_raw.to_ascii_lowercase().as_str() {
        "name" => QueryField::Name,
        "path" => QueryField::Path,
        "type" | "kind" => QueryField::Type,
        "ext" => QueryField::Ext,
        "tag" => QueryField::Tag,
        "size" => QueryField::Size,
        "modified" => QueryField::Modified,
        "created" => QueryField::Created,
        "used" => QueryField::Used,
        "missing" => QueryField::Missing,
        "duplicate" => QueryField::Duplicate,
        "uid" => QueryField::Uid,
        "dependency" => QueryField::Dependency,
        "referenced-by" | "referenced_by" => QueryField::ReferencedBy,
        "status" | "import-status" | "import_status" => QueryField::ImportStatus,
        _ => QueryField::Any,
    };
    let mut op = match field {
        QueryField::Name
        | QueryField::Path
        | QueryField::Type
        | QueryField::Tag
        | QueryField::Dependency
        | QueryField::ReferencedBy
        | QueryField::Any => CompareOp::Contains,
        _ => CompareOp::Eq,
    };
    if let Some(rest) = value.strip_prefix('>') {
        op = CompareOp::Gt;
        value = rest;
    } else if let Some(rest) = value.strip_prefix('<') {
        op = CompareOp::Lt;
        value = rest;
    } else if let Some(rest) = value.strip_prefix('=') {
        op = CompareOp::Eq;
        value = rest;
    }
    QueryTerm {
        field,
        op,
        value: value.to_string(),
    }
}

pub fn parse(input: &str) -> Result<QueryExpr, QueryError> {
    Parser {
        tokens: tokenize(input)?,
        index: 0,
    }
    .parse()
}

#[derive(Debug)]
pub struct QueryRuntime<'a> {
    pub refs: &'a RefsIndex,
    pub duplicate_hashes: &'a HashSet<u64>,
    pub missing_targets: &'a HashSet<String>,
    pub now_secs: u64,
}

impl<'a> QueryRuntime<'a> {
    pub fn new(
        refs: &'a RefsIndex,
        duplicate_hashes: &'a HashSet<u64>,
        missing_targets: &'a HashSet<String>,
    ) -> Self {
        Self {
            refs,
            duplicate_hashes,
            missing_targets,
            now_secs: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        }
    }
}

pub fn evaluate(expr: &QueryExpr, entry: &AssetEntry, runtime: &QueryRuntime<'_>) -> bool {
    match expr {
        QueryExpr::True => true,
        QueryExpr::Term(term) => evaluate_term(term, entry, runtime),
        QueryExpr::Not(inner) => !evaluate(inner, entry, runtime),
        QueryExpr::And(items) => items.iter().all(|item| evaluate(item, entry, runtime)),
        QueryExpr::Or(items) => items.iter().any(|item| evaluate(item, entry, runtime)),
    }
}

fn evaluate_term(term: &QueryTerm, entry: &AssetEntry, runtime: &QueryRuntime<'_>) -> bool {
    let needle = if matches!(
        term.field,
        QueryField::Any | QueryField::Path | QueryField::Dependency | QueryField::ReferencedBy
    ) {
        term.value.replace('\\', "/").to_lowercase()
    } else {
        term.value.to_lowercase()
    };
    match term.field {
        QueryField::Any => {
            contains_ci(&entry.file_name, &needle) || contains_ci(&entry.rel, &needle)
        }
        QueryField::Name => compare_text(&entry.file_name, &needle, term.op),
        QueryField::Path => compare_text(&entry.rel, &needle, term.op),
        QueryField::Type => {
            let kind = format!("{:?}", entry.kind).to_ascii_lowercase();
            compare_text(&kind, &needle, term.op)
        }
        QueryField::Ext => compare_text(&entry.extension, needle.trim_start_matches('.'), term.op),
        QueryField::Tag => entry
            .tags
            .iter()
            .any(|tag| compare_text(tag, &needle, term.op)),
        QueryField::Size => parse_size_bytes(&term.value)
            .is_some_and(|value| compare_u64(entry.size, value, term.op)),
        QueryField::Modified => {
            compare_date_or_age(entry.mtime, &term.value, term.op, runtime.now_secs)
        }
        QueryField::Created => {
            let timestamp = entry.created.max(entry.discovered);
            compare_date_or_age(timestamp, &term.value, term.op, runtime.now_secs)
        }
        QueryField::Used => parse_bool(&term.value)
            .is_some_and(|wanted| (runtime.refs.users_of(&entry.rel).len() > 0) == wanted),
        QueryField::Missing => parse_bool(&term.value).is_some_and(|wanted| {
            let missing = runtime
                .refs
                .uses_of(&entry.rel)
                .iter()
                .any(|target| runtime.missing_targets.contains(target));
            missing == wanted
        }),
        QueryField::Duplicate => parse_bool(&term.value)
            .is_some_and(|wanted| runtime.duplicate_hashes.contains(&entry.hash) == wanted),
        QueryField::Uid => {
            let value = term.value.trim();
            let as_dec = value.parse::<u64>().ok();
            let as_hex = value
                .strip_prefix("0x")
                .or_else(|| value.strip_prefix("0X"))
                .and_then(|v| u64::from_str_radix(v, 16).ok());
            as_dec
                .or(as_hex)
                .is_some_and(|uid| compare_u64(entry.uid, uid, term.op))
        }
        QueryField::Dependency => runtime
            .refs
            .uses_of(&entry.rel)
            .iter()
            .any(|value| reference_matches(value, &needle)),
        QueryField::ReferencedBy => runtime
            .refs
            .users_of(&entry.rel)
            .iter()
            .any(|value| reference_matches(value, &needle)),
        QueryField::ImportStatus => {
            let status = match entry.import_status {
                AssetImportStatus::Ready => "ready",
                AssetImportStatus::Stale => "stale",
                AssetImportStatus::Missing => "missing",
                AssetImportStatus::Error => "error",
            };
            compare_text(status, &needle, term.op)
        }
    }
}

fn reference_matches(value: &str, needle: &str) -> bool {
    value.to_lowercase().contains(needle)
}

fn contains_ci(value: &str, lowercase_needle: &str) -> bool {
    value.to_lowercase().contains(lowercase_needle)
}

fn compare_text(value: &str, lowercase_needle: &str, op: CompareOp) -> bool {
    let value = value.to_lowercase();
    match op {
        CompareOp::Contains => value.contains(lowercase_needle),
        CompareOp::Eq => value == lowercase_needle,
        CompareOp::Lt => value.as_str() < lowercase_needle,
        CompareOp::Gt => value.as_str() > lowercase_needle,
    }
}

fn compare_u64(actual: u64, expected: u64, op: CompareOp) -> bool {
    match op {
        CompareOp::Contains | CompareOp::Eq => actual == expected,
        CompareOp::Lt => actual < expected,
        CompareOp::Gt => actual > expected,
    }
}

pub fn parse_size_bytes(raw: &str) -> Option<u64> {
    let value = raw.trim().to_ascii_lowercase();
    let split = value
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_digit() && *ch != '.')
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    let number: f64 = value[..split].parse().ok()?;
    let unit = value[split..].trim();
    let factor = match unit {
        "" | "b" => 1.0,
        "kb" | "kib" => 1024.0,
        "mb" | "mib" => 1024.0 * 1024.0,
        "gb" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "tb" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    let bytes = number * factor;
    if !bytes.is_finite() || bytes < 0.0 || bytes > u64::MAX as f64 {
        None
    } else {
        Some(bytes.round() as u64)
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "on" => Some(true),
        "false" | "no" | "0" | "off" => Some(false),
        _ => None,
    }
}

fn parse_age_seconds(raw: &str) -> Option<u64> {
    let value = raw.trim().to_ascii_lowercase();
    let split = value
        .char_indices()
        .find(|(_, ch)| !ch.is_ascii_digit())
        .map(|(i, _)| i)
        .unwrap_or(value.len());
    let number: u64 = value[..split].parse().ok()?;
    let unit = value[split..].trim();
    let factor = match unit {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" => 60 * 60,
        "d" | "day" | "days" => 24 * 60 * 60,
        "w" | "week" | "weeks" => 7 * 24 * 60 * 60,
        _ => return None,
    };
    number.checked_mul(factor)
}

fn compare_date_or_age(actual: u64, raw: &str, op: CompareOp, now: u64) -> bool {
    if actual == 0 {
        return false;
    }
    if let Some(age) = parse_age_seconds(raw) {
        let actual_age = now.saturating_sub(actual);
        // User syntax "modified:<7d" means age < 7 days.
        return compare_u64(actual_age, age, op);
    }
    let Some(timestamp) = parse_iso_date(raw) else {
        return false;
    };
    compare_u64(actual, timestamp, op)
}

/// Parse YYYY-MM-DD at 00:00:00 UTC without an external date dependency.
fn parse_iso_date(raw: &str) -> Option<u64> {
    let mut parts = raw.trim().split('-');
    let year: i32 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let days = days_from_civil(year, month, day)?;
    u64::try_from(days).ok()?.checked_mul(86_400)
}

/// Howard Hinnant civil-date conversion. Returns days since Unix epoch.
fn days_from_civil(year: i32, month: u32, day: u32) -> Option<i64> {
    if year < 1970 || !(1..=12).contains(&month) {
        return None;
    }
    let max_day = match month {
        2 if is_leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if day == 0 || day > max_day {
        return None;
    }
    let y = i64::from(year) - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from(month) + if month > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

fn is_leap(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn duplicate_hashes<'a>(entries: impl Iterator<Item = &'a AssetEntry>) -> HashSet<u64> {
    let mut counts: HashMap<u64, usize> = HashMap::new();
    for entry in entries {
        if entry.hash != 0 {
            *counts.entry(entry.hash).or_default() += 1;
        }
    }
    counts
        .into_iter()
        .filter_map(|(hash, count)| (count > 1).then_some(hash))
        .collect()
}

pub fn missing_targets(refs: &RefsIndex, indexed_paths: &HashSet<String>) -> HashSet<String> {
    refs.uses_of
        .values()
        .flatten()
        .filter(|target| {
            !target.starts_with("procedural:")
                && !target.starts_with("builtin:")
                && !indexed_paths.contains(*target)
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asset_ids::MetaKind;

    fn entry() -> AssetEntry {
        AssetEntry {
            uid: 42,
            rel: "meshes/Factory Door.gem".into(),
            kind: MetaKind::Mesh,
            hash: 123,
            size: 12 * 1024 * 1024,
            mtime: parse_iso_date("2026-12-10").unwrap(),
            settings: None,
            runtime_hash: None,
            file_name: "Factory Door.gem".into(),
            extension: "gem".into(),
            created: parse_iso_date("2026-11-20").unwrap(),
            discovered: parse_iso_date("2026-11-20").unwrap(),
            imported: parse_iso_date("2026-12-10").unwrap(),
            tags: vec!["Industrial".into(), "Door".into()],
            source_asset: None,
            import_status: AssetImportStatus::Ready,
            dependency_count: 0,
            reverse_dependency_count: 0,
        }
    }

    #[test]
    fn parser_supports_boolean_quotes_and_negation() {
        let parsed = parse(r#"type:mesh AND (tag:"Industrial" OR tag:factory) !path:old"#).unwrap();
        assert!(matches!(parsed, QueryExpr::And(_)));
        assert!(parse(r#"name:"unterminated"#).is_err());
    }

    #[test]
    fn quoted_boolean_operator_is_search_text() {
        let QueryExpr::Term(term) = parse("\"OR\"").unwrap() else {
            panic!("quoted OR must be a search term");
        };
        assert_eq!(term.field, QueryField::Any);
        assert_eq!(term.value, "OR");
        assert_eq!(
            parse("AND").unwrap_err().message,
            "operator without left operand"
        );
    }

    #[test]
    fn parser_supports_implicit_and_and_explicit_or() {
        let parsed = parse("name:door type:mesh OR ext:glb").unwrap();
        let QueryExpr::Or(items) = parsed else {
            panic!("expected OR")
        };
        assert_eq!(items.len(), 2);
        assert!(matches!(items[0], QueryExpr::And(_)));
    }

    #[test]
    fn size_and_date_parsing() {
        assert_eq!(parse_size_bytes("512kb"), Some(512 * 1024));
        assert_eq!(parse_size_bytes("10mb"), Some(10 * 1024 * 1024));
        assert_eq!(parse_iso_date("1970-01-01"), Some(0));
        assert_eq!(parse_iso_date("2026-12-01"), Some(1_796_083_200));
        assert!(parse_iso_date("2026-02-30").is_none());
    }

    #[test]
    fn search_matches_cyrillic_names_and_windows_paths() {
        let mut asset = entry();
        asset.file_name = "Листва.gem".into();
        asset.rel = "Модели/Листва.gem".into();
        let refs = RefsIndex::default();
        let (dup, missing) = (HashSet::new(), HashSet::new());
        let runtime = QueryRuntime::new(&refs, &dup, &missing);
        for text in ["name:лист", r"модели\лист", r"path:модели\лист"] {
            assert!(evaluate(&parse(text).unwrap(), &asset, &runtime), "{text}");
        }
    }

    #[test]
    fn evaluator_supports_core_fields() {
        let mut refs = RefsIndex::default();
        refs.users_of.insert(
            "meshes/Factory Door.gem".into(),
            vec!["scenes/main.ges".into()],
        );
        refs.uses_of.insert(
            "meshes/Factory Door.gem".into(),
            vec!["textures/door.png".into()],
        );
        let dup = HashSet::from([123]);
        let missing = HashSet::from(["textures/door.png".into()]);
        let mut runtime = QueryRuntime::new(&refs, &dup, &missing);
        runtime.now_secs = parse_iso_date("2026-12-14").unwrap();
        let e = entry();
        for query in [
            r#"name:"factory door""#,
            "type:mesh",
            "ext:gem",
            "tag:industrial",
            "size:>10mb",
            "modified:<7d",
            "created:<30d",
            "used:true",
            "missing:true",
            "duplicate:true",
            "uid:42",
            "dependency:door.png",
            "referenced-by:main.ges",
        ] {
            let expr = parse(query).unwrap();
            assert!(evaluate(&expr, &e, &runtime), "query failed: {query}");
        }
        assert!(!evaluate(&parse("size:<512kb").unwrap(), &e, &runtime));
        assert!(!evaluate(&parse("used:false").unwrap(), &e, &runtime));
    }
}

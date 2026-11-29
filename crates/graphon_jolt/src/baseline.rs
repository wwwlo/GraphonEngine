//! Базлайн бенчмарков и история прогонов (В2-12).
//!
//! Базлайн — `benches/baseline.json` в манифест-каталоге крейта (коммитится):
//! записи `{host, commit, date, scene, threads, median_ms, p95_ms}` с ключом
//! (scene, threads, host). Абсолютные ms/шаг сравниваются только в пределах
//! одной машины (dev-профиль и железо дают разный уровень), поэтому запись
//! на новой машине самосоздаётся. История — append-only JSONL в
//! `artifacts/perf/history.jsonl` (gitignore): локальный тренд прогонов,
//! якорные записи (например, rapier-эпохи) можно внести вручную.
//!
//! JSON — собственный минимальный reader/writer: формат наш, зависимостей
//! на serde в воркспейсе нет.

use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Одна запись базлайна (ключ — (scene, threads, host, method)).
/// `method` разводит замеры раннера ("bench", тихий прогон) и
/// регресс-гейта ("gate", прогон внутри harness'а с параллельными
/// тестами — конкурентная нагрузка иная, сравнивать их напрямую нельзя:
/// ложный регресс +40% на неизменном коде).
#[derive(Clone, Debug, PartialEq)]
pub struct BaselineEntry {
    pub host: String,
    pub commit: String,
    pub date: String,
    pub scene: String,
    pub threads: usize,
    pub median_ms: f64,
    pub p95_ms: f64,
    pub method: String,
}

/// Имя машины: абсолютные допуски бенчей — только внутри одного host.
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".to_string())
}

/// Короткий хэш HEAD (git в PATH; иначе "unknown").
pub fn git_commit() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Гражданская дата из числа дней от эпохи (алгоритм Ховарда Хиннанта).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let y = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365 + era * 400;
    // doy — внутри эры: от года, приведённого к 0..399.
    let y0 = y - era * 400;
    let doy = doe - (365 * y0 + y0 / 4 - y0 / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

/// Сегодня в UTC (YYYY-MM-DD) — без зависимостей.
pub fn today() -> String {
    let days = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() / 86_400)
        .unwrap_or(0) as i64;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Замена/добавление записи с тем же (scene, threads, host, method).
pub fn upsert(entries: &mut Vec<BaselineEntry>, e: BaselineEntry) {
    let key = (&e.scene, e.threads, &e.host, &e.method);
    if let Some(slot) = entries
        .iter_mut()
        .find(|x| (&x.scene, x.threads, &x.host, &x.method) == (key.0, key.1, key.2, key.3))
    {
        *slot = e;
    } else {
        entries.push(e);
    }
}

/// Одна JSONL-строка записи (история прогонов history.jsonl).
pub fn entry_jsonl(e: &BaselineEntry) -> String {
    format!(
        "{{\"host\":{},\"commit\":{},\"date\":{},\"scene\":{},\"threads\":{},\"median_ms\":{},\"p95_ms\":{},\"method\":{}}}",
        jstr(&e.host),
        jstr(&e.commit),
        jstr(&e.date),
        jstr(&e.scene),
        e.threads,
        jnum(e.median_ms),
        jnum(e.p95_ms),
        jstr(&e.method),
    )
}

/// Нарушения допуска: измеренная медиана больше базовой на tolerance
/// (доля, 0.25 = +25%). Без базовой записи — пропуск (не нарушение).
pub fn violations<'a>(
    base: &[BaselineEntry],
    measured: impl IntoIterator<Item = &'a BaselineEntry>,
    tolerance: f64,
) -> Vec<String> {
    let mut out = Vec::new();
    for m in measured {
        let Some(b) = base.iter().find(|b| {
            b.scene == m.scene && b.threads == m.threads && b.host == m.host && b.method == m.method
        }) else {
            continue;
        };
        if m.median_ms > b.median_ms * (1.0 + tolerance) {
            out.push(format!(
                "{} (threads={}): {:.3} ms/шаг против базовых {:.3} (+{:.0}%)",
                m.scene,
                m.threads,
                m.median_ms,
                b.median_ms,
                (m.median_ms / b.median_ms - 1.0) * 100.0
            ));
        }
    }
    out
}

/// Чтение базлайна; отсутствующий файл — пустой список.
pub fn load(path: impl AsRef<Path>) -> io::Result<Vec<BaselineEntry>> {
    let text = match std::fs::read_to_string(path.as_ref()) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let json = parse_json(&text)?;
    let mut out = Vec::new();
    let Some(entries) = json.get("entries") else {
        return Ok(out);
    };
    let Json::Arr(items) = entries else {
        return Err(bad("entries не массив"));
    };
    for it in items {
        let obj = |k: &str| {
            it.get(k).and_then(|v| match v {
                Json::Num(n) => Some(*n),
                _ => None,
            })
        };
        let s = |k: &str| {
            it.get(k).and_then(|v| match v {
                Json::Str(s) => Some(s.clone()),
                _ => None,
            })
        };
        out.push(BaselineEntry {
            host: s("host").ok_or_else(|| bad("host"))?,
            commit: s("commit").ok_or_else(|| bad("commit"))?,
            date: s("date").ok_or_else(|| bad("date"))?,
            scene: s("scene").ok_or_else(|| bad("scene"))?,
            threads: obj("threads").ok_or_else(|| bad("threads"))? as usize,
            median_ms: obj("median_ms").ok_or_else(|| bad("median_ms"))?,
            p95_ms: obj("p95_ms").ok_or_else(|| bad("p95_ms"))?,
            // Поле добавлено разделением методов; старые файлы без
            // него трактуем как замеры раннера.
            method: s("method").unwrap_or_else(|| "bench".to_string()),
        });
    }
    Ok(out)
}

/// Запись базлайна (красивый JSON с отступами — диффабелен).
pub fn store(path: impl AsRef<Path>, entries: &[BaselineEntry]) -> io::Result<()> {
    let mut s = String::from("{\n  \"version\": 1,\n  \"entries\": [\n");
    for (i, e) in entries.iter().enumerate() {
        s.push_str(&format!(
            "    {{\"host\":{},\"commit\":{},\"date\":{},\"scene\":{},\"threads\":{},\"median_ms\":{},\"p95_ms\":{},\"method\":{}}}{}\n",
            jstr(&e.host),
            jstr(&e.commit),
            jstr(&e.date),
            jstr(&e.scene),
            e.threads,
            jnum(e.median_ms),
            jnum(e.p95_ms),
            jstr(&e.method),
            if i + 1 < entries.len() { "," } else { "" }
        ));
    }
    s.push_str("  ]\n}\n");
    if let Some(dir) = path.as_ref().parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path.as_ref(), s)
}

fn jstr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn jnum(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{v:.1}")
    } else {
        format!("{v}")
    }
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("baseline.json: {msg}"))
}

// ─── Минимальный JSON-ридер (свой формат, без зависимостей) ─────────────

#[derive(Clone, Debug, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(pairs) => pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

fn parse_json(text: &str) -> io::Result<Json> {
    let mut p = JParser {
        bytes: text.as_bytes(),
        pos: 0,
    };
    p.ws();
    let v = p.value()?;
    p.ws();
    if p.pos != p.bytes.len() {
        return Err(bad("мусор после корня"));
    }
    Ok(v)
}

struct JParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JParser<'a> {
    fn ws(&mut self) {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            self.pos += 1;
        }
    }
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }
    fn expect(&mut self, b: u8) -> io::Result<()> {
        if self.peek() == Some(b) {
            self.pos += 1;
            Ok(())
        } else {
            Err(bad(&format!("ожидался байт {b}")))
        }
    }
    fn value(&mut self) -> io::Result<Json> {
        self.ws();
        match self.peek() {
            Some(b'{') => {
                self.pos += 1;
                let mut pairs = Vec::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Json::Obj(pairs));
                }
                loop {
                    self.ws();
                    let key = self.string()?;
                    self.ws();
                    self.expect(b':')?;
                    let val = self.value()?;
                    pairs.push((key, val));
                    self.ws();
                    match self.peek() {
                        Some(b',') => {
                            self.pos += 1;
                        }
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(Json::Obj(pairs));
                        }
                        _ => return Err(bad("объект: ожидалась , или }")),
                    }
                }
            }
            Some(b'[') => {
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Json::Arr(items));
                }
                loop {
                    items.push(self.value()?);
                    self.ws();
                    match self.peek() {
                        Some(b',') => {
                            self.pos += 1;
                        }
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(Json::Arr(items));
                        }
                        _ => return Err(bad("массив: ожидалась , или ]")),
                    }
                }
            }
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => {
                self.keyword("true")?;
                Ok(Json::Bool(true))
            }
            Some(b'f') => {
                self.keyword("false")?;
                Ok(Json::Bool(false))
            }
            Some(b'n') => {
                self.keyword("null")?;
                Ok(Json::Null)
            }
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            _ => Err(bad("неожиданный байт значения")),
        }
    }
    fn keyword(&mut self, kw: &str) -> io::Result<()> {
        if self.bytes[self.pos..].starts_with(kw.as_bytes()) {
            self.pos += kw.len();
            Ok(())
        } else {
            Err(bad(&format!("keyword {kw}")))
        }
    }
    fn string(&mut self) -> io::Result<String> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let Some(b) = self.peek() else {
                return Err(bad("оборванная строка"));
            };
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let Some(e) = self.peek() else {
                        return Err(bad("оборванный escape"));
                    };
                    self.pos += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        b'r' => out.push('\r'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'u' => {
                            let hex = self
                                .bytes
                                .get(self.pos..self.pos + 4)
                                .ok_or_else(|| bad("оборванный \\u"))?;
                            let code = u32::from_str_radix(
                                std::str::from_utf8(hex).map_err(|_| bad("\\u не utf8"))?,
                                16,
                            )
                            .map_err(|_| bad("\\u не hex"))?;
                            self.pos += 4;
                            out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                        }
                        _ => return Err(bad("плохой escape")),
                    }
                }
                b => out.push(b as char),
            }
        }
    }
    fn number(&mut self) -> io::Result<Json> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e') | Some(b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+') | Some(b'-')) {
                self.pos += 1;
            }
            while self.peek().is_some_and(|b| b.is_ascii_digit()) {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| bad("число"))?;
        s.parse::<f64>()
            .map(Json::Num)
            .map_err(|_| bad(&format!("число {s}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let mut entries = vec![BaselineEntry {
            host: "h\"1".to_string(),
            commit: "abc".to_string(),
            date: "2026-10-31".to_string(),
            scene: "box_stack".to_string(),
            threads: 4,
            median_ms: 0.125,
            p95_ms: 0.2,
            method: "bench".to_string(),
        }];
        let replacement = BaselineEntry {
            commit: "def".to_string(),
            ..entries[0].clone()
        };
        upsert(&mut entries, replacement);
        assert_eq!(entries.len(), 1, "upsert по ключу заменяет");
        assert_eq!(entries[0].commit, "def");
        let path = std::env::temp_dir().join("graphon_baseline_test.json");
        store(&path, &entries).unwrap();
        let back = load(&path).unwrap();
        assert_eq!(back, entries, "store/load round-trip");
        let extra = BaselineEntry {
            scene: "parkour".to_string(),
            ..entries[0].clone()
        };
        upsert(&mut entries, extra);
        assert_eq!(entries.len(), 2);
        let tampered = BaselineEntry {
            median_ms: 0.2,
            ..entries[0].clone()
        };
        let v = violations(&entries, [&tampered], 0.25);
        assert_eq!(v.len(), 1, "+60% — нарушение при допуске 25%");
    }

    #[test]
    fn civil_date_known_anchors() {
        // Нулевой день эпохи — 1970-01-01; 1970 не високосный, день 365 —
        // 1971-01-01.
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(365), (1971, 1, 1));
        // Високосная граница около 2000-02-13 (день 11000 эпохи).
        assert_eq!(civil_from_days(11_000), (2000, 2, 13));
    }
}

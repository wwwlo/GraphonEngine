//! Лексер и Pratt-парсер: Rhs, Tok, lex, P (этап R4: механический вынос из shader_graph_import.rs без изменения логики).
use super::*;

// ─── Дерево выражения ────────────────────────────────────────────────────

/// Подмножество WGSL, порождаемое expr-ветками.
#[derive(Clone, Debug)]
pub(crate) enum Rhs {
    /// sg{id}_{порт}.
    Ref(u64, u32),
    /// Канонический литерал (формат fmt_f32).
    Lit(String),
    BoolLit(bool),
    Call(String, Vec<Rhs>),
    Bin(String, Box<Rhs>, Box<Rhs>),
    /// (!x)
    Not(Box<Rhs>),
    /// (~x) — битовое отрицание (SG23c).
    BNot(Box<Rhs>),
    /// e.rgb / e.x.
    Comp(Box<Rhs>, String),
    /// vec3f(a, b, c), vecNf(x), vec3<bool>(x).
    Ctor(String, Vec<Rhs>),
    /// Атрибут/внешнее имя: in.uv, frame.params.x, sg21_acc.
    Raw(String),
}

impl Rhs {
    pub(crate) fn render(&self) -> String {
        match self {
            Rhs::Ref(n, p) => format!("sg{n}_{p}"),
            Rhs::Lit(s) => s.clone(),
            Rhs::BoolLit(b) => format!("{b}"),
            Rhs::Call(name, args) => fmt_call(name, args),
            Rhs::Bin(op, a, b) => format!("({} {op} {})", a.render(), b.render()),
            Rhs::Not(x) => format!("(!{})", x.render()),
            Rhs::BNot(x) => format!("(~{})", x.render()),
            Rhs::Comp(e, c) => format!("{}.{}", e.render(), c),
            Rhs::Ctor(name, args) => fmt_call(name, args),
            Rhs::Raw(s) => s.clone(),
        }
    }
}

/// Сборка сырого пути из цепочки комп-доступов: Comp(Raw("frame"),…).
pub(crate) fn flatten_raw(r: &Rhs) -> Option<String> {
    match r {
        Rhs::Raw(s) => Some(s.clone()),
        Rhs::Comp(e, c) => flatten_raw(e).map(|s| format!("{s}.{c}")),
        _ => None,
    }
}

pub(crate) fn fmt_call(name: &str, args: &[Rhs]) -> String {
    format!(
        "{name}({})",
        args.iter().map(Rhs::render).collect::<Vec<_>>().join(", ")
    )
}

// ─── Лексер ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok {
    Id(String),
    Num(String),
    P(String),
}

pub(crate) fn lex(s: &str) -> Result<Vec<Tok>, String> {
    let b: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        // Идентификаторы WGSL — Unicode (XID_start/_continue): имена
        // констант/параметров кириллицей легальны; is_alphabetic —
        // приближение XID, покрывающее практику.
        if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_') {
                i += 1;
            }
            out.push(Tok::Id(b[start..i].iter().collect()));
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == '.') {
                if (b[i] == 'e' || b[i] == 'E') && i + 1 < b.len() && b[i + 1] == '-' {
                    i += 1;
                }
                i += 1;
            }
            out.push(Tok::Num(b[start..i].iter().collect()));
            continue;
        }
        let rest: String = b[i..].iter().take(2).collect();
        // «<<»/«>>» — сдвиги (SG23c), раньше односимвольных «<»/«>».
        if ["<=", ">=", "==", "!=", "&&", "||", "<<", ">>"].contains(&rest.as_str()) {
            out.push(Tok::P(rest));
            i += 2;
            continue;
        }
        if "()[]{},;+-*/<>!.&|^%~".contains(c) {
            out.push(Tok::P(c.to_string()));
            i += 1;
            continue;
        }
        return Err(format!("неожиданный символ «{c}»"));
    }
    Ok(out)
}

// ─── Парсер ──────────────────────────────────────────────────────────────

pub(crate) struct P<'t> {
    pub(crate) toks: &'t [Tok],
    pub(crate) pos: usize,
}

impl<'t> P<'t> {
    pub(crate) fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    pub(crate) fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Tok::P(x)) if x == p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    pub(crate) fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("ожидалось «{p}»"))
        }
    }
    pub(crate) fn expect_id(&mut self, name: &str) -> Result<(), String> {
        if matches!(self.peek(), Some(Tok::Id(x)) if x == name) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("ожидался идентификатор «{name}»"))
        }
    }
    pub(crate) fn expect_num(&mut self, name: &str) -> Result<(), String> {
        if matches!(self.peek(), Some(Tok::Num(x)) if x == name) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("ожидалось число «{name}»"))
        }
    }

    pub(crate) fn expr(&mut self) -> Result<Rhs, String> {
        let mut a = self.and_level()?;
        while self.eat("||") {
            let b = self.and_level()?;
            a = Rhs::Bin("||".into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    pub(crate) fn and_level(&mut self) -> Result<Rhs, String> {
        let mut a = self.cmp_level()?;
        while self.eat("&&") {
            let b = self.cmp_level()?;
            a = Rhs::Bin("&&".into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    pub(crate) fn cmp_level(&mut self) -> Result<Rhs, String> {
        let a = self.bit_level()?;
        for op in ["<=", ">=", "==", "!=", "<", ">"] {
            if matches!(self.peek(), Some(Tok::P(x)) if x == op) {
                self.pos += 1;
                let b = self.bit_level()?;
                return Ok(Rhs::Bin(op.into(), Box::new(a), Box::new(b)));
            }
        }
        Ok(a)
    }
    /// Целочисленные/битовые уровни (SG23c): сдвиги и битовые операции в
    /// одном лево-ассоциативном уровне между сравнениями и сложением.
    /// Прецеденция & ^ | относительно друг друга не различается — канон и
    /// рукописный код пишут скобки; дерево нужно лишь для узнавания нод.
    pub(crate) fn bit_level(&mut self) -> Result<Rhs, String> {
        let mut a = self.add_level()?;
        loop {
            let op = match self.peek() {
                Some(Tok::P(x)) if ["<<", ">>", "&", "|", "^"].contains(&x.as_str()) => x.clone(),
                _ => break,
            };
            self.pos += 1;
            let b = self.add_level()?;
            a = Rhs::Bin(op, Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    pub(crate) fn add_level(&mut self) -> Result<Rhs, String> {
        let mut a = self.mul_level()?;
        loop {
            let op = if self.eat("+") {
                "+"
            } else if self.eat("-") {
                "-"
            } else {
                break;
            };
            let b = self.mul_level()?;
            a = Rhs::Bin(op.into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    pub(crate) fn mul_level(&mut self) -> Result<Rhs, String> {
        let mut a = self.unary()?;
        loop {
            let op = if self.eat("*") {
                "*"
            } else if self.eat("/") {
                "/"
            } else if self.eat("%") {
                "%"
            } else {
                break;
            };
            let b = self.unary()?;
            a = Rhs::Bin(op.into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    pub(crate) fn unary(&mut self) -> Result<Rhs, String> {
        if self.eat("!") {
            return Ok(Rhs::Not(Box::new(self.unary()?)));
        }
        if self.eat("~") {
            // ~x — битовое отрицание (SG23c).
            return Ok(Rhs::BNot(Box::new(self.unary()?)));
        }
        if self.eat("-") {
            if let Some(Tok::Num(n)) = self.peek() {
                let n = n.clone();
                self.pos += 1;
                return Ok(Rhs::Lit(format!("-{n}")));
            }
            // Общее отрицание (SG23): `-expr` → Subtract(0.0, expr);
            // каноничную форму эмиттит регенерация, типы проверит naga.
            let e = self.unary()?;
            return Ok(Rhs::Bin(
                "-".into(),
                Box::new(Rhs::Lit("0.0".into())),
                Box::new(e),
            ));
        }
        self.postfix()
    }
    pub(crate) fn postfix(&mut self) -> Result<Rhs, String> {
        let mut e = self.primary()?;
        while self.eat(".") {
            let Some(Tok::Id(c)) = self.peek() else {
                return Err("ожидалось имя компоненты после «.»".into());
            };
            let c = c.clone();
            self.pos += 1;
            e = Rhs::Comp(Box::new(e), c);
        }
        Ok(e)
    }
    pub(crate) fn call_args(&mut self) -> Result<Vec<Rhs>, String> {
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(args);
        }
        loop {
            args.push(self.expr()?);
            if self.eat(")") {
                break;
            }
            self.expect(",")?;
        }
        Ok(args)
    }
    pub(crate) fn primary(&mut self) -> Result<Rhs, String> {
        match self.peek().cloned() {
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(Rhs::Lit(n))
            }
            Some(Tok::P(p)) if p == "(" => {
                self.pos += 1;
                let e = self.expr()?;
                self.expect(")")?;
                Ok(e)
            }
            Some(Tok::Id(id)) => {
                self.pos += 1;
                if self.eat("(") {
                    let args = self.call_args()?;
                    // vecNf/vecNi/vecN<bool>(…) — конструкторы, остальное —
                    // вызовы функций.
                    if id.starts_with("vec") {
                        return Ok(Rhs::Ctor(id, args));
                    }
                    return Ok(Rhs::Call(id, args));
                }
                if id.starts_with("vec") && self.eat("<") {
                    // vec3<bool>(…)
                    let Some(Tok::Id(t)) = self.peek().cloned() else {
                        return Err("ожидался тип в <…>".into());
                    };
                    self.pos += 1;
                    self.expect(">")?;
                    self.expect("(")?;
                    return Ok(Rhs::Ctor(format!("{id}<{t}>"), self.call_args()?));
                }
                // Точечный огонь: point_lights[u32(max(E, 0.0))].поле
                if id == "point_lights" && self.eat("[") {
                    self.expect_id("u32")?;
                    self.expect("(")?;
                    self.expect_id("max")?;
                    self.expect("(")?;
                    let idx = self.expr()?;
                    self.expect(",")?;
                    self.expect_num("0.0")?;
                    self.expect(")")?;
                    self.expect(")")?;
                    self.expect("]")?;
                    // Без поля — ссылка на struct целиком (аргумент
                    // spot_factor/sg_point_shadow): pl_ref(E).
                    if !matches!(self.peek(), Some(Tok::P(x)) if x == ".") {
                        return Ok(Rhs::Call("pl_ref".into(), vec![idx]));
                    }
                    self.expect(".")?;
                    let Some(Tok::Id(field)) = self.peek().cloned() else {
                        return Err("ожидалось поле point_lights".into());
                    };
                    self.pos += 1;
                    let name = match field.as_str() {
                        "pos_radius" => {
                            self.expect(".")?;
                            let Some(Tok::Id(c)) = self.peek().cloned() else {
                                return Err("ожидалась компонента".into());
                            };
                            self.pos += 1;
                            match c.as_str() {
                                "xyz" => "pl_pos",
                                "w" => "pl_radius",
                                _ => return Err(format!("поле point_lights «{c}»")),
                            }
                        }
                        "color" => {
                            self.expect(".")?;
                            self.expect_id("rgb")?;
                            "pl_color"
                        }
                        "dir_kind" => {
                            self.expect(".")?;
                            let Some(Tok::Id(c)) = self.peek().cloned() else {
                                return Err("ожидалась компонента".into());
                            };
                            self.pos += 1;
                            match c.as_str() {
                                "xyz" => "pl_dir",
                                "w" => "pl_kind",
                                _ => return Err(format!("поле point_lights «{c}»")),
                            }
                        }
                        "cone" => {
                            self.expect(".")?;
                            self.expect_id("xy")?;
                            "pl_cone"
                        }
                        _ => return Err(format!("поле point_lights «{field}»")),
                    };
                    return Ok(Rhs::Call(name.into(), vec![idx]));
                }
                // Страница параметров: sg_params.data[i].x / .rgb
                if id == "sg_params" {
                    self.expect(".")?;
                    self.expect_id("data")?;
                    self.expect("[")?;
                    let Some(Tok::Num(n)) = self.peek().cloned() else {
                        return Err("ожидался индекс строки sg_params".into());
                    };
                    self.pos += 1;
                    // Константные строки (SG17a) не восстановимы: значения
                    // живут в uniform-странице, не в коде. Импортируй
                    // экспортный .wgsl — там константы литералами.
                    if n.parse::<usize>().is_ok_and(|r| r >= MAX_SG_PARAMS) {
                        return Err(format!(
                            "строка sg_params {n} — константа (SG17a): импортируй \
                             экспортный .wgsl («Экспорт в .wgsl»), там они литералами"
                        ));
                    }
                    // ParamArray (42f): динамический индекс — «слот +
                    // min(max(i32(выражение), 0), размер - 1)». Кламп —
                    // деталь кодогена (восстанавливается им же), размер
                    // массива едет в count параметра; разворачиваем в
                    // sg_param_arr(слот, выражение, размер).
                    if self.eat("+") {
                        self.expect_id("min")?;
                        self.expect("(")?;
                        self.expect_id("max")?;
                        self.expect("(")?;
                        self.expect_id("i32")?;
                        self.expect("(")?;
                        let idx = self.expr()?;
                        self.expect(")")?;
                        self.expect(",")?;
                        self.expect_num("0")?;
                        self.expect(")")?;
                        self.expect(",")?;
                        let Some(Tok::Num(cnt)) = self.peek().cloned() else {
                            return Err("ожидался размер массива ParamArray".into());
                        };
                        self.pos += 1;
                        let cnt: u32 = cnt
                            .parse()
                            .map_err(|_| "неканонический размер ParamArray".to_string())?;
                        self.expect("-")?;
                        self.expect_num("1")?;
                        self.expect(")")?;
                        self.expect("]")?;
                        self.expect(".")?;
                        self.expect_id("x")?;
                        return Ok(Rhs::Call(
                            "sg_param_arr".into(),
                            vec![Rhs::Lit(n), idx, Rhs::Lit(cnt.to_string())],
                        ));
                    }
                    self.expect("]")?;
                    self.expect(".")?;
                    let Some(Tok::Id(c)) = self.peek().cloned() else {
                        return Err("ожидалась компонента sg_params".into());
                    };
                    self.pos += 1;
                    return Ok(match c.as_str() {
                        "x" => Rhs::Call("sg_param_x".into(), vec![Rhs::Lit(n)]),
                        "xy" => Rhs::Call("sg_param_xy".into(), vec![Rhs::Lit(n)]),
                        "xyz" => Rhs::Call("sg_param_xyz".into(), vec![Rhs::Lit(n)]),
                        "rgb" => Rhs::Call("sg_param_rgb".into(), vec![Rhs::Lit(n)]),
                        _ => return Err(format!("компонента sg_params «{c}»")),
                    });
                }
                // Ссылка на let или булев литерал — иначе сырой путь.
                if let Some((n, p)) = parse_sg_ref(&id) {
                    return Ok(Rhs::Ref(n, p));
                }
                if id == "true" || id == "false" {
                    return Ok(Rhs::BoolLit(id == "true"));
                }
                Ok(Rhs::Raw(id))
            }
            other => Err(format!("неожиданный токен {other:?}")),
        }
    }
}

pub(crate) fn parse_rhs(s: &str) -> Result<Rhs, String> {
    let toks = lex(s)?;
    let mut p = P {
        toks: &toks,
        pos: 0,
    };
    let e = p.expr()?;
    if p.pos != toks.len() {
        return Err("лишний текст после выражения".into());
    }
    Ok(e)
}

// ─── Контекст разбора блока ──────────────────────────────────────────────

/// Тип значения: (булев?, ширина). Мини-реплика Codegen::out_type —
/// достаточно для сплатов/свизлов; промах ловится верификацией.
pub(crate) type Ty = (bool, u8);

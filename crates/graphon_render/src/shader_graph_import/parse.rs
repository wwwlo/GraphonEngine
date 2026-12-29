//! Ядро разбора блоков: BlockParse, PortVal, Matched, parse-helpers, shader_graph_layout (этап R4: механический вынос из shader_graph_import.rs без изменения логики).
use super::*;

/// Значение входного порта ноды.
#[derive(Clone, Debug)]
pub(crate) enum PortVal {
    Edge(u64, u32),
    ConstScalar(f32),
    ConstColor([f32; 3]),
    ConstVec2([f32; 2]),
    /// Именованная константа графа (SG23b): читается нодой NamedConst,
    /// значение живёт в ShaderGraph::consts.
    ConstNamed(String, SgParamType),
    /// Не подключён — регенерация возьмёт дефолт порта.
    Free,
    /// Не подключён, но выражение отличается от статического дефолта —
    /// переопределение ноды («Детали»), уезжает в SgNode.defaults.
    Override(String),
}

/// Результат узнавания одной строки-let.
pub(crate) struct Matched {
    pub(crate) kind: SgNodeKind,
    /// Значения ВСЕХ входов ноды (по порядку портов).
    pub(crate) in_ports: Vec<PortVal>,
    /// Какой выходной порт порождена эта строка.
    pub(crate) out_port: u32,
    /// Тип этого выхода.
    pub(crate) out_ty: Ty,
}

pub(crate) struct BlockParse {
    /// Типы уже разобранных выходов: (узел, порт) → тип.
    pub(crate) outs: BTreeMap<(u64, u32), Ty>,
    /// Алиасы (свёрнутый StaticSwitch): (id, порт) → цель.
    pub(crate) alias: BTreeMap<(u64, u32), (u64, u32)>,
    /// Число каналов разобранных циклов (SG25): id → N (prev-порт = N+1+k).
    pub(crate) loop_shapes: BTreeMap<u64, u32>,
    /// Ноды: id → (вид, входы).
    pub(crate) nodes: Vec<(u64, SgNodeKind, Vec<PortVal>)>,
    /// Слоты uniform-страницы параметров: индекс → нулевое значение.
    pub(crate) param_slots: BTreeMap<usize, SgParamValue>,
    /// Размеры массивов-параметров (42f): имя pNN → count. Размер в коде
    /// живёт литералом клампа (`n - 1`) — матчер ParamArray несёт его
    /// сюда, assemble ставит в count параметра.
    pub(crate) array_counts: BTreeMap<String, u8>,
    /// Хинты сэмплеров текстурных параметров (SG28): слот → пресет. Имя
    /// сэмпла в коде — пресет хинта (sampler_of_name) — assemble ставит
    /// его в SgParam.sampler, регенерация печатает то же имя.
    pub(crate) param_samplers: BTreeMap<usize, SgSamplerHint>,
    /// Финальные let'ы: rhs по порядку портов выхода.
    pub(crate) finals: Vec<Rhs>,
    /// Финальные apply-операторы vertex-стадии (SG18c): rhs по порядку
    /// пинов VertexOutput (position/normal/tangent).
    pub(crate) vertex_finals: Vec<Rhs>,
    /// Sidecar переопределённых дефолтов пинов: (узел, порт) → выражение.
    /// Применяется после разбора — sidecar авторитетнее словаря (литерал
    /// в коде неотличим от константы-ноды, комментарий однозначен).
    pub(crate) defaults_side: BTreeMap<(u64, String), String>,
    /// Определения функций блока (SG19): санитизированное имя → def.
    pub(crate) fn_defs: BTreeMap<String, FnDef>,
    /// Аргументы текущей функции (парсинг тела .gsf): имя → (узел, тип).
    pub(crate) fn_args: BTreeMap<String, (u64, String)>,
    /// Отложенные вызовы функций: let sg{ID}_c = sg_fn_x(…) — узел строится
    /// по первому чтению поля sg{ID}_c.{pin}.
    pub(crate) pending_calls: BTreeMap<u64, (String, Vec<Rhs>)>,
    /// Константы рукописного шейдера (SG19c): имя → значение (f32).
    pub(crate) consts: BTreeMap<String, f32>,
    /// Именованные константы графа (SG23b): имя → тип (значение — в
    /// ShaderGraph::consts, читается нодой NamedConst).
    pub(crate) named_consts: BTreeMap<String, SgParamType>,
    /// Локальные let-переменные рукописного кода: имя → синтетический id.
    pub(crate) locals: BTreeMap<String, u64>,
    /// Отложенные пробы экрана (SG52): узел → выражение луча —
    /// uv-строка кэширует, color-строка сверяет и завершает ноду.
    pub(crate) pending_probes: BTreeMap<u64, Rhs>,
    /// Планарное отражение (Этап 5): id ноды → число принятых строк
    /// прелюдии (p → 1, uv → 2, ok → 3); нода встаёт на строке sgN_0.
    pub(crate) pending_planar: BTreeMap<u64, u8>,
    /// Этап 9 доработки отражений: значение входа «Смещение» ноды
    /// «Планарное отражение», прочитанное из uv-строки (ребро/константа/
    /// дефолт) — встаёт в рёбра на финальной стадии эмиссии.
    pub(crate) pending_planar_offset: BTreeMap<u64, PortVal>,
    pub(crate) next_local: u64,
    pub(crate) line: usize,
}

impl BlockParse {
    pub(crate) fn new() -> Self {
        BlockParse {
            outs: BTreeMap::new(),
            alias: BTreeMap::new(),
            loop_shapes: BTreeMap::new(),
            nodes: Vec::new(),
            param_slots: BTreeMap::new(),
            array_counts: BTreeMap::new(),
            param_samplers: BTreeMap::new(),
            finals: Vec::new(),
            vertex_finals: Vec::new(),
            defaults_side: BTreeMap::new(),
            fn_defs: BTreeMap::new(),
            fn_args: BTreeMap::new(),
            pending_calls: BTreeMap::new(),
            consts: BTreeMap::new(),
            named_consts: BTreeMap::new(),
            locals: BTreeMap::new(),
            pending_probes: BTreeMap::new(),
            pending_planar: BTreeMap::new(),
            pending_planar_offset: BTreeMap::new(),
            next_local: 1,
            line: 0,
        }
    }

    pub(crate) fn err<T>(&self, text: impl Into<String>) -> Result<T, SgImportError> {
        Err(SgImportError::UnsupportedConstruct {
            line: self.line,
            text: text.into(),
        })
    }

    pub(crate) fn resolve(&self, n: u64, p: u32) -> (u64, u32) {
        let mut cur = (n, p);
        while let Some(&next) = self.alias.get(&cur) {
            cur = next;
        }
        cur
    }

    pub(crate) fn ty_of(&self, n: u64, p: u32) -> Ty {
        self.outs.get(&(n, p)).copied().unwrap_or((false, 1))
    }

    /// Ширина операнда-слота (сплат-обёртка и литерал → скаляр).
    pub(crate) fn slot_ty(&self, r: &Rhs) -> Ty {
        match r {
            Rhs::Ctor(name, args) if args.len() == 1 => (name.contains("bool"), 1),
            Rhs::Ref(n, p) => {
                let (n, p) = self.resolve(*n, *p);
                self.ty_of(n, p)
            }
            Rhs::Call(name, args) if name == "f32" && args.len() == 1 => match &args[0] {
                Rhs::Raw(s) if parse_loop_index(s).is_some() => (false, 1),
                Rhs::Ref(n, 1) => {
                    let (rn, _) = self.resolve(*n, 1);
                    self.ty_of(rn, 1)
                }
                _ => (false, 1),
            },
            Rhs::Lit(_) => (false, 1),
            Rhs::BoolLit(_) => (true, 1),
            Rhs::Raw(s) => {
                // prev/out цикла (SG25): те же слоты, что у их портов.
                if let Some((n, k)) = parse_loop_prev(s) {
                    if let Some(&accs) = self.loop_shapes.get(&n) {
                        return self.ty_of(n, accs + 1 + k);
                    }
                }
                if let Some((n, k)) = parse_loop_out(s) {
                    return self.ty_of(n, k);
                }
                match self.fn_args.get(s) {
                    Some((_, ty)) => pin_ty(ty),
                    None => (false, raw_width(s)),
                }
            }
            Rhs::Comp(_, c) => (false, c.len() as u8),
            Rhs::Ctor(name, _) => (
                name.contains("bool"),
                match name.as_str() {
                    "vec2f" | "vec2i" | "vec2<bool>" => 2,
                    "vec3f" | "vec3<bool>" => 3,
                    _ => 4,
                },
            ),
            _ => (false, 1),
        }
    }

    /// Привязка слота: совпадение с дефолтом порта → Free, ссылка → ребро,
    /// литерал → константа (сплат-обёртка снимается рекурсивно), прочее
    /// выражение → переопределение дефолта пина.
    pub(crate) fn bind_slot(
        &self,
        r: &Rhs,
        default: &str,
        is_bool: bool,
    ) -> Result<PortVal, SgImportError> {
        // Нормализация без пробелов и скобок: дефолты вида
        // «sg_albedo * object.params.z» приходят деревом с лишними скобками.
        let norm = |s: &str| s.replace(' ', "").replace('(', "").replace(')', "");
        if norm(&r.render()) == norm(default) {
            return Ok(PortVal::Free);
        }
        match r {
            Rhs::Ref(n, p) => {
                let (n, p) = self.resolve(*n, *p);
                Ok(PortVal::Edge(n, p))
            }
            // f32(sgX_i) — чтение индекса цикла (SG12): ребро на порт index
            // (SG25: порт N каналов).
            Rhs::Call(name, args) if name == "f32" && args.len() == 1 => {
                let target = match &args[0] {
                    Rhs::Raw(s) => parse_loop_index(s)
                        .and_then(|n| self.loop_shapes.get(&n).map(|&accs| (n, accs))),
                    Rhs::Ref(n, 1) => Some(self.resolve(*n, 1)),
                    _ => None,
                };
                match target {
                    Some((n, 1)) => Ok(PortVal::Edge(n, 1)),
                    Some((n, accs)) => Ok(PortVal::Edge(n, accs)),
                    _ => self.err(format!("f32(…) над «{}»", args[0].render())),
                }
            }
            Rhs::Ctor(_, args) if args.len() == 1 => self.bind_slot(&args[0], default, is_bool),
            Rhs::Lit(s) => {
                // Целые не-десятичные формы (гекс 0x7fffffff, суффиксы 5u/3i,
                // SG23c) — дословно: f32-парсинг их ломает.
                if s.starts_with("0x")
                    || s.starts_with("0X")
                    || s.ends_with('u')
                    || s.ends_with('i')
                {
                    return Ok(PortVal::Override(s.clone()));
                }
                let v: f32 = s.parse().map_err(|_| SgImportError::UnsupportedConstruct {
                    line: self.line,
                    text: format!("неканонический литерал «{s}»"),
                })?;
                if fmt_f32(v) != *s {
                    // Неканоническая форма (0.50, 1e-3) — переопределение
                    // дефолта: регенерация пишет его дословно.
                    return Ok(PortVal::Override(s.clone()));
                }
                Ok(PortVal::ConstScalar(v))
            }
            // vec2f(a, b) из литералов — константа-нода (SG15): внутри
            // бинарных выражений иначе типизируется скаляром и сплатится
            // дважды (vec2f(vec2f(...))) — round-trip расходится.
            Rhs::Ctor(name, args) if name == "vec2f" && args.len() == 2 => {
                let mut c = [0.0f32; 2];
                let mut all_lit = true;
                for (i, a) in args.iter().enumerate() {
                    let Rhs::Lit(t) = a else {
                        // Не-литералы (рукописный код, SG19c) — дословно в
                        // переопределение пина: узел Combine восстановит их
                        // только в редакторе, кодоген честно перепечатает.
                        all_lit = false;
                        break;
                    };
                    c[i] = t.parse().unwrap_or(0.0);
                    if fmt_f32(c[i]) != *t {
                        return self.err(format!("неканонический литерал «{t}»"));
                    }
                }
                if all_lit {
                    Ok(PortVal::ConstVec2(c))
                } else {
                    Ok(PortVal::Override(r.render()))
                }
            }
            Rhs::Ctor(name, args) if name == "vec3f" && args.len() == 3 => {
                let mut c = [0.0f32; 3];
                let mut all_lit = true;
                for (i, a) in args.iter().enumerate() {
                    let Rhs::Lit(t) = a else {
                        all_lit = false;
                        break;
                    };
                    c[i] = t.parse().unwrap_or(0.0);
                    if fmt_f32(c[i]) != *t {
                        return self.err(format!("неканонический литерал «{t}»"));
                    }
                }
                if all_lit {
                    Ok(PortVal::ConstColor(c))
                } else {
                    Ok(PortVal::Override(r.render()))
                }
            }
            // Аргумент функции (SG19, тело .gsf): ребро на FunctionInput.
            Rhs::Raw(s) if self.fn_args.contains_key(s) => Ok(PortVal::Edge(self.fn_args[s].0, 0)),
            // feedback-выход prev и out-канал N>1 цикла (SG25): рёбра на
            // соответствующие порты (порты см. loop_shapes).
            Rhs::Raw(s) if parse_loop_prev(s).is_some() => {
                let (n, k) = parse_loop_prev(s).unwrap();
                match self.loop_shapes.get(&n) {
                    Some(&accs) if k < accs => Ok(PortVal::Edge(n, accs + 1 + k)),
                    _ => self.err(format!("prev «{s}» вне цикла")),
                }
            }
            Rhs::Raw(s) if parse_loop_out(s).is_some() => {
                let (n, k) = parse_loop_out(s).unwrap();
                match self.loop_shapes.get(&n) {
                    Some(&accs) if k < accs => Ok(PortVal::Edge(n, k)),
                    _ => self.err(format!("out «{s}» вне цикла")),
                }
            }
            // Константа рукописного шейдера (SG19c): const NAME = lit.
            Rhs::Raw(s) if self.consts.contains_key(s) => Ok(PortVal::ConstScalar(self.consts[s])),
            // Именованная константа графа (SG23b): const NAME = vec3f(…) и
            // прочие не-f32 литералы — читается нодой NamedConst.
            Rhs::Raw(s) if self.named_consts.contains_key(s) => {
                Ok(PortVal::ConstNamed(s.clone(), self.named_consts[s]))
            }
            // Не ссылка, не литерал, не дефолт — выражение, которым нода
            // переопределила дефолт пина («Детали»): уезжает дословно.
            other => Ok(PortVal::Override(other.render())),
        }
    }

    /// Разбор блока: комментарий с именем, let'ы нод, блоки Loop, финальные
    /// let'ы (по именам шаблона). Возвращает имя графа из комментария.
    pub(crate) fn parse_block(
        &mut self,
        kind: SgKind,
        block: &str,
    ) -> Result<String, SgImportError> {
        let lines: Vec<&str> = block.lines().collect();
        let mut i = 0;
        let mut name = "импорт".to_string();
        if let Some(l) = lines.first() {
            // Имя из «Шейдер-граф «NAME»: N нод…» — регенерация сверяется
            // нормализацией, так что неточность имени не критична.
            if let (Some(a), Some(b)) = (l.find('«'), l.find("»: ")) {
                if a < b {
                    name = l[a + '«'.len_utf8()..b].to_string();
                }
            }
            i = 1;
        }
        let (_, final_names) = shader_graph::template_for(kind)
            .map_err(|reason| SgImportError::Inconsistent { reason })?;
        let mut final_idx = 0usize;
        let mut in_finals = false;
        while i < lines.len() {
            let t = lines[i].trim_start();
            self.line = i + 1;
            if t.is_empty() {
                i += 1;
                continue;
            }
            // Ветвление: var sg{id}_0: T; + if/else.
            if t.starts_with("var sg") && t.contains("_0: ") {
                i = self.parse_branch(&lines, i)?;
                continue;
            }
            if t.starts_with("var sg") && t.contains("_acc") && t.contains(" = ") {
                i = self.parse_loop(&lines, i)?;
                continue;
            }
            if let Some(rest) = t.strip_prefix("let ") {
                let Some((lhs, rhs_src)) = rest.split_once(" = ") else {
                    return self.err(t.to_string());
                };
                let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                    return self.err(t.to_string());
                };
                // Финальный let (sg_albedo и т.п.) — не sg{id}_{порт}.
                // Промежуточные let'ы планар-эмиссии (Этап 5: sgN_p/uv/ok)
                // тоже не финалы — их забирает parse_let до parse_sg_ref.
                if parse_sg_ref(lhs).is_none()
                    && !crate::shader_graph_import::planar_prelude_lhs(lhs)
                    && !(lhs.starts_with("sg")
                        && (lhs.ends_with("_view_ray") || lhs.ends_with("_hit") || lhs.ends_with("_sample_uv")))
                {
                    let want = final_names.get(final_idx).copied().unwrap_or("<лишний>");
                    if lhs != want {
                        return self.err(t.to_string());
                    }
                    let rhs =
                        parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
                            line: self.line,
                            text: format!("{rhs_src} — {e}"),
                        })?;
                    self.finals.push(rhs);
                    final_idx += 1;
                    in_finals = true;
                    i += 1;
                    continue;
                }
                if in_finals {
                    return self.err(t.to_string());
                }
                self.parse_let(lhs, rhs_src)?;
                i += 1;
                continue;
            }
            return self.err(t.to_string());
        }
        if final_idx != final_names.len() {
            return Err(SgImportError::Inconsistent {
                reason: format!("финальных let'ов {final_idx} из {}", final_names.len()),
            });
        }
        Ok(name)
    }

    /// Разбор vertex-блока (SG18c): let'ы нод (общий словарь с фрагментом —
    /// разделяемые ноды приходят в обоих блоках), блоки Loop и финальные
    /// apply-операторы `vs_pos = vs_pos + …` по порядку пинов VertexOutput.
    /// Шапка/сайдкар сняты вызывающим.
    pub(crate) fn parse_vertex_block(
        &mut self,
        block: &str,
        kind: SgKind,
    ) -> Result<(), SgImportError> {
        // Surface пишет три локала (vs_pos/vs_nrm/vs_tan), glass (SG52) —
        // два: у VsIn стекла нет tangent, кодоген не эмитит третий финал.
        let vars: &[&str] = if kind == SgKind::Glass {
            &["vs_pos", "vs_nrm"]
        } else {
            &["vs_pos", "vs_nrm", "vs_tan"]
        };
        let lines: Vec<&str> = block.lines().collect();
        let mut i = 0;
        if lines
            .first()
            .map_or(false, |l| l.trim_start().starts_with("//"))
        {
            i = 1; // шапка «// Шейдер-граф … — vertex-стадия …»
        }
        while i < lines.len() {
            let t = lines[i].trim_start();
            self.line = i + 1;
            if t.is_empty() {
                i += 1;
                continue;
            }
            // Ветвление: var sg{id}_0: T; + if/else.
            if t.starts_with("var sg") && t.contains("_0: ") {
                i = self.parse_branch(&lines, i)?;
                continue;
            }
            if t.starts_with("var sg") && t.contains("_acc") && t.contains(" = ") {
                i = self.parse_loop(&lines, i)?;
                continue;
            }
            if let Some(rest) = t.strip_prefix("let ") {
                let Some((lhs, rhs_src)) = rest.split_once(" = ") else {
                    return self.err(t.to_string());
                };
                let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                    return self.err(t.to_string());
                };
                self.parse_let(lhs, rhs_src)?;
                i += 1;
                continue;
            }
            // Финальный apply: vs_pos = vs_pos + X;
            let Some((lhs, rhs_src)) = t.split_once(" = ") else {
                return self.err(t.to_string());
            };
            let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                return self.err(t.to_string());
            };
            let Some(idx) = vars.iter().position(|v| *v == lhs) else {
                return self.err(t.to_string());
            };
            if idx != self.vertex_finals.len() {
                return self.err(format!("{t} — apply-операторы не по порядку пинов"));
            }
            let Some(expr) = rhs_src.strip_prefix(&format!("{lhs} + ")) else {
                return self.err(t.to_string());
            };
            let rhs = parse_rhs(expr).map_err(|e| SgImportError::UnsupportedConstruct {
                line: self.line,
                text: format!("{expr} — {e}"),
            })?;
            self.vertex_finals.push(rhs);
            i += 1;
        }
        if self.vertex_finals.len() != vars.len() {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "vertex-финалов {} из {}",
                    self.vertex_finals.len(),
                    vars.len()
                ),
            });
        }
        Ok(())
    }

    /// Извлечение ВЛОЖЕННЫХ вызовов функций (SG19c): `a * triplanar(…)` —
    /// вызов становится собственным узлом, в дереве остаётся ссылка.
    /// Вызов верхнего уровня не трогается — его разбирает match_let с id lhs.
    /// Битовые/остатковые подвыражения (SG23c) — в отдельные ноды: словарь
    /// match_let узнаёт только верхнеуровневый бином, вложенные биномы
    /// bind_slot связал бы дословной строкой без рёбер.
    pub(crate) fn extract_bit_ops(&mut self, r: &mut Rhs) -> Result<(), SgImportError> {
        match r {
            Rhs::Bin(op, a, b) => {
                self.extract_bit_ops(a)?;
                self.extract_bit_ops(b)?;
                let kind = match op.as_str() {
                    "%" => SgNodeKind::Rem,
                    "&" => SgNodeKind::BitAnd,
                    "|" => SgNodeKind::BitOr,
                    "^" => SgNodeKind::BitXor,
                    "<<" => SgNodeKind::ShiftLeft,
                    ">>" => SgNodeKind::ShiftRight,
                    _ => return Ok(()),
                };
                let pa = self.bind_slot(a, "0.0", false)?;
                let pb = self.bind_slot(b, "0.0", false)?;
                let id = self.next_local;
                self.next_local += 1;
                self.outs.insert((id, 0), (false, 1));
                self.nodes.push((id, kind, vec![pa, pb]));
                *r = Rhs::Ref(id, 0);
                Ok(())
            }
            Rhs::BNot(x) => {
                self.extract_bit_ops(x)?;
                let px = self.bind_slot(x, "0.0", false)?;
                let id = self.next_local;
                self.next_local += 1;
                self.outs.insert((id, 0), (false, 1));
                self.nodes.push((id, SgNodeKind::BitwiseNot, vec![px]));
                *r = Rhs::Ref(id, 0);
                Ok(())
            }
            Rhs::Call(_, args) | Rhs::Ctor(_, args) => {
                for a in args.iter_mut() {
                    self.extract_bit_ops(a)?;
                }
                Ok(())
            }
            Rhs::Comp(e, _) => self.extract_bit_ops(e),
            Rhs::Not(_) | Rhs::Lit(_) | Rhs::BoolLit(_) | Rhs::Raw(_) | Rhs::Ref(..) => Ok(()),
        }
    }

    pub(crate) fn extract_calls(&mut self, r: &mut Rhs) -> Result<(), SgImportError> {
        self.extract_calls_inner(r, false, false)
    }

    /// `top` — верхний вызов не трогается (его строит match_let с id lhs);
    /// `wrapper` — мы внутри служебной обёртки кодогена (u32(max(…)),
    /// textureLoad-формы): математику там извлекать нельзя — формы точные.
    pub(crate) fn extract_calls_inner(
        &mut self,
        r: &mut Rhs,
        top: bool,
        wrapper: bool,
    ) -> Result<(), SgImportError> {
        match r {
            Rhs::Call(name, args) => {
                let inner_wrapper = wrapper
                    || matches!(
                        name.as_str(),
                        "u32"
                            | "i32"
                            | "f32"
                            | "textureLoad"
                            | "textureSample"
                            | "textureSampleLevel"
                            // Дефолтный view = normalize(camera-world) —
                            // часть точной формы reflection-ноды, не отдельная
                            // ViewDirection-нода при round-trip.
                            | "sg_sample_reflection_probe"
                    );
                for a in args.iter_mut() {
                    self.extract_calls_inner(a, false, inner_wrapper)?;
                }
                if top || wrapper {
                    return Ok(());
                }
                if self.fn_defs.contains_key(name) {
                    let m = self.fn_call_matched(name, args, 0, None)?;
                    let id = self.next_local;
                    self.next_local += 1;
                    self.outs.insert((id, m.out_port), m.out_ty);
                    self.nodes.push((id, m.kind, m.in_ports));
                    *r = Rhs::Ref(id, m.out_port);
                } else if codegen_fn_arity(name) == Some(args.len()) {
                    // Математическая нода кодогена — match_let строит её сам.
                    let m = match_let(self, r)?;
                    let id = self.next_local;
                    self.next_local += 1;
                    self.outs.insert((id, m.out_port), m.out_ty);
                    self.nodes.push((id, m.kind, m.in_ports));
                    *r = Rhs::Ref(id, m.out_port);
                }
                Ok(())
            }
            Rhs::Ctor(_, args) => {
                for a in args.iter_mut() {
                    self.extract_calls_inner(a, false, wrapper)?;
                }
                Ok(())
            }
            Rhs::Bin(_, a, b) => {
                self.extract_calls_inner(a, false, wrapper)?;
                self.extract_calls_inner(b, false, wrapper)
            }
            Rhs::Not(x) => self.extract_calls_inner(x, false, wrapper),
            Rhs::Comp(e, _) => self.extract_calls_inner(e, false, wrapper),
            _ => Ok(()),
        }
    }

    /// Подстановка локальных let-переменных (SG19c): Raw/Comp-цепочки с
    /// головой-локалом → ссылка на синтетический узел.
    pub(crate) fn resolve_locals(&self, r: &Rhs) -> Rhs {
        match r {
            Rhs::Raw(name) => {
                if let Some(id) = self.locals.get(name) {
                    Rhs::Ref(*id, 0)
                } else if let Some(v) = self.consts.get(name) {
                    // Константа рукописного шейдера → литерал (в override
                    // выражениях иначе останется неизвестный идентификатор).
                    Rhs::Lit(crate::shader_graph::fmt_f32_public(*v))
                } else {
                    r.clone()
                }
            }
            Rhs::Comp(e, c) => {
                let head = self.resolve_locals(e);
                Rhs::Comp(Box::new(head), c.clone())
            }
            Rhs::Call(name, args) => Rhs::Call(
                name.clone(),
                args.iter().map(|a| self.resolve_locals(a)).collect(),
            ),
            Rhs::Bin(op, a, b) => Rhs::Bin(
                op.clone(),
                Box::new(self.resolve_locals(a)),
                Box::new(self.resolve_locals(b)),
            ),
            Rhs::Not(x) => Rhs::Not(Box::new(self.resolve_locals(x))),
            Rhs::Ctor(name, args) => Rhs::Ctor(
                name.clone(),
                args.iter().map(|a| self.resolve_locals(a)).collect(),
            ),
            _ => r.clone(),
        }
    }

    /// let sg{id}_{порт} = rhs; — мерж нод с несколькими выходами по id.
    pub(crate) fn parse_let(&mut self, lhs: &str, rhs_src: &str) -> Result<(), SgImportError> {
        // A ScreenProbe's current WGSL emitter produces a view-space ray
        // and a hit before its two output ports. These belong to one graph
        // node and must not be interpreted as handwritten helper nodes.
        if let Some(id) = lhs
            .strip_prefix("sg")
            .and_then(|s| s.strip_suffix("_view_ray"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            let ray = parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
                line: self.line,
                text: format!("{rhs_src} — {e}"),
            })?;
            if self.pending_probes.insert(id, ray).is_some() {
                return self.err(format!("duplicate ScreenProbe view ray for node {id}"));
            }
            return Ok(());
        }
        if let Some(id) = lhs
            .strip_prefix("sg")
            .and_then(|s| s.strip_suffix("_hit"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            if !self.pending_probes.contains_key(&id)
                || rhs_src != format!("screen_probe(p_view, sg{id}_view_ray)")
            {
                return self.err(format!("invalid ScreenProbe hit for node {id}: {rhs_src}"));
            }
            return Ok(());
        }
        if let Some(id) = lhs
            .strip_prefix("sg")
            .and_then(|s| s.strip_suffix("_sample_uv"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            if !self.pending_probes.contains_key(&id)
                || rhs_src != format!("select(refracted_background_uv(p_view, sg{id}_view_ray), sg{id}_hit, sg{id}_hit.x >= 0.0)")
            {
                return self.err(format!("invalid ScreenProbe sample UV for node {id}: {rhs_src}"));
            }
            return Ok(());
        }
        // The raw ray hit is distinct from port 1, which may contain a
        // substituted background UV. The diagnostic outputs belong to the
        // same ScreenProbe and must survive the round trip as ports 2/3.
        if let Some((id, port)) = parse_sg_ref(lhs) {
            if self.pending_probes.contains_key(&id) && matches!(port, 2 | 3) {
                let expected = if port == 2 {
                    format!("glass_probe_hit(sg{id}_hit)")
                } else {
                    format!("glass_probe_distance(sg{id}_hit, p_view)")
                };
                if rhs_src != expected
                    || !self.nodes.iter().any(|(node_id, kind, _)| {
                        *node_id == id && matches!(kind, SgNodeKind::ScreenProbe { .. })
                    })
                {
                    return self.err(format!("invalid ScreenProbe diagnostic {lhs}: {rhs_src}"));
                }
                self.outs.insert((id, port), (false, 1));
                return Ok(());
            }
        }
        // Temp-вызов функции (SG19): `let sg{ID}_c = sg_fn_x(args);` —
        // запоминается, узел строится первым чтением `sg{ID}_c.{pin}`.
        if lhs.starts_with("sg") && lhs.ends_with("_c") {
            if let Ok(id) = lhs[2..lhs.len() - 2].parse::<u64>() {
                let rhs = parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
                    line: self.line,
                    text: format!("{rhs_src} — {e}"),
                })?;
                match rhs {
                    Rhs::Call(name, args) if name.starts_with("sg_fn_") => {
                        self.pending_calls
                            .insert(id, (name["sg_fn_".len()..].to_string(), args));
                        return Ok(());
                    }
                    other => return self.err(other.render()),
                }
            }
        }
        // Голое имя let (рукописный код, SG19c) → синтетический sg-узел.
        // RHS сперва (SG23): переприсваивание `let x = x + e` должно
        // прочитать СТАРУЮ привязку (SSA-цепочка), а не саму себя.
        // Convert the emitted background-UV fallback to the historical
        // screen_probe expression that match_probe_let recognizes. Validate
        // the complete shape and mode before collapsing the helper steps.
        let ray = lhs
            .strip_prefix("sg")
            .and_then(|s| s.strip_suffix("_1"))
            .and_then(|s| s.parse::<u64>().ok())
            .and_then(|id| self.pending_probes.get(&id).cloned().map(|ray| (id, ray)));
        let recovered_probe = if let Some((id, ray)) = ray {
            let refract = rhs_src == format!(
                "select(refracted_background_uv(p_view, sg{id}_view_ray), sg{id}_hit, sg{id}_hit.x >= 0.0)"
            ) || rhs_src == format!(
                "select(sg{id}_sample_uv, glass_safe_scene_uv(sg{id}_sample_uv, in.pos), glass_uv_valid(sg{id}_sample_uv))"
            );
            let reflect = rhs_src == format!("sg{id}_hit");
            if !refract && !reflect {
                return self.err(format!("invalid ScreenProbe UV for node {id}: {rhs_src}"));
            }
            if refract != (ray.render().contains("dielectric_refract(") || ray.render().contains("glass_refract(")) {
                return self.err(format!(
                    "ScreenProbe ray and UV mode disagree for node {id}"
                ));
            }
            Some(Rhs::Call(
                "screen_probe".to_string(),
                vec![Rhs::Raw("p_view".to_string()), ray],
            ))
        } else {
            None
        };
        let rhs_raw = if let Some(probe) = recovered_probe {
            probe
        } else {
            parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
                line: self.line,
                text: format!("{rhs_src} — {e}"),
            })?
        };
        let mut rhs = self.resolve_locals(&rhs_raw);
        // Планарное отражение (Этап 5 плана отражений): 4-строчная эмиссия
        // ноды; промежуточные let'ы (sgN_p/uv/ok) — не sg-ссылки, матчим
        // ДО lhs_eff/parse_sg_ref (нода встаёт на финальной строке sgN_0).
        if crate::shader_graph_import::match_planar_let(self, lhs, &rhs)? {
            return Ok(());
        }
        let lhs_eff = if parse_sg_ref(lhs).is_none() {
            let id = self.next_local;
            self.next_local += 1;
            self.locals.insert(lhs.to_string(), id);
            format!("sg{id}_0")
        } else {
            lhs.to_string()
        };
        let (id, port) = parse_sg_ref(&lhs_eff).ok_or(SgImportError::Inconsistent {
            reason: format!("lhs «{lhs_eff}»"),
        })?;
        // Проба экрана (SG52): эмиссия содержит normalize/reflect, которые
        // extract_calls_inner разобрал бы на отдельные ноды — матчим ДО
        // извлечения, по сырому дереву (обе строки пробы).
        if let Some(m) = crate::shader_graph_import::match_probe_let(self, &rhs)? {
            self.outs.insert((id, m.out_port), m.out_ty);
            if let Some(node) = self.nodes.iter_mut().find(|(nid, _, _)| *nid == id) {
                if std::mem::discriminant(&node.1) != std::mem::discriminant(&m.kind) {
                    return Err(SgImportError::Inconsistent {
                        reason: format!("узел {id} уже разобран другим видом: old={:?}; new={:?}; expression={}", node.1, m.kind, rhs.render()),
                    });
                }
            } else {
                self.nodes.push((id, m.kind, m.in_ports));
            }
            return Ok(());
        }
        if let Some(m) = crate::shader_graph_import::match_depth_fade(self, &rhs)? {
            self.outs.insert((id, m.out_port), m.out_ty);
            self.nodes.push((id, m.kind, m.in_ports));
            return Ok(());
        }
        // Вложенные вызовы — отдельные узлы; верхнеуровневый остаётся
        // match_let'у (там id lhs и мерж много-выходных).
        let top_is_fn = matches!(&rhs, Rhs::Call(n, _) if self.fn_defs.contains_key(n) || codegen_fn_arity(n).is_some());
        self.extract_calls_inner(&mut rhs, top_is_fn, false)?;
        self.extract_bit_ops(&mut rhs)?;
        // Чтение поля temp-вызова: `let sg{ID}_{i} = sg{ID}_c.{pin};` (SG19).
        if let Rhs::Raw(s) = &rhs {
            if let Some((head, field)) = s.split_once('.') {
                if head.starts_with("sg") && head.ends_with("_c") {
                    if let Ok(cid) = head[2..head.len() - 2].parse::<u64>() {
                        if let Some((fname, args)) = self.pending_calls.get(&cid).cloned() {
                            let m = self.fn_call_matched(&fname, &args, port, Some(field))?;
                            self.outs.insert((id, m.out_port), m.out_ty);
                            if let Some(node) = self.nodes.iter_mut().find(|(nid, _, _)| *nid == id)
                            {
                                if std::mem::discriminant(&node.1)
                                    != std::mem::discriminant(&m.kind)
                                {
                                    return Err(SgImportError::Inconsistent {
                                        reason: format!("узел {id} уже разобран другим видом: old={:?}; new={:?}; expression={}", node.1, m.kind, rhs.render()),
                                    });
                                }
                            } else {
                                self.nodes.push((id, m.kind, m.in_ports));
                            }
                            return Ok(());
                        }
                    }
                }
            }
        }
        // Ссылка целиком — алиас свёрнутого StaticSwitch: узел не создаётся.
        if let Rhs::Ref(n, p) = &rhs {
            let target = self.resolve(*n, *p);
            let ty = self.ty_of(target.0, target.1);
            self.alias.insert((id, port), target);
            self.outs.insert((id, port), ty);
            return Ok(());
        }
        let m = match_let(self, &rhs)?;
        self.outs.insert((id, m.out_port), m.out_ty);
        match &m.kind {
            SgNodeKind::ParamScalar { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Scalar(0.0));
            }
            SgNodeKind::ParamVec2 { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Vec2([0.0; 2]));
            }
            SgNodeKind::ParamVec3 { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Vec3([0.0; 3]));
            }
            SgNodeKind::ParamColor { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Color([0.0; 4]));
            }
            SgNodeKind::ParamTexture { name, .. } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots
                    .insert(slot, SgParamValue::Texture(Default::default()));
            }
            SgNodeKind::ParamArray { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Scalar(0.0));
            }
            _ => {}
        }
        if let Some(node) = self.nodes.iter_mut().find(|(nid, _, _)| *nid == id) {
            // Уже есть (второй выход той же ноды): вид обязан совпасть.
            if std::mem::discriminant(&node.1) != std::mem::discriminant(&m.kind) {
                return Err(SgImportError::Inconsistent {
                    reason: format!(
                        "узел {id} уже разобран другим видом: old={:?}; new={:?}; expression={}",
                        node.1,
                        m.kind,
                        rhs.render()
                    ),
                });
            }
        } else {
            self.nodes.push((id, m.kind, m.in_ports));
        }
        Ok(())
    }

    /// Нода вызова функции (SG19): снапшот пинов из определения, входы —
    /// bind_slot аргументов. Для чтения поля (`sg{ID}_c.{pin}`) `field`
    /// задаёт ожидаемый выход; для прямого вызова — None (единственный).
    pub(crate) fn fn_call_matched(
        &self,
        base: &str,
        args: &[Rhs],
        out_port: u32,
        field: Option<&str>,
    ) -> Result<Matched, SgImportError> {
        let def = self.fn_defs.get(base).ok_or(SgImportError::Inconsistent {
            reason: format!("функция «{base}» не найдена среди определений"),
        })?;
        let hidden_params6w = args.len() == def.params.len() + 1
            && args.last().is_some_and(|a| {
                raw_is(a, "object.params6.w")
                    || raw_is(a, crate::shader_graph::SG_FN_OBJECT_PARAMS6W)
            });
        let args = if hidden_params6w {
            &args[..def.params.len()]
        } else {
            args
        };
        if args.len() != def.params.len() {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "функция «{base}»: аргументов {}, в вызове {}",
                    def.params.len(),
                    args.len()
                ),
            });
        }
        let mut in_ports = Vec::new();
        for (a, (_, pty)) in args.iter().zip(&def.params) {
            let is_bool = pty.contains("bool");
            in_ports.push(self.bind_slot(a, "", is_bool)?);
        }
        let kind = SgNodeKind::FunctionCall {
            name: base.to_string(),
            uid: 0,
            path: format!("fn:{base}"),
            args: def.params.iter().map(|(n, t)| fn_pin(n, t)).collect(),
            rets: def.rets.clone(),
        };
        let (out_port, out_ty) = match field {
            Some(f) => {
                let idx = def.rets.iter().position(|p| p.name == f).ok_or(
                    SgImportError::Inconsistent {
                        reason: format!("функция «{base}»: нет выхода «{f}»"),
                    },
                )?;
                (idx as u32, pin_ty(&def.rets[idx].ty))
            }
            None => (out_port, pin_ty(&def.rets[0].ty)),
        };
        Ok(Matched {
            kind,
            in_ports,
            out_port,
            out_ty,
        })
    }

    /// Тело функции .gsf (SG19): let/var-строки, без финалов шаблона
    /// (return'ы вынул extract_fn_defs).
    pub(crate) fn parse_fn_body(&mut self, def: &FnDef) -> Result<(), SgImportError> {
        // Аргументы — id 1..=N; извлечённые вызовы — от 1_000_000, чтобы не
        // пересечься с реальными sg-id тела (они появляются позже в тексте).
        self.next_local = def.params.len() as u64 + 1;
        self.next_local = self.next_local.max(1_000_000);
        let (clean, side) = crate::shader_graph_import::extract_defaults_sidecar(&def.body);
        for (k, v) in side {
            self.defaults_side.insert(k, v);
        }
        let lines: Vec<&str> = clean.lines().collect();
        let mut i = 0;
        while i < lines.len() {
            let t = lines[i].trim_start();
            self.line = i + 1;
            if t.is_empty() || t.starts_with("//") {
                i += 1;
                continue;
            }
            // Ветвление: var sg{id}_0: T; + if/else.
            if t.starts_with("var sg") && t.contains("_0: ") {
                i = self.parse_branch(&lines, i)?;
                continue;
            }
            if t.starts_with("var sg") && t.contains("_acc") && t.contains(" = ") {
                i = self.parse_loop(&lines, i)?;
                continue;
            }
            if let Some(rest) = t.strip_prefix("let ") {
                let Some((lhs, rhs_src)) = rest.split_once(" = ") else {
                    return self.err(t.to_string());
                };
                let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                    return self.err(t.to_string());
                };
                self.parse_let(lhs, rhs_src)?;
                i += 1;
                continue;
            }
            return self.err(t.to_string());
        }
        // return'ы (вынуты extract_fn_defs) — финалы функции.
        for e in &def.rets_expr {
            let rhs = parse_rhs(e).map_err(|err| SgImportError::UnsupportedConstruct {
                line: self.line,
                text: format!("{e} — {err}"),
            })?;
            let mut rr = self.resolve_locals(&rhs);
            self.extract_calls(&mut rr)?;
            self.extract_bit_ops(&mut rr)?;
            self.finals.push(rr);
        }
        Ok(())
    }

    /// Сборка графа-функции .gsf (SG19): как [`Self::assemble`], но выход —
    /// нода FunctionOutput с пинами определения, финалы — return'ы.
    pub(crate) fn assemble_function(&mut self, def: &FnDef) -> Result<ShaderGraph, SgImportError> {
        let mut nodes = std::mem::take(&mut self.nodes);
        let output_id = nodes.iter().map(|(id, _, _)| *id).max().unwrap_or(0) + 1;
        // Sidecar приоритетен (как в assemble).
        for (id, kind, ports) in nodes.iter_mut() {
            for (pi, port) in kind.inputs().iter().enumerate() {
                if let Some(expr) = self.defaults_side.get(&(*id, port.name.to_string())) {
                    ports[pi] = PortVal::Override(expr.clone());
                }
            }
        }
        if self.finals.len() != def.rets_expr.len() || self.finals.is_empty() {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "функция «{}»: return'ов {}, ждётся {}",
                    def.name,
                    self.finals.len(),
                    def.rets_expr.len()
                ),
            });
        }
        let mut out_vals: Vec<PortVal> = Vec::new();
        for (i, rhs) in self.finals.iter().enumerate() {
            let pin = &def.rets[i];
            let ty = pin.sg_type();
            out_vals.push(self.bind_slot(
                rhs,
                &crate::shader_graph::zero_expr(ty),
                ty.is_bool(),
            )?);
        }
        nodes.push((
            output_id,
            SgNodeKind::FunctionOutput {
                outputs: def.rets.clone(),
            },
            out_vals,
        ));
        // Константы-ноды под инлайн-литералы + рёбра (общий хвост assemble).
        let mut edges: Vec<SgEdge> = Vec::new();
        let mut next_id = output_id + 1;
        let mut consts: Vec<(u64, SgNodeKind, Vec<PortVal>)> = Vec::new();
        let mut node_defaults: BTreeMap<u64, BTreeMap<String, String>> = BTreeMap::new();
        for (id, kind, ports) in nodes.iter_mut() {
            for (pi, pv) in ports.iter_mut().enumerate() {
                let (ckind, val): (SgNodeKind, u32) = match &*pv {
                    PortVal::Edge(n, p) => {
                        edges.push(SgEdge {
                            from_node: *n,
                            from_port: *p,
                            to_node: *id,
                            to_port: pi as u32,
                        });
                        continue;
                    }
                    PortVal::ConstScalar(v) => (SgNodeKind::ConstantScalar { value: *v }, 0),
                    PortVal::ConstNamed(name, ty) => (
                        SgNodeKind::NamedConst {
                            name: name.clone(),
                            ty: *ty,
                        },
                        0,
                    ),
                    PortVal::ConstColor(c) => (SgNodeKind::ConstantColor { value: *c }, 0),
                    PortVal::ConstVec2(c) => (SgNodeKind::ConstantVec2 { value: *c }, 0),
                    PortVal::Override(expr) => {
                        if let Some(port) = kind.inputs().get(pi) {
                            node_defaults
                                .entry(*id)
                                .or_default()
                                .insert(port.name.to_string(), expr.clone());
                        }
                        continue;
                    }
                    PortVal::Free => continue,
                };
                let cid = next_id;
                next_id += 1;
                consts.push((cid, ckind, Vec::new()));
                edges.push(SgEdge {
                    from_node: cid,
                    from_port: val,
                    to_node: *id,
                    to_port: pi as u32,
                });
                *pv = PortVal::Edge(cid, 0);
            }
        }
        nodes.extend(consts);
        let mut g = ShaderGraph {
            version: crate::shader_graph::SG_VERSION,
            kind: SgKind::Function,
            name: String::new(),
            params: Vec::new(),
            consts: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            nodes: nodes
                .into_iter()
                .map(|(id, kind, _ports)| crate::shader_graph::SgNode {
                    id,
                    pos: [40.0, 40.0],
                    kind,
                    defaults: node_defaults.remove(&id).unwrap_or_default(),
                    collapsed: false,
                    preview_hidden: None,
                })
                .collect(),
            edges,
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        };
        layout(&mut g);
        Ok(g)
    }

    /// Ветвление (if/else), эмитированное кодогеном:
    /// `var sg{id}_0: T;` + `if (cond) { …; sg{id}_0 = then; } else
    /// { …; sg{id}_0 = else; }`. Возвращает индекс строки после `}`.
    pub(crate) fn parse_branch(
        &mut self,
        lines: &[&str],
        start: usize,
    ) -> Result<usize, SgImportError> {
        let t = lines[start].trim_start();
        let Some(rest) = t.strip_prefix("var sg") else {
            return self.err(t.to_string());
        };
        let Some((id_str, tail)) = rest.split_once("_0: ") else {
            return self.err(t.to_string());
        };
        let id: u64 = id_str.parse().map_err(|_| SgImportError::Inconsistent {
            reason: format!("var «{t}»"),
        })?;
        let Some(ty_name) = tail.strip_suffix(';') else {
            return self.err(t.to_string());
        };
        // Условие.
        let if_line = lines.get(start + 1).ok_or(SgImportError::Inconsistent {
            reason: "обрыв ветвления: нет if".into(),
        })?;
        let if_line = if_line.trim_start();
        self.line = start + 2;
        let Some(cond_src) = if_line
            .strip_prefix("if (")
            .and_then(|s| s.strip_suffix(") {"))
        else {
            return self.err(if_line.to_string());
        };
        let cond_rhs = parse_rhs(cond_src).map_err(|e| SgImportError::UnsupportedConstruct {
            line: self.line,
            text: format!("{cond_src} — {e}"),
        })?;
        // then-ветка.
        let (then_rhs, after_then) = self.parse_branch_arm(lines, start + 2, id)?;
        let Some(else_line) = lines.get(after_then) else {
            return Err(SgImportError::Inconsistent {
                reason: "обрыв ветвления: нет else".into(),
            });
        };
        if else_line.trim() != "} else {" {
            self.line = after_then + 1;
            return self.err(else_line.to_string());
        }
        // else-ветка.
        let (else_rhs, after_else) = self.parse_branch_arm(lines, after_then + 1, id)?;
        let Some(close) = lines.get(after_else) else {
            return Err(SgImportError::Inconsistent {
                reason: "обрыв ветвления: нет закрывающей }".into(),
            });
        };
        if close.trim() != "}" {
            self.line = after_else + 1;
            return self.err(close.to_string());
        }
        // Ширина выхода — доминанта then/else; сверяем с объявленным типом.
        // Коэрсию vecNf(x, 0.0…) кодогена снимаем: ширина берётся у
        // источника, регенерация соберёт ту же обёртку.
        let then_rhs = unwrap_vec_coerce(then_rhs);
        let else_rhs = unwrap_vec_coerce(else_rhs);
        let (then_bool, then_w) = self.slot_ty(&then_rhs);
        let (else_bool, else_w) = self.slot_ty(&else_rhs);
        if then_bool || else_bool {
            return Err(SgImportError::Inconsistent {
                reason: "ветвление с булевой веткой не выражается: ветки — float".into(),
            });
        }
        let width = then_w.max(else_w);
        self.outs.insert((id, 0), (false, width));
        let declared = ty_name
            .strip_prefix("vec")
            .and_then(|s| s.chars().next())
            .and_then(|c| c.to_digit(10))
            .map(|d| d as u8);
        let want = match declared {
            Some(d) => d,
            None if ty_name == "f32" => 1,
            _ => width,
        };
        if want != width {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "ветвление {id}: объявлен {ty_name}, доминанта веток — ширина {width}"
                ),
            });
        }
        let cond = self.bind_slot(&cond_rhs, "false", true)?;
        let then_port = self.bind_slot(&then_rhs, "0.0", false)?;
        let else_port = self.bind_slot(&else_rhs, "0.0", false)?;
        self.nodes
            .push((id, SgNodeKind::Branch, vec![cond, then_port, else_port]));
        Ok(after_else + 1)
    }

    /// Строки одной ветки: let'ы нод, вложенные циклы и ветвления, финальное
    /// присваивание `sg{id}_0 = …;`.
    fn parse_branch_arm(
        &mut self,
        lines: &[&str],
        mut i: usize,
        id: u64,
    ) -> Result<(Rhs, usize), SgImportError> {
        loop {
            let Some(l) = lines.get(i) else {
                return Err(SgImportError::Inconsistent {
                    reason: "обрыв ветки".into(),
                });
            };
            let t = l.trim_start();
            self.line = i + 1;
            if t.is_empty() || t.starts_with("//") {
                i += 1;
                continue;
            }
            if t.starts_with("var sg") && t.contains("_acc") && t.contains(" = ") {
                i = self.parse_loop(lines, i)?;
                continue;
            }
            if t.starts_with("var sg") && t.contains("_0: ") {
                i = self.parse_branch(lines, i)?;
                continue;
            }
            if let Some(rest) = t.strip_prefix("let ") {
                let Some((lhs, rhs_src)) = rest.split_once(" = ") else {
                    return self.err(t.to_string());
                };
                let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                    return self.err(t.to_string());
                };
                self.parse_let(lhs, rhs_src)?;
                i += 1;
                continue;
            }
            if let Some(rhs_src) = t
                .strip_prefix(&format!("sg{id}_0 = "))
                .and_then(|s| s.strip_suffix(';'))
            {
                let rhs = parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
                    line: self.line,
                    text: format!("{rhs_src} — {e}"),
                })?;
                return Ok((rhs, i + 1));
            }
            return self.err(t.to_string());
        }
    }

    /// Блок цикла (SG12; каналы/prev/cont — SG25). Возвращает индекс строки
    /// ПОСЛЕ закрывающих let'ов.
    pub(crate) fn parse_loop(
        &mut self,
        lines: &[&str],
        start: usize,
    ) -> Result<usize, SgImportError> {
        // var sg{id}_acc = INIT; (N=1) — либо серия var sg{id}_acc{k} = INIT;
        // (SG25: k = 0..N-1), за которой следует for-строка.
        let t = lines[start].trim_start();
        let Some((lhs, init_src)) = t.split_once(" = ") else {
            return self.err(t.to_string());
        };
        let Some(init_src) = init_src.strip_suffix(';') else {
            return self.err(t.to_string());
        };
        let Some(acc_rest) = lhs.strip_prefix("var sg") else {
            return self.err(t.to_string());
        };
        let Some((id_str, k_str)) = acc_rest.split_once("_acc") else {
            return self.err(t.to_string());
        };
        let id: u64 = id_str.parse().map_err(|_| SgImportError::Inconsistent {
            reason: format!("var «{lhs}»"),
        })?;
        // Канал 0: без суффикса (N=1, легаси) либо «acc0» (N>1).
        let multi = !k_str.is_empty();
        if multi && k_str != "0" {
            return Err(SgImportError::Inconsistent {
                reason: format!("var «{lhs}»"),
            });
        }
        let init_rhs = parse_rhs(init_src).map_err(|e| SgImportError::UnsupportedConstruct {
            line: self.line,
            text: format!("{init_src} — {e}"),
        })?;
        // Каналы N>1: строки var sg{id}_acc{k} = INIT; до for-строки.
        let mut inits: Vec<Rhs> = vec![init_rhs];
        let mut i = start + 1;
        if multi {
            loop {
                let Some(l) = lines.get(i) else {
                    return Err(SgImportError::Inconsistent {
                        reason: "обрыв каналов цикла".into(),
                    });
                };
                let lt = l.trim_start();
                if lt.starts_with("for (var sg") {
                    break;
                }
                let Some((lhs_k, init_k)) = lt.split_once(" = ") else {
                    return self.err(lt.to_string());
                };
                let Some(init_k) = init_k.strip_suffix(';') else {
                    return self.err(lt.to_string());
                };
                if lhs_k != format!("var sg{id}_acc{}", inits.len()) {
                    return self.err(lt.to_string());
                }
                inits.push(
                    parse_rhs(init_k).map_err(|e| SgImportError::UnsupportedConstruct {
                        line: self.line,
                        text: format!("{init_k} — {e}"),
                    })?,
                );
                i += 1;
            }
        }
        let n = inits.len() as u32;
        self.loop_shapes.insert(id, n);
        // for (var sg{id}_i = 0u; sg{id}_i < u32(max(C, 0.0)); sg{id}_i++) {
        let fl = lines.get(i).ok_or(SgImportError::Inconsistent {
            reason: "обрыв блока цикла".into(),
        })?;
        let fl = fl.trim_start();
        self.line = i + 1;
        let Some(p) = fl.find("u32(max(") else {
            return self.err(fl.to_string());
        };
        let rest = &fl[p + "u32(max(".len()..];
        let Some(q) = rest.rfind(", 0.0))") else {
            return self.err(fl.to_string());
        };
        let count_rhs = parse_rhs(&rest[..q]).map_err(|e| SgImportError::UnsupportedConstruct {
            line: self.line,
            text: format!("{} — {e}", &rest[..q]),
        })?;
        // Индекс цикла доступен телу: (id, N) — скаляр.
        self.outs.insert((id, n), (false, 1));
        // Тело: prev-let'ы (SG25), let'ы тела, строка break-предиката,
        // строки свёртки — по одной на канал.
        let acc_prefix = format!("sg{id}_acc");
        let mut prev_used: Vec<bool> = vec![false; n as usize];
        let mut cont_rhs: Option<Rhs> = None;
        let mut breakable = false;
        let mut fold_lines: Vec<String> = Vec::new();
        i += 1;
        loop {
            let Some(l) = lines.get(i) else {
                return Err(SgImportError::Inconsistent {
                    reason: "обрыв тела цикла".into(),
                });
            };
            let t = l.trim_start();
            self.line = i + 1;
            if let Some((lhs, rhs_src)) = t.strip_prefix("let ").and_then(|s| s.split_once(" = ")) {
                // prev-let (SG25): let sg{id}_prev{k} = sg{id}_acc{k};
                if let Some((pid, pk)) = parse_loop_prev(lhs) {
                    if pid != id
                        || pk >= n
                        || rhs_src.trim_end_matches(';') != format!("sg{id}_acc{pk}")
                    {
                        return self.err(t.to_string());
                    }
                    // Ширина — старт канала; после свёртки уточняется до
                    // доминанты init/body.
                    let init_ty = self.slot_ty(&inits[pk as usize]);
                    self.outs.insert((id, n + 1 + pk), init_ty);
                    prev_used[pk as usize] = true;
                    i += 1;
                    continue;
                }
                let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                    return self.err(t.to_string());
                };
                self.parse_let(lhs, rhs_src)?;
                i += 1;
                continue;
            }
            // break-предикат (SG25): if (!(EXPR)) { break; }
            if let Some(expr) = t
                .strip_prefix("if (!(")
                .and_then(|s| s.strip_suffix(")) { break; }"))
            {
                cont_rhs =
                    Some(
                        parse_rhs(expr).map_err(|e| SgImportError::UnsupportedConstruct {
                            line: self.line,
                            text: format!("{expr} — {e}"),
                        })?,
                    );
                breakable = true;
                i += 1;
                continue;
            }
            // Ветвление в теле цикла: var sg{id}_0: T; + if/else —
            // рекурсия съедает блок целиком (как parse_block).
            if t.starts_with("var sg") && t.contains("_0: ") {
                i = self.parse_branch(lines, i)?;
                continue;
            }
            // Вложенный Loop (SG12-v2): строка var sg{inner}_acc… = INIT; —
            // рекурсия съедает вложенный блок целиком (prev-let'ы, let'ы тела,
            // предикат, свёртку, out-let'ы) и возвращает индекс после него.
            if t.starts_with("var sg") {
                i = self.parse_loop(lines, i)?;
                continue;
            }
            // Свёртка канала: sg{id}_acc[…{k}] = FOLD; — подряд по k.
            if t.starts_with(&acc_prefix) {
                let Some((lhs_f, _)) = t.split_once(" = ") else {
                    return self.err(t.to_string());
                };
                let expected = if n == 1 {
                    acc_prefix.clone()
                } else {
                    format!("{acc_prefix}{}", fold_lines.len())
                };
                if lhs_f != expected {
                    return self.err(t.to_string());
                }
                fold_lines.push(t.to_string());
                i += 1;
                if fold_lines.len() == n as usize {
                    break;
                }
                continue;
            }
            return self.err(t.to_string());
        }
        let Some(close) = lines.get(i) else {
            return Err(SgImportError::Inconsistent {
                reason: "нет закрытия цикла".into(),
            });
        };
        if close.trim() != "}" {
            return self.err(close.to_string());
        }
        // Финальные let'ы: N=1 — let sg{id}_0 = sg{id}_acc; N>1 — по каналу.
        for k in 0..n {
            let expected = if n == 1 {
                format!("let sg{id}_0 = sg{id}_acc;")
            } else {
                format!("let sg{id}_out{k} = sg{id}_acc{k};")
            };
            let Some(fin) = lines.get(i + 1 + k as usize) else {
                return Err(SgImportError::Inconsistent {
                    reason: "нет let цикла".into(),
                });
            };
            if fin.trim() != expected {
                return self.err(fin.to_string());
            }
        }
        i += 1 + n as usize;
        // Свёртка канала: (acc + body) | min(acc, body) | max(acc, body) |
        // тело без чтения acc (Set — SG25).
        let mut body_rhs: Vec<Rhs> = Vec::with_capacity(n as usize);
        let mut folds: Vec<SgFold> = Vec::with_capacity(n as usize);
        for (k, fl_text) in fold_lines.iter().enumerate() {
            let Some((_, fold_src)) = fl_text.split_once(" = ") else {
                return Err(SgImportError::Inconsistent {
                    reason: "строка свёртки".into(),
                });
            };
            let Some(fold_src) = fold_src.strip_suffix(';') else {
                return Err(SgImportError::Inconsistent {
                    reason: "строка свёртки".into(),
                });
            };
            let fr = parse_rhs(fold_src).map_err(|e| SgImportError::UnsupportedConstruct {
                line: self.line,
                text: format!("{fold_src} — {e}"),
            })?;
            let name_k = if n == 1 {
                acc_prefix.clone()
            } else {
                format!("{acc_prefix}{k}")
            };
            let (fold_k, body_k) = if !fr.render().contains(&name_k) {
                (SgFold::Set, fr)
            } else {
                match fr {
                    Rhs::Bin(op, acc, body) if op == "+" && acc.render() == name_k => {
                        (SgFold::Add, *body)
                    }
                    Rhs::Call(op, args)
                        if args.len() == 2
                            && args[0].render() == name_k
                            && (op == "min" || op == "max") =>
                    {
                        (
                            if op == "min" {
                                SgFold::Min
                            } else {
                                SgFold::Max
                            },
                            args[1].clone(),
                        )
                    }
                    other => return self.err(other.render()),
                }
            };
            folds.push(fold_k);
            body_rhs.push(body_k);
        }
        if folds.windows(2).any(|w| w[0] != w[1]) {
            return self.err("каналы цикла с разными свёртками не выражаются");
        }
        let fold = folds[0];
        // Типы выходов: out_k — доминанта init/body канала; prev_k — тот же
        // аккумулятор (уточнение стартовой ширины).
        for k in 0..n as usize {
            let init_ty = self.slot_ty(&inits[k]);
            let body_ty = self.slot_ty(&body_rhs[k]);
            let dom = (false, init_ty.1.max(body_ty.1));
            self.outs.insert((id, k as u32), dom);
            if prev_used[k] {
                self.outs.insert((id, n + 1 + k as u32), dom);
            }
        }
        let count = self.bind_slot(&count_rhs, "1.0", false)?;
        let mut in_ports: Vec<PortVal> = Vec::with_capacity(1 + 2 * n as usize);
        in_ports.push(count);
        for k in 0..n as usize {
            in_ports.push(self.bind_slot(&inits[k], "0.0", false)?);
            in_ports.push(self.bind_slot(&body_rhs[k], "0.0", false)?);
        }
        if let Some(cr) = &cont_rhs {
            in_ports.push(self.bind_slot(cr, "true", true)?);
        }
        self.nodes.push((
            id,
            SgNodeKind::RepeatCore {
                fold,
                accs: n,
                breakable,
            },
            in_ports,
        ));
        Ok(i)
    }

    /// Сборка графа: выход, рёбра, константные ноды, параметры, раскладка.
    pub(crate) fn assemble(&mut self, kind: SgKind) -> Result<ShaderGraph, SgImportError> {
        let out_kind = match kind {
            SgKind::Surface => SgNodeKind::SurfaceOutput,
            SgKind::MaterialPass => SgNodeKind::MaterialPassOutput {
                outputs: Vec::new(),
                depth: false,
            },
            SgKind::Glass => SgNodeKind::GlassOutput,
            SgKind::Post => SgNodeKind::PostOutput,
            SgKind::Sky => SgNodeKind::SkyOutput,
            SgKind::Compute => SgNodeKind::ComputeOutput,
            SgKind::Particle => SgNodeKind::ParticleOutput,
            SgKind::Volume => SgNodeKind::VolumeOutput,
            SgKind::Decal => SgNodeKind::DecalOutput,
            // .gsf (SG19) шаблонным путём не импортируется.
            SgKind::Function => SgNodeKind::FunctionOutput {
                outputs: Vec::new(),
            },
            // Свободный граф (SG20a) — universal-импортёр, не SG14.
            SgKind::Free => SgNodeKind::FreeOutput {
                outputs: Vec::new(),
            },
        };
        let mut nodes = std::mem::take(&mut self.nodes);
        let output_id = nodes.iter().map(|(id, _, _)| *id).max().unwrap_or(0) + 1;
        // Sidecar приоритетен: заменяет то, что решил словарь (Free/константа).
        for (id, kind, ports) in nodes.iter_mut() {
            for (pi, port) in kind.inputs().iter().enumerate() {
                if let Some(expr) = self.defaults_side.get(&(*id, port.name.to_string())) {
                    ports[pi] = PortVal::Override(expr.clone());
                }
            }
        }
        // Финальные let'ы — входы выходной ноды.
        let out_ports = out_kind.inputs();
        // Surface's appended SPOM sockets are optional, not part of the
        // canonical untagged final block. Relief-aware exports carry the
        // exact graph in the tagged format and never pass through here.
        let legacy_surface = kind == SgKind::Surface
            && out_ports.len() == 16
            && self.finals.len() == 13;
        if !legacy_surface && self.finals.len() != out_ports.len() {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "финальных let'ов {}, портов выхода {}",
                    self.finals.len(),
                    out_ports.len()
                ),
            });
        }
        let mut out_vals: Vec<PortVal> = Vec::new();
        for (rhs, p) in self.finals.iter().zip(&out_ports) {
            out_vals.push(self.bind_slot(rhs, &p.default, p.ty.is_bool())?);
        }
        if legacy_surface {
            // Neutral values are intentionally unconnected: re-exporting an
            // old shader must not opt in to a new depth/coverage/lighting path.
            out_vals.extend([PortVal::Free, PortVal::Free, PortVal::Free]);
        }
        for (pi, p) in out_ports.iter().enumerate() {
            if let Some(expr) = self.defaults_side.get(&(output_id, p.name.to_string())) {
                out_vals[pi] = PortVal::Override(expr.clone());
            }
        }
        nodes.push((output_id, out_kind, out_vals));
        // Vertex-стадия (SG18c): apply-финалы — входы ноды VertexOutput
        // (только surface/glass-граф; кодоген такое обещает — у glass
        // tangent-порта нет в эмиссии, финалов на один меньше).
        let mut vertex_out_id: Option<u64> = None;
        if !self.vertex_finals.is_empty() {
            let vout_ports_all = SgNodeKind::VertexOutput.inputs();
            let vout_ports = if kind == SgKind::Glass {
                &vout_ports_all[..vout_ports_all.len() - 1]
            } else {
                &vout_ports_all[..]
            };
            if self.vertex_finals.len() != vout_ports.len() {
                return Err(SgImportError::Inconsistent {
                    reason: format!(
                        "vertex-финалов {}, портов VertexOutput {}",
                        self.vertex_finals.len(),
                        vout_ports.len()
                    ),
                });
            }
            let vid = output_id + 1;
            let mut vvals: Vec<PortVal> = Vec::new();
            for (rhs, p) in self.vertex_finals.iter().zip(vout_ports.iter()) {
                vvals.push(self.bind_slot(rhs, &p.default, false)?);
            }
            for (pi, p) in vout_ports.iter().enumerate() {
                if let Some(expr) = self.defaults_side.get(&(vid, p.name.to_string())) {
                    vvals[pi] = PortVal::Override(expr.clone());
                }
            }
            nodes.push((vid, SgNodeKind::VertexOutput, vvals));
            vertex_out_id = Some(vid);
        }
        // Константные ноды под инлайн-литералы + рёбра; переопределения
        // дефолтов — дословно в SgNode.defaults («Детали»).
        let mut edges: Vec<SgEdge> = Vec::new();
        let mut next_id = output_id + 1 + u64::from(vertex_out_id.is_some());
        let mut consts: Vec<(u64, SgNodeKind, Vec<PortVal>)> = Vec::new();
        let mut node_defaults: BTreeMap<u64, BTreeMap<String, String>> = BTreeMap::new();
        for (id, kind, ports) in nodes.iter_mut() {
            for (pi, pv) in ports.iter_mut().enumerate() {
                let (ckind, val): (SgNodeKind, u32) = match &*pv {
                    PortVal::Edge(n, p) => {
                        edges.push(SgEdge {
                            from_node: *n,
                            from_port: *p,
                            to_node: *id,
                            to_port: pi as u32,
                        });
                        continue;
                    }
                    PortVal::ConstScalar(v) => (SgNodeKind::ConstantScalar { value: *v }, 0),
                    PortVal::ConstNamed(name, ty) => (
                        SgNodeKind::NamedConst {
                            name: name.clone(),
                            ty: *ty,
                        },
                        0,
                    ),
                    PortVal::ConstColor(c) => (SgNodeKind::ConstantColor { value: *c }, 0),
                    PortVal::ConstVec2(c) => (SgNodeKind::ConstantVec2 { value: *c }, 0),
                    PortVal::Override(expr) => {
                        if let Some(port) = kind.inputs().get(pi) {
                            node_defaults
                                .entry(*id)
                                .or_default()
                                .insert(port.name.to_string(), expr.clone());
                        }
                        continue;
                    }
                    PortVal::Free => continue,
                };
                let cid = next_id;
                next_id += 1;
                consts.push((cid, ckind, Vec::new()));
                edges.push(SgEdge {
                    from_node: cid,
                    from_port: val,
                    to_node: *id,
                    to_port: pi as u32,
                });
                *pv = PortVal::Edge(cid, 0);
            }
        }
        nodes.extend(consts);
        // Параметры: p00… по слотам (pad нулём: лексико-сортировка = слотам).
        // Непрочитанные параметры и хвост массива (42f) восстанавливаются
        // филлерами по 1 строке: кумулятивные слоты кодогена обязаны
        // попасть в те же строки страницы, иначе регенерация съезжает
        // (sg28_smoke: непрочитанная noise_tex перед массивом weights).
        let mut params: Vec<SgParam> = Vec::new();
        let mut row = 0usize;
        for (&s, default) in &self.param_slots {
            while row < s {
                params.push(SgParam {
                    name: param_name_for_slot(row),
                    default: SgParamValue::Scalar(0.0),
                    is_static: false,
                    range: None,
                    exposed: true,
                    options: None,
                    desc: None,
                    sampler: None,

                    count: None,
                    array_defaults: Vec::new(),
                });
                row += 1;
            }
            let name = param_name_for_slot(s);
            let count = self.array_counts.get(&name).copied();
            params.push(SgParam {
                count,
                name,
                default: default.clone(),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: self.param_samplers.get(&s).copied(),

                array_defaults: Vec::new(),
            });
            row = s + usize::from(count.unwrap_or(1));
        }
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind,
            name: String::new(),
            params,
            consts: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            nodes: nodes
                .iter()
                .map(|(id, kind, _)| {
                    let mut n = SgNode::new(*id, [0.0, 0.0], kind.clone());
                    if let Some(d) = node_defaults.remove(id) {
                        n.defaults = d;
                    }
                    n
                })
                .collect(),
            edges,
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        };
        // Имя графа — восстанавливается снаружи (из комментария блока).
        layout(&mut g);
        g.canonicalize();
        Ok(g)
    }
}

/// sg{id}_{порт} → (id, порт).
/// Снять коэрсию `vecNf(x[, 0.0…])` (сужение/расширение ширины кодогена):
/// ветвление хранит исходное значение, обёртку восстановит эмиссия.
fn unwrap_vec_coerce(r: Rhs) -> Rhs {
    if let Rhs::Ctor(name, args) = &r {
        if name.starts_with("vec") && args.len() > 1 {
            let zeros = args[1..]
                .iter()
                .all(|a| matches!(a, Rhs::Lit(v) if v.as_str() == "0.0"));
            if zeros && matches!(&args[0], Rhs::Ref(..) | Rhs::Call(..)) {
                return args[0].clone();
            }
        }
    }
    r
}

pub(crate) fn parse_sg_ref(s: &str) -> Option<(u64, u32)> {
    let idx = s.strip_prefix("sg")?;
    let (a, b) = idx.split_once('_')?;
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if !a.chars().all(|c| c.is_ascii_digit()) || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// sg{id}_i — переменная индекса цикла (SG12) → id цикла.
pub(crate) fn parse_loop_index(s: &str) -> Option<u64> {
    let inner = s.strip_prefix("sg")?;
    let (a, b) = inner.split_once('_')?;
    if b != "i" || a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    a.parse().ok()
}

/// sg{id}_prev{k} — feedback-выход цикла (SG25) → (id, k).
pub(crate) fn parse_loop_prev(s: &str) -> Option<(u64, u32)> {
    let inner = s.strip_prefix("sg")?;
    let (a, b) = inner.split_once("_prev")?;
    if a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if b.is_empty() || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// sg{id}_out{k} — выход канала k цикла с N>1 (SG25) → (id, k).
pub(crate) fn parse_loop_out(s: &str) -> Option<(u64, u32)> {
    let inner = s.strip_prefix("sg")?;
    let (a, b) = inner.split_once("_out")?;
    if a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    if b.is_empty() || !b.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((a.parse().ok()?, b.parse().ok()?))
}

pub(crate) fn param_slot(name: &str) -> Option<usize> {
    let digits = name.strip_prefix('p')?;
    digits.strip_prefix('_').unwrap_or(digits).parse().ok()
}

pub(crate) fn param_name(slot: &str) -> String {
    let i: usize = slot.parse().unwrap_or(0);
    param_name_for_slot(i)
}

fn param_name_for_slot(i: usize) -> String {
    // Keep previously imported material parameter names stable. The separator
    // sorts after every digit, so rows 100..127 follow p99 in the parameter table.
    if i < 100 {
        format!("p{i:02}")
    } else {
        format!("p_{i}")
    }
}

pub(crate) fn raw_width(raw: &str) -> u8 {
    match raw {
        "in.uv" => 2,
        "in.world"
        | "in.normal"
        | "object.albedo.rgb"
        | "frame.sun_dir.xyz"
        | "frame.sun_color.rgb"
        | "frame.ambient_sky.rgb"
        | "frame.ambient_ground.rgb"
        | "frame.camera_pos.xyz" => 3,
        _ => 1,
    }
}

pub(crate) fn same(a: &Rhs, b: &Rhs) -> bool {
    a.render() == b.render()
}

pub(crate) fn cmp_kind(op: &str) -> Option<SgCmp> {
    Some(match op {
        "<" => SgCmp::Less,
        "<=" => SgCmp::LessEqual,
        ">" => SgCmp::Greater,
        ">=" => SgCmp::GreaterEqual,
        "==" => SgCmp::Equal,
        "!=" => SgCmp::NotEqual,
        _ => return None,
    })
}

/// Полиморфные виды — сплат до доминирующей ширины (список как у кодогена).
pub(crate) fn is_poly(k: &SgNodeKind) -> bool {
    matches!(
        k,
        SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max
            | SgNodeKind::Power
            | SgNodeKind::Lerp
            | SgNodeKind::SmoothStep
            | SgNodeKind::Remap
            | SgNodeKind::Clamp
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Mod
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Distance
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Normalize
            | SgNodeKind::Length
            | SgNodeKind::Step
            | SgNodeKind::Dot
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel
    )
}

/// Снять сплат-обёртку до целевой ширины.
pub(crate) fn unwrap_to<'a>(r: &'a Rhs, width: u8, is_bool: bool) -> &'a Rhs {
    if let Rhs::Ctor(name, args) = r {
        if args.len() == 1 {
            let expect = if is_bool {
                format!("vec{width}<bool>")
            } else {
                format!("vec{width}f")
            };
            if name == &expect {
                return &args[0];
            }
        }
    }
    r
}

pub(crate) fn dom_of(im: &BlockParse, ops: &[&Rhs]) -> Ty {
    // b — «все операнды булевы»: нейтральный элемент AND, не false
    // (иначе && всегда «над не-булевыми» — до SG15 And не импортировался).
    let (mut b, mut w) = (true, 1u8);
    for op in ops {
        let (ob, ow) = im.slot_ty(op);
        b &= ob;
        w = w.max(ow);
    }
    (b, w)
}

// ─── Узнавание вида выражения ────────────────────────────────────────────

// ─── Авто-раскладка ──────────────────────────────────────────────────────

/// Слои по длиннейшему пути от источников: x = глубина, y = порядок в слое.
pub fn shader_graph_layout(g: &mut ShaderGraph) {
    layout(g)
}

/// Слои по длиннейшему пути от источников: x = глубина, y = порядок в слое.
pub(crate) fn layout(g: &mut ShaderGraph) {
    let mut incoming: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for e in &g.edges {
        if e.from_node != e.to_node {
            incoming.entry(e.to_node).or_default().push(e.from_node);
        }
    }
    pub(crate) fn depth_of(
        n: u64,
        inc: &BTreeMap<u64, Vec<u64>>,
        memo: &mut BTreeMap<u64, usize>,
        visiting: &mut BTreeSet<u64>,
    ) -> usize {
        if let Some(v) = memo.get(&n) {
            return *v;
        }
        // Граф с циклом легален (индекс Loop кормит тело) — обратное ребро
        // в глубину не вносит вклад.
        if !visiting.insert(n) {
            return 0;
        }
        let v = inc
            .get(&n)
            .map(|srcs| {
                srcs.iter()
                    .map(|&s| depth_of(s, inc, memo, visiting))
                    .max()
                    .unwrap_or(0)
                    + 1
            })
            .unwrap_or(0);
        visiting.remove(&n);
        memo.insert(n, v);
        v
    }
    let mut memo = BTreeMap::new();
    let mut visiting = BTreeSet::new();
    let mut per_layer: BTreeMap<usize, Vec<u64>> = BTreeMap::new();
    let ids: Vec<u64> = g.nodes.iter().map(|n| n.id).collect();
    for id in ids {
        per_layer
            .entry(depth_of(id, &incoming, &mut memo, &mut visiting))
            .or_default()
            .push(id);
    }
    for (layer, mut ids) in per_layer {
        ids.sort_unstable();
        for (row, id) in ids.into_iter().enumerate() {
            if let Some(n) = g.nodes.iter_mut().find(|n| n.id == id) {
                n.pos = [40.0 + layer as f32 * 200.0, 40.0 + row as f32 * 120.0];
            }
        }
    }
}

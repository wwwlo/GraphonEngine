//! FreeLower: WGSL->граф (лоуеринг выражений, операторов, циклов) (этап R3: механический вынос из shader_graph_universal.rs без изменения логики).
use super::emit::{strip_emits, switch_value_wgsl, swizzle_component_index};
use super::entry::{fn_ret_pins, path_from_segments};
use super::*;

// ─── Лоузер entry-тела ───────────────────────────────────────────────────

/// Промежуточное значение выражения: ссылка на выход ноды либо готовое
/// WGSL-выражение (литерал, путь).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Val {
    Node(u64, u32),
    Expr(String),
}

/// Отложенный возврат: значение и условие, при котором ветка вернула
/// (None — безусловный return, всегда последний в блоке).
#[derive(Clone, Debug)]
pub(crate) struct Pending {
    pub(crate) cond: Option<Val>,
    pub(crate) val: Val,
}

/// Цепочка статических доступов к корню: поле входа entry или путь ресурса.
#[derive(Clone)]
pub(crate) struct LeafPath {
    /// «in» (аргумент entry; слово зарезервировано — ресурс так назвать
    /// нельзя) или имя ресурса.
    pub(crate) root: String,
    /// Путь после корня («camera_pos», «uv», «csm[2]»).
    pub(crate) path: String,
    /// Тип значения пути.
    pub(crate) ty: naga::Handle<naga::Type>,
    /// Переопределение WGSL-имени типа (для свиззла поверх пути).
    pub(crate) ty_override: Option<String>,
}

impl LeafPath {
    pub(crate) fn full(&self) -> String {
        if self.path.is_empty() {
            self.root.clone()
        } else {
            format!("{}.{}", self.root, self.path)
        }
    }

    pub(crate) fn wgsl_ty<'m>(&self, module: &'m Module) -> Option<String> {
        self.ty_override
            .clone()
            .or_else(|| wgsl_type(module, self.ty))
    }
}

pub(crate) struct Unsupported {
    pub(crate) span: naga::Span,
    pub(crate) text: String,
}

/// Режим лоузера: entry-функция (аргумент 0 — структура входа «in») или
/// пользовательская fn (SG20e: аргументы-значения — узлы FunctionInput,
/// ptr-параметры — дополнительные выходные пины).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum FnMode {
    /// @fragment-entry (SG20a): return-значение → FreeOutput.
    Entry,
    /// @compute-entry (SG21d): return-ов нет, side-effect ноды (записи)
    /// сами — корни кан-эмиссии.
    EntryCompute,
    Function,
}

impl FnMode {
    pub(crate) fn is_entry(self) -> bool {
        matches!(self, FnMode::Entry | FnMode::EntryCompute)
    }
}

/// CombineVecN is a float32-only node. Preserve the exact scalar type for
/// integer, unsigned, boolean and half-float vector constructors instead of
/// implicitly turning integer textureLoad coordinates into floating point.
fn typed_vector_constructor(size: VectorSize, scalar: naga::Scalar) -> Option<String> {
    let n = size_len(size);
    match (scalar.kind, scalar.width) {
        (ScalarKind::Float, 4) => None,
        (ScalarKind::Float, 2) => Some(format!("vec{n}h")),
        (ScalarKind::Sint, _) => Some(format!("vec{n}i")),
        (ScalarKind::Uint, _) => Some(format!("vec{n}u")),
        (ScalarKind::Bool, _) => Some(format!("vec{n}<bool>")),
        _ => None,
    }
}

/// Пользовательская fn исходника (SG20e).
pub struct UserFn {
    pub handle: naga::Handle<naga::Function>,
    pub name: String,
    /// (имя, WGSL-тип, указатель-выход).
    pub args: Vec<(String, String, bool)>,
    /// WGSL-тип возврата (None — void).
    pub ret: Option<String>,
}

pub(crate) struct FreeLower<'a> {
    pub(crate) module: &'a Module,
    pub(crate) func: &'a naga::Function,
    pub(crate) mode: FnMode,
    /// Свои fn исходника — CallResult на них даёт FunctionCall.
    pub(crate) user_fns: &'a BTreeMap<naga::Handle<naga::Function>, UserFn>,
    pub(crate) nodes: Vec<SgNode>,
    pub(crate) edges: Vec<SgEdge>,
    pub(crate) defaults: BTreeMap<u64, BTreeMap<String, String>>,
    pub(crate) next_id: u64,
    pub(crate) memo: BTreeMap<naga::Handle<Expression>, Val>,
    /// Значения локальных var в текущей точке обхода (SG20b): присваивание
    /// перезаписывает, ветка if получает копию и мержится select'ом.
    pub(crate) state: BTreeMap<naga::Handle<naga::LocalVariable>, Val>,
    /// Значения ptr-параметров (SG20e, режим Function): записи *p.
    pub(crate) ptr_state: BTreeMap<u32, Val>,
    /// Узлы FunctionInput по индексу аргумента (режим Function).
    pub(crate) arg_nodes: BTreeMap<u32, u64>,
    /// Типы результатов FreeCall-вызовов (из IR-сигнатур движковых fn) —
    /// для разворота Compose/Splat над их результатами.
    pub(crate) call_tys: BTreeMap<u64, naga::Handle<naga::Type>>,
    /// Return-структура SgFnOut_* в теле fn (реимпорт экспорта, SG20e).
    pub(crate) sfn_ret: Option<Vec<Val>>,
    /// Лоузер вершинной функции (хвост SG24f): compose-структура в return
    /// разрешена и записывается в sfn_ret (смещения FreeVertexOutput).
    pub(crate) vertex_entry: bool,
    /// MRT-фрагмент (П.3d): return-структура с полями @location — пины
    /// FreeOutput. Без флага compose структуры в entry — ошибка «сборка
    /// не-вектора» (одиночный путь не меняется).
    pub(crate) entry_mrt: bool,
    /// Константы исходника (SG22e): использование именованной → узел
    /// NamedConst. У fn-графов своей таблицы нет — сюда передаётся пустая
    /// карта (использование фолдится литералом как раньше).
    pub(crate) consts: &'a BTreeMap<String, SgConst>,
    /// Узлы NamedConst по хэндлу константы — один узел на константу,
    /// не на использование.
    pub(crate) const_nodes: BTreeMap<naga::Handle<naga::Constant>, u64>,
}

impl<'a> FreeLower<'a> {
    /// Узел FunctionInput аргумента (лениво, id 1..=V по порядку значимых).
    pub(crate) fn arg_input(&mut self, i: u32, span: naga::Span) -> Result<u64, Unsupported> {
        if let Some(id) = self.arg_nodes.get(&i) {
            return Ok(*id);
        }
        let arg = self
            .func
            .arguments
            .get(i as usize)
            .ok_or_else(|| self.err(span, "аргумент вне сигнатуры"))?;
        let ty = wgsl_type(self.module, arg.ty)
            .ok_or_else(|| self.err(span, "неподдерживаемый тип аргумента"))?;
        let name = arg.name.clone().unwrap_or_else(|| format!("a{i}"));
        let id = self.next_id;
        self.next_id += 1;
        self.nodes.push(SgNode::new(
            id,
            [0.0, 0.0],
            SgNodeKind::FunctionInput {
                name,
                ty,
                default: String::new(),
            },
        ));
        self.arg_nodes.insert(i, id);
        Ok(id)
    }

    /// Продолжение лист-пути статическим индексом (поле структуры /
    /// компонент вектора / колонка матрицы / элемент массива).
    pub(crate) fn extend_leaf(&self, mut path: LeafPath, index: u32) -> Option<LeafPath> {
        let (member, ty) = match &self.module.types[path.ty].inner {
            TypeInner::Struct { members, .. } => {
                let m = members.get(index as usize)?;
                (m.name.clone()?, m.ty)
            }
            TypeInner::Vector { size, .. } => {
                if index as usize >= size_len(*size) {
                    return None;
                }
                (["x", "y", "z", "w"][index as usize].to_string(), path.ty)
            }
            TypeInner::Matrix { columns, .. } => {
                if index >= *columns as u32 {
                    return None;
                }
                (format!("c{index}"), path.ty)
            }
            TypeInner::Array { base, .. } => (format!("[{index}]"), *base),
            _ => return None,
        };
        path.path = extend_member(&path.path, &member);
        path.ty = ty;
        path.ty_override = None;
        Some(path)
    }

    pub(crate) fn err(&self, span: naga::Span, text: impl Into<String>) -> Unsupported {
        Unsupported {
            span,
            text: text.into(),
        }
    }

    pub(crate) fn push_node(&mut self, kind: SgNodeKind, args: &[Val]) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let ports = kind.inputs();
        for (i, arg) in args.iter().enumerate() {
            let port = ports
                .get(i)
                .unwrap_or_else(|| panic!("порт {i} вида {kind:?}"));
            match arg {
                Val::Node(from, from_port) => self.edges.push(SgEdge {
                    from_node: *from,
                    from_port: *from_port,
                    to_node: id,
                    to_port: i as u32,
                }),
                Val::Expr(s) => {
                    if s.trim() != port.default.trim() {
                        self.defaults
                            .entry(id)
                            .or_default()
                            .insert(port.name.clone(), s.clone());
                    }
                }
            }
        }
        self.nodes.push(SgNode::new(id, [0.0, 0.0], kind));
        id
    }

    pub(crate) fn literal(
        &self,
        lit: &naga::Literal,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        Ok(match lit {
            naga::Literal::F32(v) => Val::Expr(fmt_f32_public(*v)),
            naga::Literal::Bool(b) => Val::Expr(b.to_string()),
            naga::Literal::AbstractFloat(v) => Val::Expr(fmt_f32_public(*v as f32)),
            // Целые (SG20c): суффиксы i/u; абстрактные — голым числом
            // (WGSL-abstract-int конвертируется к типу операнда).
            naga::Literal::I32(v) => Val::Expr(format!("{v}i")),
            naga::Literal::U32(v) => Val::Expr(format!("{v}u")),
            naga::Literal::AbstractInt(v) => Val::Expr(format!("{v}")),
            _ => return Err(self.err(span, "литерал не поддерживается (i64/u64/f16)")),
        })
    }

    /// Модульная константа (SG22e): именованная пользовательская → узел
    /// NamedConst (эмиссия имени, объявление — шапка модуля); остальное —
    /// инлайн литералом (анонимные и константы #import-модулей).
    pub(crate) fn constant(
        &mut self,
        c: naga::Handle<naga::Constant>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        if let Some(&id) = self.const_nodes.get(&c) {
            return Ok(Val::Node(id, 0));
        }
        let named = self.module.constants[c]
            .name
            .clone()
            .and_then(|n| self.consts.get(&n).map(|sc| (n, sc.value.ty())));
        if let Some((name, ty)) = named {
            let id = self.push_node(SgNodeKind::NamedConst { name, ty }, &[]);
            self.const_nodes.insert(c, id);
            return Ok(Val::Node(id, 0));
        }
        let konst = &self.module.constants[c];
        match &self.module.global_expressions[konst.init] {
            Expression::Literal(lit) => self.literal(lit, span),
            _ => Err(self.err(span, "не-литеральная константа")),
        }
    }

    /// Цепочка статических доступов к корню (вход/ресурс); Load прозрачен.
    pub(crate) fn leaf_path(&self, h: naga::Handle<Expression>) -> Option<LeafPath> {
        match &self.func.expressions[h] {
            // В Function-режиме аргументы — не вход-структура (их обслуживает
            // arm FunctionArgument → FunctionInput).
            Expression::FunctionArgument(_) if self.mode == FnMode::Entry => Some(LeafPath {
                root: "in".into(),
                path: String::new(),
                ty: self.func.arguments[0].ty,
                ty_override: None,
            }),
            Expression::GlobalVariable(g) => {
                let gv = &self.module.global_variables[*g];
                let name = gv.name.clone()?;
                Some(LeafPath {
                    root: name,
                    path: String::new(),
                    ty: gv.ty,
                    ty_override: None,
                })
            }
            Expression::Load { pointer } => self.leaf_path(*pointer),
            Expression::AccessIndex { base, index } => {
                let path = self.leaf_path(*base)?;
                self.extend_leaf(path, *index)
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let mut path = self.leaf_path(*vector)?;
                let mask: String = pattern[..size_len(*size)]
                    .iter()
                    .map(|c| component_char(*c))
                    .collect();
                // Тип результата свиззла — вектор scalar-типа базы той же
                // ширины, что маска.
                let inner = &self.module.types[path.ty].inner;
                let scalar = match inner {
                    TypeInner::Vector { scalar, .. } | TypeInner::Scalar(scalar) => *scalar,
                    _ => return None,
                };
                path.path = extend_member(&path.path, &mask);
                path.ty_override = if scalar.kind == ScalarKind::Bool {
                    Some(format!("vec{}<bool>", mask.len()))
                } else {
                    Some(format!("vec{}{}", mask.len(), vector_suffix(scalar.kind)?))
                };
                Some(path)
            }
            _ => None,
        }
    }

    pub(crate) fn lower(&mut self, h: naga::Handle<Expression>) -> Result<Val, Unsupported> {
        // Локальный var (SG20b): значение из состояния обхода, не из memo —
        // присваивания перезаписывают, ленивая инициализация по init.
        match &self.func.expressions[h] {
            // Чтение *ptr-параметра (SG20e, режим Function).
            Expression::Load { pointer }
                if self.mode == FnMode::Function
                    && matches!(
                        &self.func.expressions[*pointer],
                        Expression::FunctionArgument(_)
                    ) =>
            {
                let Expression::FunctionArgument(i) = &self.func.expressions[*pointer] else {
                    unreachable!()
                };
                return self.ptr_state.get(i).cloned().ok_or_else(|| {
                    self.err(self.func.expressions.get_span(h), "чтение *ptr до записи")
                });
            }
            // Аргумент пользовательской fn — узел FunctionInput (SG20e).
            Expression::FunctionArgument(i) if self.mode == FnMode::Function => {
                let span = self.func.expressions.get_span(h);
                let id = self.arg_input(*i, span)?;
                return Ok(Val::Node(id, 0));
            }
            // Поле/компонента значения: Load{AccessIndex{base, i}} — база
            // локал (state) или выражение (алиас let): структурное поле
            // поверх FreeAccess расширяет путь; векторное — свиззл.
            // Статические пути (frame.params.x) — leaf_path, не здесь.
            Expression::Load { pointer }
                if self.leaf_path(h).is_none()
                    && matches!(
                        &self.func.expressions[*pointer],
                        Expression::AccessIndex { .. }
                    ) =>
            {
                let Expression::AccessIndex { base, index } = &self.func.expressions[*pointer]
                else {
                    unreachable!()
                };
                let base_val = match &self.func.expressions[*base] {
                    Expression::LocalVariable(lv) => self.state.get(lv).cloned(),
                    _ => self.lower(*base).ok(),
                };
                let base_inner = match self.ty_of(*base) {
                    TypeInner::Pointer { base: b, .. } => self.module.types[b].inner.clone(),
                    other => other,
                };
                if let Some(v) = base_val {
                    let member = match &base_inner {
                        TypeInner::Struct { members, .. } => {
                            members.get(*index as usize).and_then(|m| m.name.clone())
                        }
                        _ => None,
                    };
                    if let (Some(member), Val::Node(base_id, 0)) = (member, &v) {
                        let extends_free_access = self.nodes.iter().any(|n| {
                            n.id == *base_id && matches!(n.kind, SgNodeKind::FreeAccess { .. })
                        });
                        if extends_free_access {
                            let id = self.extend_free_access(*base_id, &member);
                            return Ok(Val::Node(id, 0));
                        }
                        // Свободный вызов с известным типом-структурой —
                        // вряд ли; поле значения не-структуры — ошибка ниже.
                        return Err(self.err(
                            self.func.expressions.get_span(h),
                            format!("поле {member} значения без пути доступа"),
                        ));
                    }
                    let comp = ["x", "y", "z", "w"][*index as usize];
                    let id = self.push_node(SgNodeKind::Swizzle { mask: comp.into() }, &[v]);
                    return Ok(Val::Node(id, 0));
                }
                // База не разрешилась — диагностика.
                return Err(self.err(
                    self.func.expressions.get_span(h),
                    format!(
                        "чтение по указателю: base={:?} ptr={:?} base_ty={base_inner:?}",
                        &self.func.expressions[*base], &self.func.expressions[*pointer]
                    ),
                ));
            }
            Expression::LocalVariable(lv) => {
                let span = self.func.expressions.get_span(h);
                return if let Some(v) = self.state.get(lv) {
                    Ok(v.clone())
                } else {
                    let Some(init) = self.func.local_variables[*lv].init else {
                        return Err(self.err(span, "var без инициализатора"));
                    };
                    let v = self.lower(init)?;
                    self.state.insert(*lv, v);
                    Ok(self.state[lv].clone())
                };
            }
            Expression::Load { pointer }
                if matches!(
                    &self.func.expressions[*pointer],
                    Expression::LocalVariable(_)
                ) =>
            {
                return self.lower(*pointer);
            }
            _ => {}
        }
        if let Some(v) = self.memo.get(&h) {
            return Ok(v.clone());
        }
        let span = self.func.expressions.get_span(h);
        let v = self.lower_inner(h, span)?;
        self.memo.insert(h, v.clone());
        Ok(v)
    }

    pub(crate) fn lower_inner(
        &mut self,
        h: naga::Handle<Expression>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let expr = self.func.expressions[h].clone();
        match &expr {
            Expression::Literal(lit) => self.literal(lit, span),
            Expression::Constant(c) => self.constant(*c, span),

            // Лист-путь (вход/ресурс и статические доступы поверх них;
            // Load прозрачен). Пустой путь = корень как значение: вход-структура
            // и буферы целиком нельзя, текстуры/сэмплеры (Handle) — можно
            // (аргументы вызовов, SG20d).
            _ if self.leaf_path(h).is_some() => {
                let path = self.leaf_path(h).expect("проверено выше");
                if path.path.is_empty() {
                    if path.root == "in" {
                        return Err(self.err(span, "структура входа как значение"));
                    }
                    let is_handle = self.module.global_variables.iter().any(|(_, gv)| {
                        gv.name.as_deref() == Some(path.root.as_str())
                            && matches!(gv.space, AddressSpace::Handle)
                    });
                    if !is_handle {
                        return Err(self.err(span, "буфер как значение целиком"));
                    }
                }
                let ty = path
                    .wgsl_ty(self.module)
                    .ok_or_else(|| self.err(span, "неподдерживаемый тип поля"))?;
                let kind = if path.root == "in" {
                    SgNodeKind::FreeIn {
                        name: path.path,
                        ty,
                    }
                } else {
                    SgNodeKind::FreeGlobal {
                        path: path.full(),
                        ty,
                    }
                };
                let id = self.push_node(kind, &[]);
                Ok(Val::Node(id, 0))
            }

            // Свиззл/компонента над ВЫЧИСЛЕННЫМ значением.
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                let v = self.lower(*vector)?;
                let mask: String = pattern[..size_len(*size)]
                    .iter()
                    .map(|c| component_char(*c))
                    .collect();
                let id = self.push_node(SgNodeKind::Swizzle { mask }, &[v]);
                Ok(Val::Node(id, 0))
            }
            Expression::AccessIndex { base, index } => {
                // Компонента вектора — свиззл; поле структуры (pl.pos_radius)
                // — вся цепочка через access_chain (naga проверит типы).
                let base_inner = match self.ty_of(*base) {
                    TypeInner::Pointer { base: b, .. } => self.module.types[b].inner.clone(),
                    other => other,
                };
                if matches!(base_inner, TypeInner::Struct { .. }) {
                    return self.access_chain(h, span);
                }
                let b = self.lower(*base)?;
                // Поле мульти-пинного вызова (sgX_c.out) — выбор пина.
                if let Val::Node(bid, 0) = &b {
                    if let Some(n) = self.nodes.iter().find(|n| n.id == *bid) {
                        if let SgNodeKind::FunctionCall { rets, .. } = &n.kind {
                            // A vector-returning .gsf may also have pointer-out pins.
                            // vec.x is still the x component of the result, not return
                            // pin zero (the whole vec) masquerading as a scalar.
                            if rets.len() > 1
                                && !matches!(base_inner, TypeInner::Vector { .. })
                                && (*index as usize) < rets.len()
                            {
                                return Ok(Val::Node(*bid, *index));
                            }
                        }
                    }
                }
                let comp = ["x", "y", "z", "w"][*index as usize];
                let id = self.push_node(SgNodeKind::Swizzle { mask: comp.into() }, &[b]);
                Ok(Val::Node(id, 0))
            }

            // Splat — явный CombineVecN (одинаковое значение на портах):
            // у встроенных функций WGSL требует совпадения типов, скаляр
            // сплатится только у операторов — голая скалярная замена
            // ломает mix/clamp/smoothstep.
            Expression::Splat { size, value } => {
                let value_ty = self.ty_of(*value);
                let v = self.lower(*value)?;
                let n = size_len(*size);
                let kind = if let TypeInner::Scalar(scalar) = value_ty {
                    if let Some(name) = typed_vector_constructor(*size, scalar) {
                        SgNodeKind::FreeCall {
                            name,
                            args: n as u32,
                        }
                    } else {
                        match size {
                            VectorSize::Bi => SgNodeKind::CombineVec2,
                            VectorSize::Tri => SgNodeKind::CombineVec3,
                            VectorSize::Quad => SgNodeKind::CombineVec4,
                        }
                    }
                } else {
                    return Err(self.err(span, "vector splat expects a typed scalar"));
                };
                let mut vals = vec![v.clone(), v.clone(), v.clone(), v];
                vals.truncate(n);
                let id = self.push_node(kind, &vals);
                Ok(Val::Node(id, 0))
            }

            Expression::Compose { ty, components } => {
                // Return-структура fn (реимпорт экспорта, SG20e), вершинной
                // функции (хвост SG24f) и MRT-фрагмента (П.3д): компоненты
                // запоминаются — у fn их порядок = пины выхода FunctionOutput,
                // у вершины — пины FreeVertexOutput (position/normal/tangent),
                // у MRT — пины FreeOutput (@location по порядку).
                if (self.mode == FnMode::Function || self.vertex_entry || self.entry_mrt)
                    && matches!(&self.module.types[*ty].inner, TypeInner::Struct { .. })
                {
                    let mut vals = Vec::new();
                    for c in components {
                        vals.push(self.lower(*c)?);
                    }
                    self.sfn_ret = Some(vals);
                    return Ok(Val::Expr("__sfn__".into()));
                }
                let kind = match &self.module.types[*ty].inner {
                    TypeInner::Vector { size, scalar } => {
                        if let Some(name) = typed_vector_constructor(*size, *scalar) {
                            SgNodeKind::FreeCall {
                                name,
                                args: size_len(*size) as u32,
                            }
                        } else {
                            match size {
                                VectorSize::Bi => SgNodeKind::CombineVec2,
                                VectorSize::Tri => SgNodeKind::CombineVec3,
                                VectorSize::Quad => SgNodeKind::CombineVec4,
                            }
                        }
                    }
                    _ => return Err(self.err(span, "сборка не-вектора (struct/array)")),
                };
                // Компоненты Compose могут быть векторами (vec3f(uv, t) —
                // две компоненты): разворачиваем в скаляры по элементам.
                let mut vals = Vec::new();
                for c in components {
                    let k = match self.ty_of(*c) {
                        TypeInner::Vector { size, .. } => size_len(size),
                        TypeInner::Scalar(_) => 1,
                        _ => return Err(self.err(span, "не-числовая компонента сборки")),
                    };
                    if k == 1 {
                        vals.push(self.lower(*c)?);
                    } else if let Some(base) = self.leaf_path(*c) {
                        // Путь (in.uv и т.п.) — расширяется членами: узлы
                        // «in.uv.x», а не свиззлы поверх узла.
                        for i in 0..k {
                            let p = self
                                .extend_leaf(base.clone(), i as u32)
                                .ok_or_else(|| self.err(span, "компонента вне пути"))?;
                            let ty = p
                                .wgsl_ty(self.module)
                                .ok_or_else(|| self.err(span, "неподдерживаемый тип поля"))?;
                            let kind = if p.root == "in" {
                                SgNodeKind::FreeIn { name: p.path, ty }
                            } else {
                                SgNodeKind::FreeGlobal { path: p.full(), ty }
                            };
                            let id = self.push_node(kind, &[]);
                            vals.push(Val::Node(id, 0));
                        }
                    } else {
                        let v = self.lower(*c)?;
                        for i in 0..k {
                            let comp = ["x", "y", "z", "w"][i];
                            let id = self
                                .push_node(SgNodeKind::Swizzle { mask: comp.into() }, &[v.clone()]);
                            vals.push(Val::Node(id, 0));
                        }
                    }
                }
                let id = self.push_node(kind, &vals);
                Ok(Val::Node(id, 0))
            }

            Expression::Binary { op, left, right } => self.binary(*op, *left, *right, span),
            Expression::Unary { op, expr } => {
                let v = self.lower(*expr)?;
                match op {
                    // Отрицания-ноды нет: умножение на −1 (литерал — в
                    // дефолте порта).
                    UnaryOperator::Negate => {
                        let id =
                            self.push_node(SgNodeKind::Multiply, &[Val::Expr("-1.0".into()), v]);
                        Ok(Val::Node(id, 0))
                    }
                    UnaryOperator::LogicalNot => {
                        let id = self.push_node(SgNodeKind::Not, &[v]);
                        Ok(Val::Node(id, 0))
                    }
                    // Битовое отрицание (SG23c): нода эмиттит ~x дословно.
                    UnaryOperator::BitwiseNot => {
                        let id = self.push_node(SgNodeKind::BitwiseNot, &[v]);
                        Ok(Val::Node(id, 0))
                    }
                }
            }
            Expression::Math {
                fun,
                arg,
                arg1,
                arg2,
                ..
            } => self.math(*fun, *arg, *arg1, *arg2, span),
            Expression::Derivative { axis, expr, .. } => {
                let v = self.lower(*expr)?;
                let kind = match axis {
                    DerivativeAxis::X => SgNodeKind::Dpdx,
                    DerivativeAxis::Y => SgNodeKind::Dpdy,
                    DerivativeAxis::Width => SgNodeKind::Fwidth,
                };
                let id = self.push_node(kind, &[v]);
                Ok(Val::Node(id, 0))
            }
            // WGSL select(f, t, cond); порты ноды a=f, b=t, cond.
            Expression::Select {
                condition,
                accept,
                reject,
            } => {
                let f = self.lower(*reject)?;
                let t = self.lower(*accept)?;
                let c = self.lower(*condition)?;
                let id = self.push_node(SgNodeKind::Select, &[f, t, c]);
                Ok(Val::Node(id, 0))
            }
            Expression::Relational { fun, argument } => {
                let v = self.lower(*argument)?;
                let kind = match fun {
                    naga::RelationalFunction::Any => SgNodeKind::Any,
                    naga::RelationalFunction::All => SgNodeKind::All,
                    _ => return Err(self.err(span, "isInf/isNan не выражаются нодами")),
                };
                let id = self.push_node(kind, &[v]);
                Ok(Val::Node(id, 0))
            }

            Expression::As {
                expr,
                kind,
                convert,
            } => {
                // convert=Some — приведение значения (Cast); None — биткаст
                // (SG24d): реинтерпретация битов нодой Bitcast.
                if *kind == ScalarKind::Bool {
                    return Err(self.err(span, "приведение к bool не выражается"));
                }
                let v = self.lower(*expr)?;
                // Векторный операнд — векторная форма конверсии
                // (vec2<f32>(v)); f32(vec) в WGSL невалиден. Для FreeCall
                // текстурных вызовов тип выводится по ресурсу-аргументу.
                let expr_ty = match &self.func.expressions[*expr] {
                    _ => self
                        .texture_call_ty(*expr)
                        .unwrap_or_else(|| self.ty_of(*expr)),
                };
                let ty = match expr_ty {
                    TypeInner::Vector { size, .. } => {
                        let k = scalar_kind_wgsl(*kind)
                            .ok_or_else(|| self.err(span, "неизвестный тип приведения"))?;
                        if *kind == ScalarKind::Bool {
                            format!("vec{}<bool>", size_wgsl(size))
                        } else {
                            format!("vec{}<{}>", size_wgsl(size), k)
                        }
                    }
                    _ => scalar_kind_wgsl(*kind)
                        .ok_or_else(|| self.err(span, "неизвестный тип приведения"))?
                        .to_string(),
                };
                let node = match convert {
                    Some(_) => SgNodeKind::Cast { ty },
                    // bitcast<bool> в WGSL не существует — naga его не даст.
                    None => SgNodeKind::Bitcast { ty },
                };
                let id = self.push_node(node, &[v]);
                Ok(Val::Node(id, 0))
            }
            // Динамическая индексация (SG20d): цепочка доступов → нода
            // FreeAccess с дырками-портами под индексы.
            Expression::Access { .. } => self.access_chain(h, span),
            Expression::Load { pointer, .. }
                if matches!(&self.func.expressions[*pointer], Expression::Access { .. }) =>
            {
                // Чтение ЗНАЧЕНИЯ элемента (point_lights[i]): Load прозрачен.
                self.access_chain(*pointer, span)
            }
            Expression::ImageSample {
                image,
                sampler,
                gather,
                coordinate,
                array_index,
                level,
                depth_ref,
                clamp_to_edge,
                offset,
            } => {
                // Naga IR carries typed texture operands, array indices and
                // explicit derivatives. Preserve their WGSL argument order
                // when lowering the call into a free Shader Graph node.
                if *clamp_to_edge {
                    return Err(self.err(span, "clamp_to_edge-сэмплы не выражаются"));
                }
                let img = self.lower(*image)?;
                let sam = self.lower(*sampler)?;
                let uv = self.lower(*coordinate)?;
                let arr = match array_index {
                    Some(a) => Some(self.lower(*a)?),
                    None => None,
                };
                let is_depth_image = matches!(
                    self.ty_of(*image),
                    TypeInner::Image {
                        class: naga::ImageClass::Depth { .. },
                        ..
                    }
                );
                let (name, mut vals) = self.build_sample_call(
                    span,
                    img,
                    sam,
                    uv,
                    arr,
                    level,
                    *gather,
                    *depth_ref,
                    is_depth_image,
                )?;
                if let Some(h) = offset {
                    let literal = crate::resources::image_offset(self.func, *h)
                        .ok_or_else(|| self.err(span, "unsupported texture offset constant"))?;
                    vals.push(Val::Expr(literal));
                }
                use crate::shader_graph::{SgMipMode as M, SgSampleView as V};
                let view = match self.ty_of(*image) {
                    TypeInner::Image {
                        dim,
                        arrayed,
                        class:
                            ImageClass::Sampled {
                                kind: ScalarKind::Float,
                                multi: false,
                            },
                    } if offset.is_none() && gather.is_none() && depth_ref.is_none() => {
                        match (dim, arrayed) {
                            (ImageDimension::D2, false) => Some(V::D2),
                            (ImageDimension::D2, true) => Some(V::D2Array),
                            (ImageDimension::D3, false) => Some(V::D3),
                            (ImageDimension::Cube, false) => Some(V::Cube),
                            (ImageDimension::Cube, true) => Some(V::CubeArray),
                            _ => None,
                        }
                    }
                    _ => None,
                };
                let kind = if let Some(view) = view {
                    if matches!(view, V::D2Array | V::CubeArray) {
                        // WGSL sampling clamps integer indices. Preserve the imported
                        // source semantics explicitly; native authored nodes diagnose
                        // out-of-range logical indices instead.
                        let node = |l: &mut Self, op: &str, args: &[Val]| {
                            Val::Node(
                                l.push_node(
                                    SgNodeKind::FreeCall {
                                        name: op.into(),
                                        args: args.len() as u32,
                                    },
                                    args,
                                ),
                                0,
                            )
                        };
                        let index = node(self, "f32", &[vals[3].clone()]);
                        let layers = node(self, "textureNumLayers", &[vals[0].clone()]);
                        let count = node(self, "f32", &[layers]);
                        let last = Val::Node(
                            self.push_node(SgNodeKind::Subtract, &[count, Val::Expr("1.0".into())]),
                            0,
                        );
                        vals[3] = node(self, "clamp", &[index, Val::Expr("0.0".into()), last]);
                    }
                    let mip = match level {
                        naga::SampleLevel::Auto => M::Standard,
                        naga::SampleLevel::Zero | naga::SampleLevel::Exact(_) => M::Lod,
                        naga::SampleLevel::Bias(_) => M::Bias,
                        naga::SampleLevel::Gradient { .. } => M::Gradient,
                    };
                    SgNodeKind::SampleImage { view, mip }
                } else {
                    // Offset/gather/depth paths are separate WGSL overloads, not ordinary filtering.
                    SgNodeKind::FreeCall {
                        name: name.into(),
                        args: vals.len() as u32,
                    }
                };
                let id = self.push_node(kind, &vals);
                Ok(Val::Node(id, 0))
            }
            Expression::ImageLoad {
                image,
                coordinate,
                array_index,
                sample,
                level,
            } => {
                // Sampled images use a mip level, MSAA images a sample index,
                // and storage images neither. Array index always follows XY.
                let class = match self.ty_of(*image) {
                    TypeInner::Image { class, .. } => class,
                    _ => return Err(self.err(span, "textureLoad requires an image resource")),
                };
                let is_msaa = matches!(
                    class,
                    naga::ImageClass::Sampled { multi: true, .. }
                        | naga::ImageClass::Depth { multi: true }
                );
                let is_storage = matches!(class, naga::ImageClass::Storage { .. });
                if is_msaa != sample.is_some() {
                    return Err(self.err(
                        span,
                        "textureLoad MSAA sample index is missing or unexpected",
                    ));
                }
                let img = self.lower(*image)?;
                let coord = self.lower(*coordinate)?;
                let mut vals = vec![img, coord];
                if let Some(a) = array_index {
                    vals.push(self.lower(*a)?);
                }
                if let Some(s) = sample {
                    vals.push(self.lower(*s)?);
                } else if !is_storage {
                    let Some(l) = level else {
                        return Err(self.err(span, "textureLoad sampled image requires mip level"));
                    };
                    vals.push(self.lower(*l)?);
                }
                let id = self.push_node(
                    SgNodeKind::FreeCall {
                        name: "textureLoad".into(),
                        args: vals.len() as u32,
                    },
                    &vals,
                );
                Ok(Val::Node(id, 0))
            }
            Expression::ImageQuery { image, query } => {
                let img = self.lower(*image)?;
                let mut vals = vec![img];
                let name = match query {
                    naga::ImageQuery::Size { level } => {
                        if let Some(l) = level {
                            vals.push(self.lower(*l)?);
                        }
                        "textureDimensions"
                    }
                    naga::ImageQuery::NumLevels => "textureNumLevels",
                    naga::ImageQuery::NumLayers => "textureNumLayers",
                    naga::ImageQuery::NumSamples => "textureNumSamples",
                };
                let id = self.push_node(
                    SgNodeKind::FreeCall {
                        name: name.into(),
                        args: vals.len() as u32,
                    },
                    &vals,
                );
                Ok(Val::Node(id, 0))
            }
            Expression::CallResult(f) => {
                // Вызовы собираются в Emit-prepass (build_call) и лежат в
                // memo; сюда попадают только ссылки на результат.
                if let Some(v) = self.memo.get(&h) {
                    return Ok(v.clone());
                }
                let name = self.module.functions[*f]
                    .name
                    .clone()
                    .unwrap_or_else(|| "?".into());
                Err(self.err(span, format!("вызов {name} без result-хэндла")))
            }
            Expression::LocalVariable(_) => {
                Err(self.err(span, "локальные переменные — этап SG20b"))
            }
            Expression::ZeroValue(_) => Err(self.err(span, "zero-value литерал")),
            other => Err(self.err(span, format!("{other:?}"))),
        }
    }

    pub(crate) fn binary(
        &mut self,
        op: BinaryOperator,
        left: naga::Handle<Expression>,
        right: naga::Handle<Expression>,
        _span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let l = self.lower(left)?;
        let r = self.lower(right)?;
        let kind = match op {
            BinaryOperator::Add => SgNodeKind::Add,
            BinaryOperator::Subtract => SgNodeKind::Subtract,
            BinaryOperator::Multiply => SgNodeKind::Multiply,
            BinaryOperator::Divide => SgNodeKind::Divide,
            BinaryOperator::Less => SgNodeKind::Compare { op: SgCmp::Less },
            BinaryOperator::LessEqual => SgNodeKind::Compare {
                op: SgCmp::LessEqual,
            },
            BinaryOperator::Greater => SgNodeKind::Compare { op: SgCmp::Greater },
            BinaryOperator::GreaterEqual => SgNodeKind::Compare {
                op: SgCmp::GreaterEqual,
            },
            BinaryOperator::Equal => SgNodeKind::Compare { op: SgCmp::Equal },
            BinaryOperator::NotEqual => SgNodeKind::Compare {
                op: SgCmp::NotEqual,
            },
            BinaryOperator::LogicalAnd => SgNodeKind::And,
            BinaryOperator::LogicalOr => SgNodeKind::Or,
            // Целые/битовые (SG23c): ноды эмиттят операторы дословно, типы
            // текут текстом (точность проверяет naga при сборке варианта).
            // Имена naga: And/InclusiveOr/ExclusiveOr — битовые.
            BinaryOperator::Modulo => SgNodeKind::Rem,
            BinaryOperator::And => SgNodeKind::BitAnd,
            BinaryOperator::InclusiveOr => SgNodeKind::BitOr,
            BinaryOperator::ExclusiveOr => SgNodeKind::BitXor,
            BinaryOperator::ShiftLeft => SgNodeKind::ShiftLeft,
            BinaryOperator::ShiftRight => SgNodeKind::ShiftRight,
        };
        let id = self.push_node(kind, &[l, r]);
        Ok(Val::Node(id, 0))
    }

    pub(crate) fn math(
        &mut self,
        fun: MathFunction,
        arg: naga::Handle<Expression>,
        arg1: Option<naga::Handle<Expression>>,
        arg2: Option<naga::Handle<Expression>>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let (kind, arity) = match fun {
            MathFunction::Abs => (SgNodeKind::Abs, 1),
            MathFunction::Min => (SgNodeKind::Min, 2),
            MathFunction::Max => (SgNodeKind::Max, 2),
            MathFunction::Clamp => (SgNodeKind::Clamp, 3),
            MathFunction::Saturate => (SgNodeKind::Saturate, 1),
            MathFunction::Cos => (SgNodeKind::Cos, 1),
            MathFunction::Sin => (SgNodeKind::Sin, 1),
            MathFunction::Tan => (SgNodeKind::Tan, 1),
            MathFunction::Acos => (SgNodeKind::Acos, 1),
            MathFunction::Asin => (SgNodeKind::Asin, 1),
            MathFunction::Atan => (SgNodeKind::Atan, 1),
            MathFunction::Atan2 => (SgNodeKind::Atan2, 2),
            MathFunction::Ceil => (SgNodeKind::Ceil, 1),
            MathFunction::Floor => (SgNodeKind::Floor, 1),
            MathFunction::Round => (SgNodeKind::Round, 1),
            MathFunction::Fract => (SgNodeKind::Fract, 1),
            MathFunction::Trunc => (SgNodeKind::Trunc, 1),
            MathFunction::Exp => (SgNodeKind::Exp, 1),
            MathFunction::Exp2 => (SgNodeKind::Exp2, 1),
            MathFunction::Log => (SgNodeKind::Log, 1),
            MathFunction::Log2 => (SgNodeKind::Log2, 1),
            MathFunction::Pow => (SgNodeKind::Power, 2),
            MathFunction::Dot => (SgNodeKind::Dot, 2),
            MathFunction::Cross => (SgNodeKind::Cross, 2),
            MathFunction::Distance => (SgNodeKind::Distance, 2),
            MathFunction::Length => (SgNodeKind::Length, 1),
            MathFunction::Normalize => (SgNodeKind::Normalize, 1),
            MathFunction::Reflect => (SgNodeKind::Reflect, 2),
            MathFunction::Sign => (SgNodeKind::Sign, 1),
            MathFunction::Mix => (SgNodeKind::Lerp, 3),
            MathFunction::Step => (SgNodeKind::Step, 2),
            MathFunction::SmoothStep => (SgNodeKind::SmoothStep, 3),
            MathFunction::Sqrt => (SgNodeKind::Sqrt, 1),
            MathFunction::InverseSqrt => (SgNodeKind::InverseSqrt, 1),
            // Матричные функции (SG24d): матрицы — скаляры-заглушки, типы
            // проверяет naga. inverse во фронте WGSL naga 30 отсутствует.
            MathFunction::Transpose => (SgNodeKind::MatTranspose, 1),
            MathFunction::Determinant => (SgNodeKind::MatDeterminant, 1),
            _ => return Err(self.err(span, format!("функция {fun:?} не выражается нодами"))),
        };
        let mut vals = vec![self.lower(arg)?];
        for a in [arg1, arg2] {
            if vals.len() >= arity {
                break;
            }
            let Some(a) = a else {
                return Err(self.err(span, "не хватает аргументов вызова"));
            };
            vals.push(self.lower(a)?);
        }
        let id = self.push_node(kind, &vals);
        Ok(Val::Node(id, 0))
    }

    /// Тип выражения (для компонентных доступов над значениями) — вывод по
    /// формам, которые лоузер вообще понимает.
    pub(crate) fn ty_of(&self, h: naga::Handle<Expression>) -> TypeInner {
        let f32s = naga::Scalar {
            kind: ScalarKind::Float,
            width: 4,
        };
        match &self.func.expressions[h] {
            Expression::Literal(l) => TypeInner::Scalar(match l {
                naga::Literal::F32(_) | naga::Literal::AbstractFloat(_) => f32s,
                naga::Literal::Bool(_) => naga::Scalar {
                    kind: ScalarKind::Bool,
                    width: 1,
                },
                naga::Literal::I32(_) | naga::Literal::AbstractInt(_) => naga::Scalar {
                    kind: ScalarKind::Sint,
                    width: 4,
                },
                _ => naga::Scalar {
                    kind: ScalarKind::Uint,
                    width: 4,
                },
            }),
            Expression::Constant(c) => self.module.types[self.module.constants[*c].ty]
                .inner
                .clone(),
            Expression::Compose { ty, .. } => self.module.types[*ty].inner.clone(),
            Expression::Splat { size, value } => match self.ty_of(*value) {
                TypeInner::Scalar(s) => TypeInner::Vector {
                    size: *size,
                    scalar: s,
                },
                other => other,
            },
            Expression::CallResult(_) => {
                // Тип по созданному узлу: FreeCall — из IR-сигнатуры,
                // FunctionCall — из пина out.
                match self.memo.get(&h) {
                    Some(Val::Node(id, 0)) => {
                        let Some(n) = self.nodes.iter().find(|n| n.id == *id) else {
                            return TypeInner::Scalar(f32s);
                        };
                        match &n.kind {
                            SgNodeKind::FreeCall { .. } => match self.call_tys.get(id) {
                                Some(t) => self.module.types[*t].inner.clone(),
                                None => self.texture_call_ty(h).unwrap_or(TypeInner::Scalar(f32s)),
                            },
                            SgNodeKind::FunctionCall { rets, .. } => rets
                                .first()
                                .and_then(|p| wgsl_ty_to_inner(&p.ty))
                                .unwrap_or(TypeInner::Scalar(f32s)),
                            _ => TypeInner::Scalar(f32s),
                        }
                    }
                    _ => TypeInner::Scalar(f32s),
                }
            }
            Expression::Swizzle { size, vector, .. } => match self.ty_of(*vector) {
                TypeInner::Vector { scalar, .. } | TypeInner::Scalar(scalar) => TypeInner::Vector {
                    size: *size,
                    scalar,
                },
                other => other,
            },
            // Динамическая индексация: элемент массива/вектора.
            Expression::Access { base, .. } => {
                let base_inner = match self.ty_of(*base) {
                    TypeInner::Pointer { base: b, .. } => self.module.types[b].inner.clone(),
                    other => other,
                };
                match base_inner {
                    TypeInner::Array { base, .. } => self.module.types[base].inner.clone(),
                    TypeInner::Vector { scalar, .. } => TypeInner::Scalar(scalar),
                    other => other,
                }
            }
            Expression::AccessIndex { base, index } => {
                // База может быть указателем (локальный var).
                let base_inner = match self.ty_of(*base) {
                    TypeInner::Pointer { base: b, .. } => self.module.types[b].inner.clone(),
                    other => other,
                };
                match base_inner {
                    TypeInner::Struct { members, .. } => {
                        self.module.types[members[*index as usize].ty].inner.clone()
                    }
                    TypeInner::Matrix {
                        columns, scalar, ..
                    } => TypeInner::Vector {
                        size: columns,
                        scalar,
                    },
                    // Компонента вектора — скаляр (frame.params.x).
                    TypeInner::Vector { scalar, .. } => TypeInner::Scalar(scalar),
                    TypeInner::Array { base, .. } => self.module.types[base].inner.clone(),
                    other => other,
                }
            }
            Expression::Load { pointer } => match self.ty_of(*pointer) {
                TypeInner::Pointer { base, .. } => self.module.types[base].inner.clone(),
                other => other,
            },
            Expression::GlobalVariable(g) => {
                let gv = &self.module.global_variables[*g];
                self.module.types[gv.ty].inner.clone()
            }
            Expression::FunctionArgument(i) => self.module.types
                [self.func.arguments[*i as usize].ty]
                .inner
                .clone(),
            // Локальный var в выражении — указатель (Load снимает обёртку).
            Expression::LocalVariable(lv) => TypeInner::Pointer {
                base: self.func.local_variables[*lv].ty,
                space: naga::AddressSpace::Function,
            },
            Expression::As { expr, kind, .. } => {
                let scalar = naga::Scalar {
                    kind: *kind,
                    width: 4,
                };
                match self.ty_of(*expr) {
                    TypeInner::Vector { size, .. } => TypeInner::Vector { size, scalar },
                    _ => TypeInner::Scalar(scalar),
                }
            }
            // Текстурные вызовы (SG20d): тип из ресурса-аргумента (для
            // векторных форм конверсий над результатом).

            // (FreeCall-ноды создаются импортёром напрямую — их IR-тип
            // восстанавливается ниже по ресурсу при нужде; здесь заглушка.)
            // Арифметика: доминирующая ширина операндов; сравнения — bool.
            Expression::Binary { op, left, right } => {
                let (l, r) = (self.ty_of(*left), self.ty_of(*right));
                let dom = match (&l, &r) {
                    (TypeInner::Vector { size, scalar }, _) => TypeInner::Vector {
                        size: *size,
                        scalar: *scalar,
                    },
                    (_, TypeInner::Vector { size, scalar }) => TypeInner::Vector {
                        size: *size,
                        scalar: *scalar,
                    },
                    (TypeInner::Scalar(s), _) => TypeInner::Scalar(*s),
                    _ => TypeInner::Scalar(f32s),
                };
                match op {
                    BinaryOperator::Equal
                    | BinaryOperator::NotEqual
                    | BinaryOperator::Less
                    | BinaryOperator::LessEqual
                    | BinaryOperator::Greater
                    | BinaryOperator::GreaterEqual => TypeInner::Scalar(naga::Scalar {
                        kind: ScalarKind::Bool,
                        width: 1,
                    }),
                    _ => dom,
                }
            }
            Expression::Unary { op, expr } => match op {
                UnaryOperator::LogicalNot => TypeInner::Scalar(naga::Scalar {
                    kind: ScalarKind::Bool,
                    width: 1,
                }),
                _ => self.ty_of(*expr),
            },
            Expression::Math { fun, arg, .. } => {
                let arg_ty = self.ty_of(*arg);
                match fun {
                    MathFunction::Dot | MathFunction::Distance | MathFunction::Length => {
                        TypeInner::Scalar(f32s)
                    }
                    MathFunction::Cross => match arg_ty {
                        TypeInner::Vector { scalar, .. } => TypeInner::Vector {
                            size: VectorSize::Tri,
                            scalar,
                        },
                        _ => TypeInner::Vector {
                            size: VectorSize::Tri,
                            scalar: f32s,
                        },
                    },
                    _ => arg_ty,
                }
            }
            Expression::Select { accept, .. } => self.ty_of(*accept),
            Expression::Derivative { expr, .. } => self.ty_of(*expr),
            Expression::Relational { .. } => TypeInner::Scalar(naga::Scalar {
                kind: ScalarKind::Bool,
                width: 1,
            }),
            _ => TypeInner::Scalar(f32s),
        }
    }
}

/// Строка WGSL-типа → TypeInner (для типов пинов функций).
pub(crate) fn wgsl_ty_to_inner(ty: &str) -> Option<TypeInner> {
    Some(match ty {
        "f32" => TypeInner::Scalar(naga::Scalar {
            kind: ScalarKind::Float,
            width: 4,
        }),
        "i32" => TypeInner::Scalar(naga::Scalar {
            kind: ScalarKind::Sint,
            width: 4,
        }),
        "u32" => TypeInner::Scalar(naga::Scalar {
            kind: ScalarKind::Uint,
            width: 4,
        }),
        "vec2f" => TypeInner::Vector {
            size: naga::VectorSize::Bi,
            scalar: naga::Scalar {
                kind: ScalarKind::Float,
                width: 4,
            },
        },
        "vec3f" => TypeInner::Vector {
            size: naga::VectorSize::Tri,
            scalar: naga::Scalar {
                kind: ScalarKind::Float,
                width: 4,
            },
        },
        "vec4f" => TypeInner::Vector {
            size: naga::VectorSize::Quad,
            scalar: naga::Scalar {
                kind: ScalarKind::Float,
                width: 4,
            },
        },
        _ => return None,
    })
}

pub(crate) fn kind_scalar(k: ScalarKind) -> naga::Scalar {
    naga::Scalar { kind: k, width: 4 }
}

pub(crate) fn node_of_val(v: &Val) -> u64 {
    match v {
        Val::Node(id, _) => *id,
        Val::Expr(_) => panic!("node_of_val на выражении"),
    }
}

pub(crate) fn component_char(c: SwizzleComponent) -> &'static str {
    ["x", "y", "z", "w"][c as usize % 4]
}

/// Продолжение пути членом: «pos» → «pos.x», «» → «uv», «arr» → «arr[2]».
pub(crate) fn extend_member(path: &str, member: &str) -> String {
    if path.is_empty() {
        member.trim_matches(['[', ']']).to_string()
    } else if member.starts_with('[') {
        format!("{path}{member}")
    } else {
        format!("{path}.{member}")
    }
}

impl<'a> FreeLower<'a> {
    pub(crate) fn and_val(&mut self, a: Val, b: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::And, &[a, b]), 0)
    }

    pub(crate) fn not_val(&mut self, a: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::Not, &[a]), 0)
    }

    /// select(f, t, cond): cond ? t : f — порядок портов ноды Select.
    pub(crate) fn select_val(&mut self, f: Val, t: Val, cond: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::Select, &[f, t, cond]), 0)
    }

    /// Блок стейтментов → pending'и возвратов (условия относительны входа
    /// в блок); self.state мутирует присваиваниями var. Лестницы if/return
    /// превращаются в цепочки select (SG20b): обе ветви считаются всегда —
    /// семантика производных может отличаться от исходной (значение
    /// отброшенной ветви не используется).
    /// Вид ноды по id (для матчинга форм аккумулятора).
    pub(crate) fn node_kind(&self, node: u64) -> SgNodeKind {
        self.nodes
            .iter()
            .find(|n| n.id == node)
            .map(|n| n.kind.clone())
            .expect("node_kind: нет ноды")
    }

    /// Аргумент ноды (ребро или дефолт) — для распознавания форм
    /// аккумулятора цикла.
    pub(crate) fn node_arg(&self, node: u64, port: u32) -> Option<Val> {
        if let Some(e) = self
            .edges
            .iter()
            .find(|e| e.to_node == node && e.to_port == port)
        {
            return Some(Val::Node(e.from_node, e.from_port));
        }
        let n = self.nodes.iter().find(|n| n.id == node)?;
        let ports = n.kind.inputs();
        let p = ports.get(port as usize)?;
        // Дефолты во время обхода живут в self.defaults (в узлы они
        // переносятся после lowering — node_arg зовётся ДО этого).
        let d = self
            .defaults
            .get(&node)
            .and_then(|m| m.get(&p.name))
            .cloned()
            .unwrap_or_else(|| p.default.to_string());
        Some(Val::Expr(d))
    }

    /// Нода данного вида (Add/Min/Max) с операндом side на одной из сторон.
    pub(crate) fn is_bin_with_kind(&self, node: &Val, op: &SgNodeKind, side: &Val) -> bool {
        let Val::Node(id, _) = node else { return false };
        let Some(n) = self.nodes.iter().find(|n| n.id == *id) else {
            return false;
        };
        if std::mem::discriminant(&n.kind) != std::mem::discriminant(op) {
            return false;
        }
        self.node_arg(*id, 0).as_ref() == Some(side) || self.node_arg(*id, 1).as_ref() == Some(side)
    }

    /// Второй операнд бинарной ноды (не side).
    pub(crate) fn other_arg(&self, node: u64, side: &Val) -> Option<Val> {
        let a0 = self.node_arg(node, 0)?;
        if a0 == *side {
            self.node_arg(node, 1)
        } else {
            Some(a0)
        }
    }

    /// Цепочка доступов с динамикой (SG20d) → нода FreeAccess: статические
    /// члены запекаются в путь, каждый индекс — дырка {k} и ребро.
    pub(crate) fn access_chain(
        &mut self,
        h: naga::Handle<Expression>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let mut segs: Vec<String> = Vec::new();
        let mut args: Vec<Val> = Vec::new();
        self.flatten_access(h, &mut segs, &mut args)
            .ok_or_else(|| self.err(span, "цепочка доступов не распознана"))?;
        let id = self.push_node(
            SgNodeKind::FreeAccess {
                path: path_from_segments(&segs),
            },
            &args,
        );
        Ok(Val::Node(id, 0))
    }

    /// Цель записи (SG21d): путь с дырками {k} + значения дырок по порядку.
    /// Корень обязан быть ресурсом/глобалом (flatten_access иначе не
    /// распознаёт цепочку).
    pub(crate) fn access_target(
        &mut self,
        h: naga::Handle<Expression>,
    ) -> Option<(String, Vec<Val>)> {
        let mut segs: Vec<String> = Vec::new();
        let mut args: Vec<Val> = Vec::new();
        self.flatten_access(h, &mut segs, &mut args)?;
        Some((path_from_segments(&segs), args))
    }

    /// Новая нода FreeAccess с путём базовой + член (те же дырки-рёбра).
    pub(crate) fn extend_free_access(&mut self, base_id: u64, member: &str) -> u64 {
        let Some(base) = self.nodes.iter().find(|n| n.id == base_id) else {
            unreachable!("extend_free_access: нет базы")
        };
        let SgNodeKind::FreeAccess { path } = &base.kind else {
            unreachable!("extend_free_access: база не FreeAccess")
        };
        let id = self.push_node(
            SgNodeKind::FreeAccess {
                path: format!("{path}.{member}"),
            },
            &[],
        );
        let holes: Vec<SgEdge> = self
            .edges
            .iter()
            .filter(|e| e.to_node == base_id)
            .copied()
            .collect();
        for e in holes {
            self.edges.push(SgEdge {
                from_node: e.from_node,
                from_port: e.from_port,
                to_node: id,
                to_port: e.to_port,
            });
        }
        id
    }

    /// Сегменты цепочки сверху вниз: текст-корень/члены, «[HOLE]» — индекс.
    pub(crate) fn flatten_access(
        &mut self,
        h: naga::Handle<Expression>,
        segs: &mut Vec<String>,
        args: &mut Vec<Val>,
    ) -> Option<()> {
        match &self.func.expressions[h].clone() {
            Expression::AccessIndex { base, index } => {
                self.flatten_access(*base, segs, args)?;
                // Тип базы: ty_of (Pointer разворачивается) — работает и для
                // динамического доступа (pl.pos_radius при pl = point_lights[i]).
                let base_inner = match self.ty_of(*base) {
                    TypeInner::Pointer { base: b, .. } => self.module.types[b].inner.clone(),
                    other => other,
                };
                let member = match &base_inner {
                    TypeInner::Struct { members, .. } => {
                        members.get(*index as usize)?.name.clone()?
                    }
                    TypeInner::Vector { size, .. } => {
                        if *index as usize >= size_len(*size) {
                            return None;
                        }
                        ["x", "y", "z", "w"][*index as usize].to_string()
                    }
                    TypeInner::Matrix { columns, .. } => {
                        if *index >= *columns as u32 {
                            return None;
                        }
                        format!("c{index}")
                    }
                    TypeInner::Array { .. } => format!("[{index}]"),
                    _ => return None,
                };
                if member.starts_with('[') {
                    segs.push(member);
                } else {
                    segs.push(format!(".{member}"));
                }
                Some(())
            }
            Expression::Swizzle {
                size,
                vector,
                pattern,
            } => {
                self.flatten_access(*vector, segs, args)?;
                let mask: String = pattern[..size_len(*size)]
                    .iter()
                    .map(|c| component_char(*c))
                    .collect();
                segs.push(format!(".{mask}"));
                Some(())
            }
            Expression::Access { base, index } => {
                self.flatten_access(*base, segs, args)?;
                let v = self.lower(*index).ok()?;
                args.push(v);
                segs.push("[HOLE]".into());
                Some(())
            }
            Expression::Load { pointer } => self.flatten_access(*pointer, segs, args),
            Expression::FunctionArgument(0) => {
                segs.push("in".into());
                Some(())
            }
            Expression::GlobalVariable(g) => {
                // Корень цепи: любой именованный ресурс (текстура — значение,
                // буфер — только под индексом; голый корень flatten не
                // возвращает: он зовётся только с Access/AccessIndex сверху).
                let gv = &self.module.global_variables[*g];
                let name = gv.name.clone()?;
                segs.push(name);
                Some(())
            }
            _ => None,
        }
    }

    /// Тип результата текстурного FreeCall-вызова (для векторных конверсий
    /// vecNf(vecNu) над его результатом): по ресурсу-аргументу.
    /// Сборка сэмпл-вызова (П.3b): имя WGSL-функции и аргументы в её
    /// порядке (проверено валидатором naga 30). Формы:
    /// textureSample/Level/Bias (bias ПОСЛЕ координат), textureGather
    /// (компонента ПЕРВАЯ у цветных), textureSampleCompare[Level] и
    /// textureGatherCompare (координаты ТРЕТЬИ, depth_ref четвёртый,
    /// у Level целый LOD пятым).
    #[allow(clippy::too_many_arguments)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn build_sample_call(
        &mut self,
        span: naga::Span,
        img: Val,
        sam: Val,
        uv: Val,
        arr: Option<Val>,
        level: &naga::SampleLevel,
        gather: Option<naga::SwizzleComponent>,
        depth_ref: Option<naga::Handle<Expression>>,
        is_depth_image: bool,
    ) -> Result<(&'static str, Vec<Val>), Unsupported> {
        // Явный уровень сэмпла (для Level-форм); Bias-выражение отдельно.
        let exact = |me: &mut Self, l: &naga::SampleLevel| -> Result<Option<Val>, Unsupported> {
            Ok(match l {
                naga::SampleLevel::Zero => Some(Val::Expr("0.0".into())),
                naga::SampleLevel::Exact(e) => Some(me.lower(*e)?),
                _ => None,
            })
        };
        if let Some(g) = gather {
            // Компонента gather — не выражение, а перечисление (SwizzleComponent):
            // индекс 0..3 литералом. Уровня у gather нет (textureGatherLevel
            // не существует в naga) — поле IR игнорируется.
            if depth_ref.is_some() {
                // Depth texture array overloads take the array index
                // before the comparison reference.
                let dr = self.lower(depth_ref.expect("проверено выше"))?;
                let mut vals = vec![img, sam, uv];
                if let Some(a) = arr {
                    vals.push(a);
                }
                vals.push(dr);
                return Ok(("textureGatherCompare", vals));
            }
            let mut vals = if is_depth_image {
                vec![img, sam, uv]
            } else {
                vec![
                    Val::Expr(format!("{}i", swizzle_component_index(g))),
                    img,
                    sam,
                    uv,
                ]
            };
            if let Some(a) = arr {
                vals.push(a);
            }
            return Ok(("textureGather", vals));
        }
        if let Some(dr) = depth_ref {
            let dr = self.lower(dr)?;
            // Array index precedes the comparison reference for depth arrays.
            let mut vals = vec![img, sam, uv];
            if let Some(a) = arr {
                vals.push(a);
            }
            vals.push(dr);
            return match level {
                naga::SampleLevel::Auto => Ok(("textureSampleCompare", vals)),
                naga::SampleLevel::Zero => Ok(("textureSampleCompareLevel", vals)),
                _ => Err(self.err(
                    span,
                    "depth comparison only supports implicit LOD or level zero",
                )),
            };
        }
        // For array textures WGSL requires array_index before LOD, bias
        // or gradient operands. Keep the Naga distinction between all three.
        let mut vals = vec![img, sam, uv];
        if let Some(a) = arr {
            vals.push(a);
        }
        match level {
            naga::SampleLevel::Auto => Ok(("textureSample", vals)),
            naga::SampleLevel::Zero | naga::SampleLevel::Exact(_) => {
                vals.push(exact(self, level)?.expect("Zero/Exact дают уровень"));
                Ok(("textureSampleLevel", vals))
            }
            naga::SampleLevel::Bias(b) => {
                vals.push(self.lower(*b)?);
                Ok(("textureSampleBias", vals))
            }
            naga::SampleLevel::Gradient { x, y } => {
                vals.push(self.lower(*x)?);
                vals.push(self.lower(*y)?);
                Ok(("textureSampleGrad", vals))
            }
        }
    }

    /// Resolve image operation result types directly from Naga's typed IR,
    /// not from generated FreeCall node names or the first argument's name.
    pub(crate) fn texture_call_ty(&self, h: naga::Handle<Expression>) -> Option<TypeInner> {
        let expr = &self.func.expressions[h];
        let image = match expr {
            Expression::ImageSample { image, .. }
            | Expression::ImageLoad { image, .. }
            | Expression::ImageQuery { image, .. } => *image,
            _ => return None,
        };
        let TypeInner::Image { dim, class, .. } = self.ty_of(image) else {
            return None;
        };
        let u32_scalar = naga::Scalar {
            kind: ScalarKind::Uint,
            width: 4,
        };
        if let Expression::ImageQuery { query, .. } = expr {
            return Some(match query {
                naga::ImageQuery::Size { .. } => match dim {
                    ImageDimension::D1 => TypeInner::Scalar(u32_scalar),
                    ImageDimension::D2 | ImageDimension::Cube => TypeInner::Vector {
                        size: naga::VectorSize::Bi,
                        scalar: u32_scalar,
                    },
                    ImageDimension::D3 => TypeInner::Vector {
                        size: naga::VectorSize::Tri,
                        scalar: u32_scalar,
                    },
                },
                naga::ImageQuery::NumLevels
                | naga::ImageQuery::NumLayers
                | naga::ImageQuery::NumSamples => TypeInner::Scalar(u32_scalar),
            });
        }
        let sample_scalar = match &class {
            ImageClass::Depth { .. } => kind_scalar(ScalarKind::Float),
            ImageClass::Sampled { kind, .. } => kind_scalar(*kind),
            ImageClass::Storage { format, .. } => {
                use naga::StorageFormat as F;
                let kind = match format {
                    F::R8Sint
                    | F::R16Sint
                    | F::R32Sint
                    | F::Rg8Sint
                    | F::Rg16Sint
                    | F::Rg32Sint
                    | F::Rgba8Sint
                    | F::Rgba16Sint
                    | F::Rgba32Sint => ScalarKind::Sint,
                    F::R8Uint
                    | F::R16Uint
                    | F::R32Uint
                    | F::Rg8Uint
                    | F::Rg16Uint
                    | F::Rg32Uint
                    | F::Rgba8Uint
                    | F::Rgba16Uint
                    | F::Rgba32Uint => ScalarKind::Uint,
                    _ => ScalarKind::Float,
                };
                kind_scalar(kind)
            }
            ImageClass::External => return None,
        };
        let scalar_result = matches!(
            expr,
            Expression::ImageSample {
                depth_ref: Some(_),
                gather: None,
                ..
            }
        ) || (matches!(class, ImageClass::Depth { .. })
            && !matches!(
                expr,
                Expression::ImageSample {
                    gather: Some(_),
                    ..
                }
            ));
        if scalar_result {
            Some(TypeInner::Scalar(sample_scalar))
        } else {
            Some(TypeInner::Vector {
                size: naga::VectorSize::Quad,
                scalar: sample_scalar,
            })
        }
    }

    /// Локальная переменная из выражения-указателя.
    pub(crate) fn local_of(
        &self,
        h: naga::Handle<Expression>,
    ) -> Result<naga::Handle<naga::LocalVariable>, Unsupported> {
        match &self.func.expressions[h] {
            Expression::LocalVariable(lv) => Ok(*lv),
            Expression::Load { pointer } => self.local_of(*pointer),
            _ => Err(Unsupported {
                span: naga::Span::UNDEFINED,
                text: "ожидалась локальная переменная".into(),
            }),
        }
    }

    /// Локалы, присваиваемые в стейтментах (рекурсивно; вложенный цикл —
    /// ошибка: вложенные for в v0 не выражаются).
    pub(crate) fn scan_stored(
        &self,
        stmts: &[(naga::Statement, naga::Span)],
        out: &mut Vec<naga::Handle<naga::LocalVariable>>,
        span: naga::Span,
    ) -> Result<(), Unsupported> {
        for (st, sp) in stmts {
            match st {
                naga::Statement::Store { pointer, .. } => {
                    let lv = self.local_of(*pointer)?;
                    // Анонимные локалы — временные short-circuit &&/|| naga,
                    // не аккумуляторы.
                    if self.func.local_variables[lv].name.is_some() {
                        out.push(lv);
                    }
                }
                naga::Statement::If { accept, reject, .. } => {
                    let a: Vec<_> = accept.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
                    let r: Vec<_> = reject.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
                    self.scan_stored(&a, out, span)?;
                    self.scan_stored(&r, out, span)?;
                }
                naga::Statement::Block(b) => {
                    let inner: Vec<_> = b.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
                    self.scan_stored(&inner, out, span)?;
                }
                naga::Statement::Emit(_) => {}
                naga::Statement::Loop { .. } => {
                    return Err(self.err(*sp, "вложенные циклы не выражаются (SG20c)"));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Рукав цикла (SG20c): C-style for из naga IR —
    /// body = [If{ cond: i < limit, accept: [], reject: [Break] }, ..rest],
    /// continuing = [Store{ i, i + 1 }]. Аккумулятор — единственная var,
    /// меняющаяся в теле; формы: acc += X, min/max(acc, X), select-версия
    /// (условное накопление) → тело select(0, X, c).
    pub(crate) fn lower_loop(
        &mut self,
        body: &naga::Block,
        continuing: &naga::Block,
        span: naga::Span,
    ) -> Result<(), Unsupported> {
        // ── гвард: первый стейтмент тела ──
        let stmts: Vec<(naga::Statement, naga::Span)> =
            body.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
        // Перед гвардом могут быть Emit-диапазоны (вычисление условия).
        let mut guard_idx = 0;
        while guard_idx < stmts.len() && matches!(stmts[guard_idx].0, naga::Statement::Emit(_)) {
            guard_idx += 1;
        }
        let Some((
            naga::Statement::If {
                condition,
                accept,
                reject,
            },
            _,
        )) = stmts.get(guard_idx)
        else {
            return Err(self.err(span, "цикл без if-гварда — только C-style for"));
        };
        if !accept.is_empty() {
            return Err(self.err(span, "гвард цикла с телом accept-ветки"));
        }
        let rej: Vec<&naga::Statement> = reject.span_iter().map(|(s, _)| s).collect();
        if rej.len() != 1 || !matches!(rej[0], naga::Statement::Break) {
            return Err(self.err(span, "гвард цикла не формы «if (…) break»"));
        }
        let (induction, limit, less_eq) = match &self.func.expressions[*condition] {
            Expression::Binary {
                op: naga::BinaryOperator::Less,
                left,
                right,
            } => (self.local_of(*left)?, *right, false),
            Expression::Binary {
                op: naga::BinaryOperator::LessEqual,
                left,
                right,
            } => (self.local_of(*left)?, *right, true),
            _ => {
                return Err(self.err(span, "условие цикла не формы «i < limit»"));
            }
        };
        // ── инкремент индукции: в continuing (C-style for) или в конце
        //    тела (while-форма, SG24d: `while (i < n) { …; i++; }` — naga
        //    кладёт инкремент в body, continuing пуст) ──
        let mut rest: Vec<(naga::Statement, naga::Span)> = stmts[guard_idx + 1..].to_vec();
        // naga заворачивает остаток тела в одиночный Block — распаковываем
        // до поиска инкремента (обе формы цикла).
        if rest.len() == 1 {
            if let naga::Statement::Block(inner) = &rest[0].0 {
                rest = inner.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
            }
        }
        let cont: Vec<(naga::Statement, naga::Span)> = continuing
            .span_iter()
            .map(|(s, sp)| (s.clone(), *sp))
            .collect();
        let stores: Vec<&(naga::Statement, naga::Span)> = cont
            .iter()
            .filter(|(st, _)| !matches!(st, naga::Statement::Emit(_)))
            .collect();
        let (inc_pointer, inc_value) = if stores.is_empty() {
            // while-форма: инкремент ищем в теле — именно индукции (там же
            // бывают Store аккумулятора и прочих локалов).
            let mut found = None;
            for (pos, (st, _)) in rest.iter().enumerate() {
                let naga::Statement::Store { pointer, .. } = st else {
                    continue;
                };
                match self.local_of(*pointer) {
                    Ok(l) if l == induction => {
                        found = Some(pos);
                        break;
                    }
                    _ => continue,
                }
            }
            let pos = found.ok_or_else(|| self.err(span, "while-цикл без инкремента индукции"))?;
            let (st, sp) = rest.remove(pos);
            let naga::Statement::Store { pointer, value } = st else {
                return Err(self.err(sp, "инкремент не распознан"));
            };
            (pointer, value)
        } else {
            let [(naga::Statement::Store { pointer, value }, _)] = stores.as_slice() else {
                return Err(self.err(span, "continuing цикла — не один инкремент"));
            };
            (*pointer, *value)
        };
        let inc_local = self.local_of(inc_pointer)?;
        if inc_local != induction {
            return Err(self.err(span, "инкремент не индукционной переменной"));
        }
        let step_one = match &self.func.expressions[inc_value] {
            Expression::Binary {
                op: naga::BinaryOperator::Add,
                left: _,
                right,
            } => matches!(
                &self.func.expressions[*right],
                Expression::Literal(naga::Literal::U32(1))
                    | Expression::Literal(naga::Literal::I32(1))
                    | Expression::Literal(naga::Literal::F32(1.0))
                    | Expression::Literal(naga::Literal::AbstractInt(1))
            ),
            _ => false,
        };
        if !step_one {
            return Err(self.err(span, "шаг цикла — только 1"));
        }

        // ── старт индукции = 0 (индекс Loop-ноды идёт с нуля) ──
        let start = self.state.get(&induction).cloned();
        let start_zero = matches!(
            start.as_ref(),
            Some(Val::Expr(s)) if matches!(s.as_str(), "0" | "0u" | "0i" | "0.0")
        );
        if !start_zero {
            return Err(self.err(span, "начало цикла — только 0"));
        }
        // ── count: скаляр; целый limit — через Cast f32 ──
        // Шаблонная шапка экспорта оборачивает счётчик в u32(max(E, 0.0)):
        // при реимпорте разматываем её, иначе обёртки плодятся каждый цикл.
        let limit_src = match &self.func.expressions[limit] {
            Expression::As {
                expr,
                kind: ScalarKind::Uint,
                convert: Some(_),
            } => match &self.func.expressions[*expr] {
                Expression::Math {
                    fun: MathFunction::Max,
                    arg,
                    arg1: Some(arg1),
                    ..
                } => {
                    if matches!(
                        &self.func.expressions[*arg1],
                        Expression::Literal(naga::Literal::F32(0.0))
                            | Expression::Literal(naga::Literal::AbstractInt(0))
                    ) {
                        *arg
                    } else {
                        limit
                    }
                }
                _ => limit,
            },
            _ => limit,
        };
        let limit_val = self.lower(limit_src)?;
        let count_val = match self.ty_of(limit_src) {
            TypeInner::Scalar(sc)
                if sc.kind != ScalarKind::Float && sc.kind != ScalarKind::Bool =>
            {
                let mut_val = if less_eq {
                    // i <= limit → count = limit + 1 (абстрактная 1).
                    let id = self.push_node(SgNodeKind::Add, &[limit_val, Val::Expr("1".into())]);
                    Val::Node(id, 0)
                } else {
                    limit_val
                };
                let id = self.push_node(SgNodeKind::Cast { ty: "f32".into() }, &[mut_val]);
                Val::Node(id, 0)
            }
            _ => {
                let mut_val = if less_eq {
                    let id = self.push_node(SgNodeKind::Add, &[limit_val, Val::Expr("1.0".into())]);
                    Val::Node(id, 0)
                } else {
                    limit_val
                };
                mut_val
            }
        };

        // ── mid-body break (SG25): «if (c) { break; }» в конце тела —
        //    предикат cont = !c (итерация с cont=false не сворачивается и
        //    завершает цикл). Условие лоузерится ПОСЛЕ подстановки
        //    индукции/prev-портов аккумуляторов. ──
        let mut breakable = false;
        let mut break_cond: Option<naga::Handle<naga::Expression>> = None;
        {
            let mut found: Option<usize> = None;
            for (pos, (st, _)) in rest.iter().enumerate() {
                let naga::Statement::If {
                    condition: _,
                    accept,
                    reject,
                } = st
                else {
                    continue;
                };
                let accs_stmts: Vec<&naga::Statement> =
                    accept.span_iter().map(|(s, _)| s).collect();
                let rej: Vec<&naga::Statement> = reject.span_iter().map(|(s, _)| s).collect();
                if rej.is_empty()
                    && accs_stmts.len() == 1
                    && matches!(accs_stmts[0], naga::Statement::Break)
                {
                    found = Some(pos);
                    break;
                }
            }
            if let Some(pos) = found {
                // После break допустимы только вычисления выражений (Emit) и
                // записи аккумуляторов (это свёртка — cont её и так гасит);
                // прочие эффекты после break не выражаются честно.
                let mut stored: Vec<naga::Handle<naga::LocalVariable>> = Vec::new();
                self.scan_stored(&rest, &mut stored, span)?;
                let mut cand_h: Vec<_> = stored.into_iter().filter(|h| *h != induction).collect();
                cand_h.dedup();
                let tail_ok = rest[pos + 1..].iter().all(|(st, _)| match st {
                    naga::Statement::Emit(_) => true,
                    naga::Statement::Store { pointer, .. } => {
                        matches!(self.local_of(*pointer), Ok(l) if cand_h.contains(&l))
                    }
                    _ => false,
                });
                if !tail_ok {
                    return Err(self.err(
                        span,
                        "break в теле цикла — только перед свёрткой аккумуляторов",
                    ));
                }
                if let naga::Statement::If { condition, .. } = &rest[pos].0 {
                    break_cond = Some(*condition);
                }
                breakable = true;
                rest.remove(pos);
            }
        }

        // ── тело: аккумуляторы — var'ы, ПРИСВАИВАЕМЫЕ в теле (кроме
        //    индукции). Определяем сканом Store ДО обхода, чтобы ссылки на
        //    них внутри тела видели prev-порты цикла (SG25: shift-регистры).
        //    Голое присваивание без чтения — fold Set. ──
        let mut stored: Vec<naga::Handle<naga::LocalVariable>> = Vec::new();
        self.scan_stored(&rest, &mut stored, span)?;
        let mut accs_h: Vec<_> = stored.into_iter().filter(|h| *h != induction).collect();
        accs_h.dedup();
        let m = accs_h.len();
        if m == 0 || m > crate::shader_graph::MAX_LOOP_ACCS as usize {
            return Err(self.err(
                span,
                format!(
                    "тело цикла должно накапливать 1..{} переменных (присваивается {m})",
                    crate::shader_graph::MAX_LOOP_ACCS
                ),
            ));
        }
        // ── нода цикла: fold уточняется после разбора тела ──
        // init-порты — старт АККУМУЛЯТОРОВ (не индукции!): плейсхолдеры,
        // патчатся после разбора тела.
        let loop_id = self.push_node(
            SgNodeKind::RepeatCore {
                fold: crate::shader_graph::SgFold::Add,
                accs: m as u32,
                breakable,
            },
            &[
                count_val,
                Val::Expr("0.0".into()),
                Val::Expr("__body__".into()),
            ],
        );
        // ── индекс для тела: целый локал — через Cast (порт index = m). ──
        let idx_f32 = Val::Node(loop_id, m as u32);
        let i_ty = self.func.local_variables[induction].ty;
        let idx_val = match &self.module.types[i_ty].inner {
            TypeInner::Scalar(sc) if sc.kind == ScalarKind::Sint => {
                let id = self.push_node(SgNodeKind::Cast { ty: "i32".into() }, &[idx_f32.clone()]);
                Val::Node(id, 0)
            }
            TypeInner::Scalar(sc) if sc.kind == ScalarKind::Uint => {
                let id = self.push_node(SgNodeKind::Cast { ty: "u32".into() }, &[idx_f32.clone()]);
                Val::Node(id, 0)
            }
            _ => idx_f32.clone(),
        };

        let before: Vec<(naga::Handle<naga::LocalVariable>, Val)> =
            self.state.iter().map(|(k, v)| (*k, v.clone())).collect();
        self.state.insert(induction, idx_val);
        for (j, h) in accs_h.iter().enumerate() {
            // Чтение аккумулятора внутри тела — значение НАЧАЛА итерации
            // (feedback prev; порт m+1+j).
            self.state
                .insert(*h, Val::Node(loop_id, (m + 1 + j) as u32));
        }
        // Условие break — после подстановки induction/acc (может их читать).
        let cont_val = if breakable {
            let cond = break_cond.expect("break-if найден");
            let c_val = self.lower(cond)?;
            let id = self.push_node(SgNodeKind::Not, &[c_val]);
            Some(Val::Node(id, 0))
        } else {
            None
        };
        let pends = self.lower_stmts(&rest)?;
        if !pends.is_empty() {
            return Err(self.err(span, "return внутри тела цикла"));
        }
        // Проводка предиката: ребро Not → порт cont (1+2N).
        if let Some(Val::Node(from, from_port)) = cont_val {
            self.edges.push(SgEdge {
                from_node: from,
                from_port,
                to_node: loop_id,
                to_port: (1 + 2 * m) as u32,
            });
        }
        let changed: Vec<naga::Handle<naga::LocalVariable>> = self
            .state
            .iter()
            .filter(|(k, v)| {
                // Анонимные локалы (short-circuit &&/||) — не аккумуляторы.
                **k != induction
                    && self.func.local_variables[**k].name.is_some()
                    && before
                        .iter()
                        .find(|(b, _)| b == *k)
                        .map(|(_, bv)| bv != *v)
                        .unwrap_or(true)
            })
            .map(|(k, _)| *k)
            .collect();
        if changed.len() != m {
            return Err(self.err(
                span,
                format!(
                    "тело цикла должно накапливать {m} переменных (меняется {})",
                    changed.len()
                ),
            ));
        }

        // ── форма накопления каждого канала → fold (один на цикл) и тела ──
        let add_k = SgNodeKind::Add;
        let min_k = SgNodeKind::Min;
        let max_k = SgNodeKind::Max;
        let mut folds: Vec<crate::shader_graph::SgFold> = Vec::with_capacity(m);
        let mut body_vals: Vec<Val> = Vec::with_capacity(m);
        for (j, h) in accs_h.iter().enumerate() {
            let acc_in = Val::Node(loop_id, (m + 1 + j) as u32);
            let post = self.state[h].clone();
            let post_node = match &post {
                Val::Node(id, _) => Some(*id),
                _ => None,
            };
            let (fold_j, body_val) = if self.is_bin_with_kind(&post, &add_k, &acc_in) {
                let pid = post_node.expect("Add-форма");
                let x = self
                    .other_arg(pid, &acc_in)
                    .ok_or_else(|| self.err(span, "не хватает операнда накопления"))?;
                (crate::shader_graph::SgFold::Add, x)
            } else if self.is_bin_with_kind(&post, &min_k, &acc_in)
                || self.is_bin_with_kind(&post, &max_k, &acc_in)
            {
                let fold = if self.is_bin_with_kind(&post, &min_k, &acc_in) {
                    crate::shader_graph::SgFold::Min
                } else {
                    crate::shader_graph::SgFold::Max
                };
                let pid = post_node.expect("min/max-форма");
                let x = self
                    .other_arg(pid, &acc_in)
                    .ok_or_else(|| self.err(span, "не хватает операнда накопления"))?;
                (fold, x)
            } else if let SgNodeKind::Select = self.node_kind(post_node.unwrap_or(loop_id)) {
                // select(acc, acc+X, c) → тело select(0.0, X, c) (fold Add);
                // select(acc, min/max(acc, X), c) → тело select(±нейтраль, X, c).
                let pid = post_node.expect("select-форма");
                let (Some(f), Some(t), Some(c)) = (
                    self.node_arg(pid, 0),
                    self.node_arg(pid, 1),
                    self.node_arg(pid, 2),
                ) else {
                    return Err(self.err(span, "select накопления неполон"));
                };
                if f != acc_in {
                    return Err(self.err(span, "форма накопления не распознана (select не от acc)"));
                }
                if self.is_bin_with_kind(&t, &add_k, &acc_in) {
                    let x = self
                        .other_arg(node_of_val(&t), &acc_in)
                        .ok_or_else(|| self.err(span, "не хватает операнда накопления"))?;
                    // Нейтраль — аддитивный ноль ТИПА аккумулятора, не стартовое
                    // значение: к циклу аккумулятор уже может нести вклад
                    // (в light.wgsl солнце копится до цикла огней) — стартовое
                    // значение вне условия прибавлялось бы заново.
                    let acc_inner = self.module.types[self.func.local_variables[*h].ty]
                        .inner
                        .clone();
                    let neutral = Val::Expr(additive_zero(&acc_inner));
                    (
                        crate::shader_graph::SgFold::Add,
                        self.select_val(neutral, x, c),
                    )
                } else if self.is_bin_with_kind(&t, &min_k, &acc_in)
                    || self.is_bin_with_kind(&t, &max_k, &acc_in)
                {
                    let fold = if self.is_bin_with_kind(&t, &min_k, &acc_in) {
                        crate::shader_graph::SgFold::Min
                    } else {
                        crate::shader_graph::SgFold::Max
                    };
                    let x = self
                        .other_arg(node_of_val(&t), &acc_in)
                        .ok_or_else(|| self.err(span, "не хватает операнда накопления"))?;
                    let neutral = match fold {
                        crate::shader_graph::SgFold::Min => Val::Expr("1e30".into()),
                        _ => Val::Expr("-1e30".into()),
                    };
                    (fold, self.select_val(neutral, x, c))
                } else {
                    return Err(self.err(span, "форма накопления не распознана (select)"));
                }
            } else {
                // Голое присваивание (SG25): тело заменяет аккумулятор; его
                // чтения внутри тела уже идут через prev — семантика целая.
                (crate::shader_graph::SgFold::Set, post)
            };
            folds.push(fold_j);
            body_vals.push(body_val);
        }
        if folds.windows(2).any(|w| w[0] != w[1]) {
            return Err(self.err(
                span,
                "каналы цикла с разными свёртками не выражаются (fold один на цикл)",
            ));
        }
        let fold = folds[0];
        // init-порты: стартовые значения аккумуляторов (патчим всегда —
        // при создании стоял плейсхолдер канала 0).
        for (j, h) in accs_h.iter().enumerate() {
            let init_name = if j == 0 {
                "init".to_string()
            } else {
                format!("init_{j}")
            };
            let body_name = if j == 0 {
                "body".to_string()
            } else {
                format!("body_{j}")
            };
            let init_val = before
                .iter()
                .find(|(b, _)| b == h)
                .map(|(_, v)| v.clone())
                .unwrap_or(Val::Expr("0.0".into()));
            if let Some(d) = self.defaults.get_mut(&loop_id) {
                d.remove(init_name.as_str());
                d.remove(body_name.as_str());
            }
            match init_val {
                Val::Node(from, from_port) => self.edges.push(SgEdge {
                    from_node: from,
                    from_port,
                    to_node: loop_id,
                    to_port: (1 + 2 * j) as u32,
                }),
                Val::Expr(v) => {
                    self.defaults
                        .entry(loop_id)
                        .or_default()
                        .insert(init_name, v);
                }
            }
            // Порты body: рёбра или дефолт-выражения.
            match &body_vals[j] {
                Val::Node(from, from_port) => self.edges.push(SgEdge {
                    from_node: *from,
                    from_port: *from_port,
                    to_node: loop_id,
                    to_port: (2 + 2 * j) as u32,
                }),
                Val::Expr(v) => {
                    self.defaults
                        .entry(loop_id)
                        .or_default()
                        .insert(body_name, v.clone());
                }
            }
        }
        if let Some(n) = self.nodes.iter_mut().find(|n| n.id == loop_id) {
            n.kind = SgNodeKind::RepeatCore {
                fold,
                accs: m as u32,
                breakable,
            };
        }
        // После цикла: аккумуляторы — свёрнутые значения (порты out);
        // индукция мертва (WGSL не даёт прочитать её снаружи).
        for (j, h) in accs_h.iter().enumerate() {
            self.state.insert(*h, Val::Node(loop_id, j as u32));
        }
        Ok(())
    }

    pub(crate) fn lower_block(&mut self, block: &naga::Block) -> Result<Vec<Pending>, Unsupported> {
        let stmts: Vec<(naga::Statement, naga::Span)> =
            block.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
        self.lower_stmts(&stmts)
    }

    /// switch (SG24d): кейсы-возвраты → условные pends, из них
    /// combine_pends соберёт select-цепочку. Fallthrough (пустые тела)
    /// приобщается к первому непустому; default обязан быть и становится
    /// безусловной базой цепочки. Тело кейса — ровно один Return{value}.
    pub(crate) fn lower_switch(
        &mut self,
        selector: naga::Handle<naga::Expression>,
        cases: &[naga::SwitchCase],
        span: naga::Span,
    ) -> Result<Vec<Pending>, Unsupported> {
        let sel = self.lower(selector)?;
        // Свернуть fallthrough: значения пустых кейсов ждут первого тела.
        let mut groups: Vec<(Vec<naga::SwitchValue>, &naga::Block)> = Vec::new();
        let mut pending_values: Vec<naga::SwitchValue> = Vec::new();
        for case in cases {
            let body = strip_emits(&case.body);
            pending_values.push(case.value.clone());
            if body.is_empty() {
                continue;
            }
            if case.fall_through {
                return Err(self.err(span, "switch: fallthrough с телом не выражается"));
            }
            groups.push((std::mem::take(&mut pending_values), &case.body));
        }
        if !pending_values.is_empty() {
            return Err(self.err(span, "switch: цепочка fallthrough без тела"));
        }
        if !groups
            .iter()
            .any(|(vs, _)| vs.iter().any(|v| matches!(v, naga::SwitchValue::Default)))
        {
            return Err(self.err(span, "switch: нет default-кейса"));
        }
        // Default — безусловная база (combine_pends требует её последней).
        groups.sort_by_key(|(vs, _)| vs.iter().any(|v| matches!(v, naga::SwitchValue::Default)));
        let mut pends = Vec::new();
        for (values, body) in groups {
            let stmts = strip_emits(body);
            let [naga::Statement::Return { value: Some(value) }] = stmts.as_slice() else {
                return Err(self.err(span, "switch: тело кейса — только return значения"));
            };
            let val = self.lower(*value)?;
            // Условие группы: OR сравнений по всем значениям кейса
            // (мультизначные формы naga сворачивает в fallthrough-цепочку).
            // Default — безусловный (None): база select-цепочки.
            let mut cond: Option<Val> = None;
            for v in values {
                let Some(lit) = switch_value_wgsl(&v) else {
                    continue;
                };
                let id = self.push_node(
                    SgNodeKind::Compare {
                        op: crate::shader_graph::SgCmp::Equal,
                    },
                    &[sel.clone(), Val::Expr(lit)],
                );
                let c = Val::Node(id, 0);
                cond = Some(match cond {
                    None => c,
                    Some(prev) => {
                        let oid = self.push_node(SgNodeKind::Or, &[prev, c]);
                        Val::Node(oid, 0)
                    }
                });
            }
            pends.push(Pending { cond, val });
        }
        Ok(pends)
    }

    pub(crate) fn lower_stmts(
        &mut self,
        stmts: &[(naga::Statement, naga::Span)],
    ) -> Result<Vec<Pending>, Unsupported> {
        let mut pends: Vec<Pending> = Vec::new();
        let mut returned = false;
        for (st, span) in stmts {
            if returned {
                return Err(self.err(*span, "код после безусловного return"));
            }
            match st {
                // Диапазоны выражений лоузерятся лениво — из возвратов,
                // условий и присваиваний.
                naga::Statement::Emit(_) => {}
                // Вызов функции (SG20e): аргументы — в стейтменте.
                naga::Statement::Call {
                    function,
                    arguments,
                    result,
                } => {
                    self.build_call(*function, arguments, *result, *span)?;
                }
                naga::Statement::Return { value: Some(v) } => {
                    if self.mode == FnMode::EntryCompute {
                        return Err(self.err(*span, "compute-entry не возвращает значений"));
                    }
                    let val = self.lower(*v)?;
                    pends.push(Pending { cond: None, val });
                    returned = true;
                }
                naga::Statement::Return { value: None } => {
                    // Compute (SG21d): guard-ранний выход (`if (oob) { return; }`).
                    if self.mode == FnMode::EntryCompute {
                        returned = true;
                        continue;
                    }
                    return Err(self.err(*span, "return без значения"));
                }
                naga::Statement::ImageStore {
                    image,
                    coordinate,
                    array_index: _,
                    value,
                } => {
                    // textureStore(цель, coord, value) (SG21d): цель — путь
                    // ресурса (текстура целиком), coord/value — порты.
                    let Some((path, holes)) = self.access_target(*image) else {
                        return Err(self.err(*span, "цель textureStore — не ресурс"));
                    };
                    if !holes.is_empty() {
                        return Err(self.err(*span, "textureStore: дырки в цели записи"));
                    }
                    let coord = self.lower(*coordinate)?;
                    let v = self.lower(*value)?;
                    self.push_node(
                        SgNodeKind::FreeStore {
                            path,
                            texture: true,
                        },
                        &[coord, v],
                    );
                }
                // Атомики (П.3c): Add/Exchange с результатом и Store
                // (Exchange без результата). Минусы/биты — честный отказ
                // (узел-перечисление их не несёт). atomicLoad/atomicStore
                // фронт naga опускает до Load/Store — они идут общим путём.
                naga::Statement::Atomic {
                    pointer,
                    fun,
                    value,
                    result,
                } => {
                    let op = match *fun {
                        naga::AtomicFunction::Exchange { compare: None } => {
                            if result.is_some() {
                                crate::shader_graph::AtomicOp::Exchange
                            } else {
                                crate::shader_graph::AtomicOp::Store
                            }
                        }
                        naga::AtomicFunction::Add if result.is_some() => {
                            crate::shader_graph::AtomicOp::Add
                        }
                        other => {
                            return Err(self.err(
                                *span,
                                format!("atomic-операция {other:?} не выражается узлом Atomic"),
                            ));
                        }
                    };
                    let Some((path, holes)) = self.access_target(*pointer) else {
                        return Err(self.err(*span, "цель атомика — не статический путь"));
                    };
                    if matches!(
                        op,
                        crate::shader_graph::AtomicOp::Store
                            | crate::shader_graph::AtomicOp::Exchange
                    ) && !holes.is_empty()
                        && !path.contains('{')
                    {
                        // дырки уже в пути — ок; проверка не нужна, оставлена
                        // как маркер для читателя.
                    }
                    let v = self.lower(*value)?;
                    let mut vals: Vec<Val> = holes;
                    if !matches!(op, crate::shader_graph::AtomicOp::Load) {
                        vals.push(v);
                    }
                    self.push_node(SgNodeKind::Atomic { op, path }, &vals);
                    if let Some(r) = result {
                        if let Some(nid) = self.nodes.last().map(|n| n.id) {
                            self.memo.insert(*r, Val::Node(nid, 0));
                        }
                    }
                }
                naga::Statement::Store { pointer, value } => {
                    // Запись *ptr-параметра (SG20e, режим Function).
                    if let Expression::FunctionArgument(i) = &self.func.expressions[*pointer] {
                        if self.mode == FnMode::Function {
                            let v = self.lower(*value)?;
                            self.ptr_state.insert(*i, v);
                            continue;
                        }
                    }
                    let lv = match &self.func.expressions[*pointer] {
                        Expression::LocalVariable(lv) => Some(*lv),
                        _ => None,
                    };
                    let Some(lv) = lv else {
                        // Запись в storage свободного графа (SG21d):
                        // «data[i] = v» — нода FreeStore с дырками пути.
                        if self.mode.is_entry() {
                            if let Some((path, holes)) = self.access_target(*pointer) {
                                let v = self.lower(*value)?;
                                let mut inputs = holes;
                                inputs.push(v);
                                self.push_node(
                                    SgNodeKind::FreeStore {
                                        path,
                                        texture: false,
                                    },
                                    &inputs,
                                );
                                continue;
                            }
                        }
                        return Err(self.err(
                            *span,
                            "присваивание не локальной переменной (элементы массивов — SG20d)",
                        ));
                    };
                    let v = self.lower(*value)?;
                    self.state.insert(lv, v);
                }
                naga::Statement::Block(inner) => {
                    let inner_stmts: Vec<(naga::Statement, naga::Span)> =
                        inner.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
                    pends.extend(self.lower_stmts(&inner_stmts)?);
                    if pends.last().map(|p| p.cond.is_none()) == Some(true) {
                        returned = true;
                    }
                }
                naga::Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
                    // SG24d: форма «if (c) { discard; }» (или reject-ветки) —
                    // нода Discard с условием; раньше честный отказ.
                    let a_stmts = strip_emits(accept);
                    let r_stmts = strip_emits(reject);
                    let a_disc = a_stmts.len() == 1 && matches!(a_stmts[0], naga::Statement::Kill);
                    let r_disc = r_stmts.len() == 1 && matches!(r_stmts[0], naga::Statement::Kill);
                    if (a_disc && r_stmts.is_empty()) || (r_disc && a_stmts.is_empty()) {
                        let c = self.lower(*condition)?;
                        let c = if a_disc { c } else { self.not_val(c) };
                        self.push_node(SgNodeKind::Discard, &[c]);
                        continue;
                    }
                    if a_disc || r_disc {
                        return Err(self.err(*span, "discard в ветке с другими стейтментами"));
                    }
                    let c = self.lower(*condition)?;
                    let base = self.state.clone();
                    let a_pends = self.lower_block(accept)?;
                    let a_state = std::mem::replace(&mut self.state, base.clone());
                    let r_pends = self.lower_block(reject)?;
                    let r_state = std::mem::replace(&mut self.state, base.clone());
                    let a_changed = a_state != base;
                    let r_changed = r_state != base;

                    // Возвраты accept-ветки выполняются под cond=c,
                    // reject-ветки — под cond=!c.
                    if !a_pends.is_empty() || a_changed {
                        for p in a_pends {
                            let cond = match p.cond {
                                None => Some(c.clone()),
                                Some(d) => Some(self.and_val(c.clone(), d)),
                            };
                            pends.push(Pending { cond, val: p.val });
                        }
                    }
                    if !r_pends.is_empty() || r_changed {
                        let nc = self.not_val(c.clone());
                        for p in r_pends {
                            let cond = match p.cond {
                                None => Some(nc.clone()),
                                Some(d) => Some(self.and_val(nc.clone(), d)),
                            };
                            pends.push(Pending { cond, val: p.val });
                        }
                    }

                    // Мерж var'ов: объявленных ДО if (select с базой) и
                    // безынициализаторных, записанных в ОБЕИХ ветках
                    // (short-circuit &&/|| naga — select веток без базы).
                    if a_changed || r_changed {
                        for (k, bv) in &base {
                            let a_ch = a_state.get(k).is_some_and(|v| v != bv);
                            let r_ch = r_state.get(k).is_some_and(|v| v != bv);
                            let nv = match (a_ch, r_ch) {
                                (false, false) => continue,
                                (true, false) => {
                                    let av = a_state[k].clone();
                                    self.select_val(bv.clone(), av, c.clone())
                                }
                                (false, true) => {
                                    let rv = r_state[k].clone();
                                    self.select_val(rv, bv.clone(), c.clone())
                                }
                                (true, true) => {
                                    let av = a_state[k].clone();
                                    let rv = r_state[k].clone();
                                    self.select_val(rv, av, c.clone())
                                }
                            };
                            self.state.insert(*k, nv);
                        }
                        for (k, av) in &a_state {
                            if base.contains_key(k) {
                                continue;
                            }
                            // Ветка-локальная в одной ветке — вне скоупа.
                            let Some(rv) = r_state.get(k) else {
                                continue;
                            };
                            let nv = self.select_val(rv.clone(), av.clone(), c.clone());
                            self.state.insert(*k, nv);
                        }
                    }
                }
                naga::Statement::Loop {
                    body,
                    continuing,
                    break_if,
                } => {
                    if break_if.is_some() {
                        return Err(self.err(*span, "break if в цикле не выражается"));
                    }
                    self.lower_loop(body, continuing, *span)?;
                }
                // SG24d: безусловный discard (условные формы разбирает If).
                naga::Statement::Kill => {
                    self.push_node(SgNodeKind::Discard, &[Val::Expr("true".into())]);
                }
                // SG24d: switch с кейсами-возвратами — select-цепочка.
                naga::Statement::Switch { selector, cases } => {
                    pends.extend(self.lower_switch(*selector, cases, *span)?);
                }
                other => {
                    return Err(self.err(*span, format!("{other:?}")));
                }
            }
        }
        Ok(pends)
    }

    /// Вызов из Emit-диапазона (SG20e): движковые функции (common/objects/
    /// proxies) → FreeCall по имени; свои fn → FunctionCall (плейсхолдер
    /// uid=0, path=«fn:имя»), ptr-аргументы связывают локал вызывающей
    /// стороны с выходным пином.
    pub(crate) fn build_call(
        &mut self,
        f: naga::Handle<naga::Function>,
        args: &[naga::Handle<Expression>],
        result: Option<naga::Handle<Expression>>,
        span: naga::Span,
    ) -> Result<(), Unsupported> {
        let fdef = &self.module.functions[f];
        if let Some(ufn) = self.user_fns.get(&f) {
            // Свои fn: value-аргументы — рёбра, ptr-аргументы — биндинг
            // локала на выходной пин (пины rets = [out] + ptr по порядку).
            let mut vals: Vec<Val> = Vec::new();
            let mut ptr_bind: Vec<(naga::Handle<naga::LocalVariable>, u32)> = Vec::new();
            let mut ptr_arg_pos: Vec<usize> = Vec::new();
            for (ai, (_, _, is_ptr)) in ufn.args.iter().enumerate() {
                let arg_h = *args
                    .get(ai)
                    .ok_or_else(|| self.err(span, "не хватает аргументов вызова"))?;
                if *is_ptr {
                    let lv = self.local_of(arg_h)?;
                    ptr_bind.push((lv, 1 + ptr_bind.len() as u32));
                    ptr_arg_pos.push(ai);
                } else {
                    let v = self.lower(arg_h)?;
                    vals.push(v);
                }
            }
            // Снапшот сигнатуры: args — значимые, rets — [out] + ptr-пины.
            let arg_pins: Vec<SgFnPin> = ufn
                .args
                .iter()
                .filter(|(_, _, is_ptr)| !is_ptr)
                .map(|(name, ty, _)| SgFnPin {
                    name: name.clone(),
                    ty: ty.clone(),
                    default: String::new(),
                })
                .collect();
            let mut rets = fn_ret_pins(self.module, ufn.ret.as_deref(), fdef.result.as_ref())
                .map_err(|reason| self.err(span, reason))?;
            for &ai in &ptr_arg_pos {
                let (name, _, _) = &ufn.args[ai];
                // pointee — из сигнатуры IR (ptr-тип аргумента).
                let pointee = fdef
                    .arguments
                    .get(ai)
                    .and_then(|a| match &self.module.types[a.ty].inner {
                        TypeInner::Pointer { base, .. } => wgsl_type(self.module, *base),
                        _ => None,
                    })
                    .unwrap_or_default();
                rets.push(SgFnPin {
                    name: name.clone(),
                    ty: pointee,
                    default: String::new(),
                });
            }
            let id = self.push_node(
                SgNodeKind::FunctionCall {
                    name: ufn.name.clone(),
                    uid: 0,
                    path: format!("fn:{}", ufn.name),
                    args: arg_pins,
                    rets: rets.clone(),
                },
                &vals,
            );
            if let Some(r) = result {
                self.memo.insert(r, Val::Node(id, 0));
            }
            // Биндинг локалов: после вызова var читается из пина (по имени
            // параметра в ретсах — на реимпорте пины = поля SgFnOut).
            for (k, &(lv, _)) in ptr_bind.iter().enumerate() {
                let (_, pname, _) = ufn.args[ptr_arg_pos[k]].clone();
                let pin = rets.iter().position(|p| p.name == pname).unwrap_or(1 + k) as u32;
                self.state.insert(lv, Val::Node(id, pin));
            }
            return Ok(());
        }
        // Движковая функция: FreeCall по имени, аргументы позиционные.
        let name = fdef.name.clone().unwrap_or_default();
        let argc = fdef.arguments.len();
        if args.len() != argc {
            return Err(self.err(
                span,
                format!("вызов {name}: {}/{} аргументов", args.len(), argc),
            ));
        }
        let mut vals = Vec::new();
        for a in args {
            vals.push(self.lower(*a)?);
        }
        let id = self.push_node(
            SgNodeKind::FreeCall {
                name,
                args: argc as u32,
            },
            &vals,
        );
        if let Some(res) = &fdef.result {
            self.call_tys.insert(id, res.ty);
        }
        if let Some(r) = result {
            self.memo.insert(r, Val::Node(id, 0));
        }
        Ok(())
    }

    /// Свёртка pending'ов блока в значение return'а: безусловный (последний)
    /// — база, условные оборачиваются select'ами в обратном порядке (первый
    /// if имеет приоритет).
    pub(crate) fn combine_pends(&mut self, pends: Vec<Pending>) -> Result<Val, Unsupported> {
        let Some(pos) = pends.iter().position(|p| p.cond.is_none()) else {
            return Err(Unsupported {
                span: naga::Span::UNDEFINED,
                text: "нет безусловного return (свободный граф v0)".into(),
            });
        };
        if pos != pends.len() - 1 {
            return Err(Unsupported {
                span: naga::Span::UNDEFINED,
                text: "безусловный return не последний".into(),
            });
        }
        let mut acc = pends[pos].val.clone();
        for p in pends[..pos].iter().rev() {
            let d = p.cond.clone().expect("отфильтровано выше");
            acc = self.select_val(acc, p.val.clone(), d);
        }
        Ok(acc)
    }
}

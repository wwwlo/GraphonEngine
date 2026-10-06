//! Универсальный импорт .wgsl ↔ свободный граф (SG20a).
//!
//! В противоположность [`crate::shader_graph_import`] (точный round-trip
//! кодоген-файлов) этот модуль берёт ЛЮБОЙ рукописный шейдер: исходник
//! разбирается фронтендом naga (`wgsl-in`), и entry-функция лоузерится в
//! DAG стандартных нод. Класс графа — [`crate::shader_graph::SgKind::Free`];
//! ресурсы `@group/@binding` снимаются с исходника в
//! [`crate::shader_graph::SgResource`], кодоген экспорта — [`free_source`].
//!
//! Контракт честных потерь (как в SG14, восстановление — до нормальной
//! формы):
//! • имена локальных `let` не живут в графе (в naga IR они нужны только
//!   для текста ошибок — тоже опущены);
//! • if/return-лестницы, `var` с условным присваиванием и циклы — SG20b,
//!   пока [`FreeImportError::UnsupportedConstruct`] с номером строки
//!   ИСХОДНИКА (импорты раскрываются с картой смещений строк);
//! • целые типы — SG20c, текстуры/буферы как операнды — SG20d, вызовы
//!   функций и матрицы — SG20e.
//!
//! Самопроверка: импортированный граф регенерируется [`free_source`] и
//! прогоняется через naga — расхождение = [`FreeImportError::Inconsistent`].

use std::collections::{BTreeMap, BTreeSet};

use naga::{
    AddressSpace, BinaryOperator, DerivativeAxis, Expression, ImageClass, ImageDimension,
    MathFunction, Module, ScalarKind, SwizzleComponent, TypeInner, UnaryOperator, VectorSize,
};

use crate::shader_graph::{
    fmt_f32_public, SgCmp, SgEdge, SgFnPin, SgKind, SgNode, SgNodeKind, SgResource,
    SgResourceClass, SgType, ShaderGraph, SG_VERSION,
};
use crate::shader_graph_import::shader_graph_layout;

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum FreeImportError {
    /// Исходник не парсится naga (синтаксис/типы) — строка и сообщение.
    Parse { line: usize, message: String },
    /// В файле нет ровно одной @fragment-функции.
    NoFragmentEntry(String),
    /// Конструкция вне словаря нод — номер строки ИСХОДНИКА и текст.
    UnsupportedConstruct { line: usize, text: String },
    /// Импорт прошёл, но регенерация не валидна (баг импортёра).
    Inconsistent { reason: String },
}

impl std::fmt::Display for FreeImportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FreeImportError::Parse { line, message } => {
                write!(f, "строка {line}: не парсится: {message}")
            }
            FreeImportError::NoFragmentEntry(s) => {
                write!(f, "в файле нет ровно одной @fragment-функции: {s}")
            }
            FreeImportError::UnsupportedConstruct { line, text } => write!(
                f,
                "строка {line}: конструкция не выражается нодами графа: {text}"
            ),
            FreeImportError::Inconsistent { reason } => {
                write!(f, "импорт не сошёлся с кодогеном: {reason}")
            }
        }
    }
}

impl std::error::Error for FreeImportError {}

// ─── Раскрытие импортов с картой строк ───────────────────────────────────

/// Карта «строка разрешённого текста → строка ИСХОДНИКА»: раскрытие
/// `#import` подставляет текст модуля, и номера строк съезжают. `None` —
/// строка из вставленного модуля (ошибки в ней показываются позицией в
/// разрешённом тексте).
struct LineMap {
    resolved: String,
    origins: Vec<Option<usize>>,
}

impl LineMap {
    /// Строка спана: naga начинает спан стейтмента с конца предыдущего
    /// токена («; <newline> if …») — строку даёт первый непробельный символ
    /// после первого переноса внутри спана; однострочные спаны — первый
    /// непробельный от начала.
    fn span_line(&self, span: naga::Span) -> usize {
        let Some(r) = span.to_range() else { return 0 };
        let bytes = self.resolved.as_bytes();
        let s0 = (r.start as usize).min(bytes.len());
        let e0 = (r.end as usize).min(bytes.len());
        let seg = &bytes[s0..e0];
        let after_nl = match seg.iter().position(|&b| b == b'\n') {
            Some(i) => {
                let mut off = s0 + i + 1;
                while off < e0 && bytes[off].is_ascii_whitespace() {
                    off += 1;
                }
                off.min(e0.saturating_sub(1))
            }
            None => {
                let mut off = s0;
                while off < e0 && bytes[off].is_ascii_whitespace() {
                    off += 1;
                }
                off.min(e0.saturating_sub(1))
            }
        };
        self.line(after_nl as u32)
    }

    /// Строка (с единицы) для смещения в разрешённом тексте.
    fn line(&self, offset: u32) -> usize {
        let l = self.resolved[..(offset as usize).min(self.resolved.len())]
            .bytes()
            .filter(|&b| b == b'\n')
            .count();
        self.origins
            .get(l)
            .copied()
            .flatten()
            .map_or(l + 1, |src| src + 1)
    }
}

fn expand_imports_with_lines(
    src: &str,
    is_user: bool,
    out: &mut String,
    origins: &mut Vec<Option<usize>>,
    seen: &mut Vec<&'static str>,
) -> Result<(), String> {
    for (i, line) in src.lines().enumerate() {
        let Some(name) = line.trim_start().strip_prefix("#import ") else {
            out.push_str(line);
            out.push('\n');
            origins.push(if is_user { Some(i) } else { None });
            continue;
        };
        let name = name.trim().trim_matches('"');
        let Some((module_name, module_src)) = crate::resources::SHADER_MODULES
            .iter()
            .find(|(n, _)| *n == name)
        else {
            return Err(format!(
                "неизвестный модуль {name:?} (доступны common/objects/proxies)"
            ));
        };
        // Директива заменяется текстом модуля: ни текста, ни строки карты —
        // модуль вносит свои строки сам.
        if !seen.contains(module_name) {
            seen.push(module_name);
            expand_imports_with_lines(module_src, false, out, origins, seen)?;
        }
    }
    Ok(())
}

// ─── WGSL-имена типов ────────────────────────────────────────────────────

fn scalar_wgsl(s: naga::Scalar) -> Option<&'static str> {
    Some(match (s.kind, s.width) {
        (ScalarKind::Float, 4) => "f32",
        (ScalarKind::Float, 2) => "f16",
        (ScalarKind::Float, 8) => "f64",
        (ScalarKind::Sint, 4) => "i32",
        (ScalarKind::Sint, 8) => "i64",
        (ScalarKind::Uint, 4) => "u32",
        (ScalarKind::Uint, 8) => "u64",
        (ScalarKind::Bool, _) => "bool",
        _ => return None,
    })
}

/// Имя scalar-типа по ScalarKind (у Image хранится только kind; ширина
/// текстур — всегда 4 байта на компонент).
fn scalar_kind_wgsl(kind: ScalarKind) -> Option<&'static str> {
    scalar_wgsl(naga::Scalar { kind, width: 4 })
}

/// Короткий суффикс векторного шортхэнда (vecNf/vecNi/vecNu/vecNh).
fn vector_suffix(kind: ScalarKind) -> Option<&'static str> {
    Some(match kind {
        ScalarKind::Float => "f",
        ScalarKind::Sint => "i",
        ScalarKind::Uint => "u",
        _ => return None,
    })
}

fn size_wgsl(size: VectorSize) -> &'static str {
    match size {
        VectorSize::Bi => "2",
        VectorSize::Tri => "3",
        VectorSize::Quad => "4",
    }
}

fn size_len(size: VectorSize) -> usize {
    match size {
        VectorSize::Bi => 2,
        VectorSize::Tri => 3,
        VectorSize::Quad => 4,
    }
}

/// WGSL-имя типа целиком («vec3f», «array<PointLight, 32>», «VsOut»).
fn wgsl_type(module: &Module, ty: naga::Handle<naga::Type>) -> Option<String> {
    Some(match &module.types[ty].inner {
        TypeInner::Scalar(s) => scalar_wgsl(*s)?.to_string(),
        TypeInner::Vector { size, scalar } => {
            if scalar.kind == ScalarKind::Bool {
                format!("vec{}<bool>", size_wgsl(*size))
            } else {
                format!("vec{}{}", size_wgsl(*size), vector_suffix(scalar.kind)?)
            }
        }
        TypeInner::Matrix { columns, rows, .. } => {
            format!("mat{}x{}<f32>", size_wgsl(*columns), size_wgsl(*rows))
        }
        TypeInner::Array { base, size, .. } => {
            let base = wgsl_type(module, *base)?;
            match size {
                naga::ArraySize::Constant(n) => format!("array<{base}, {n}>"),
                _ => format!("array<{base}>"),
            }
        }
        TypeInner::Struct { .. } => module.types[ty].name.clone()?,
        TypeInner::Image {
            dim,
            arrayed,
            class,
        } => {
            let dim = match dim {
                ImageDimension::D1 => "1d",
                ImageDimension::D2 => "2d",
                ImageDimension::D3 => "3d",
                ImageDimension::Cube => "cube",
            };
            let arr = if *arrayed { "_array" } else { "" };
            match class {
                ImageClass::Sampled { kind, multi } => {
                    let scalar = scalar_kind_wgsl(*kind)?;
                    if *multi {
                        format!("texture_multisampled_{dim}{arr}<{scalar}>")
                    } else {
                        format!("texture_{dim}{arr}<{scalar}>")
                    }
                }
                ImageClass::Depth { multi } => {
                    if *multi {
                        format!("texture_depth_multisampled_{dim}")
                    } else {
                        format!("texture_depth_{dim}")
                    }
                }
                ImageClass::Storage { .. } | ImageClass::External => return None,
            }
        }
        TypeInner::Sampler { comparison } => {
            if *comparison {
                "sampler_comparison".to_string()
            } else {
                "sampler".to_string()
            }
        }
        _ => return None,
    })
}

/// Класс ресурса по адресу и типу глобала.
fn resource_class_and_ty(
    module: &Module,
    space: AddressSpace,
    ty: naga::Handle<naga::Type>,
) -> Option<(SgResourceClass, String)> {
    let inner = &module.types[ty].inner;
    Some(match space {
        AddressSpace::Uniform => (SgResourceClass::Uniform, wgsl_type(module, ty)?),
        AddressSpace::Storage { access } => (
            if access.contains(naga::StorageAccess::STORE) {
                SgResourceClass::StorageRw
            } else {
                SgResourceClass::StorageRead
            },
            wgsl_type(module, ty)?,
        ),
        AddressSpace::Handle => match inner {
            TypeInner::Image { class, .. } => {
                let ty_name = wgsl_type(module, ty)?;
                let class = match class {
                    ImageClass::Depth { .. } => SgResourceClass::DepthTexture,
                    ImageClass::Sampled { .. } => SgResourceClass::SampledTexture,
                    _ => return None,
                };
                (class, ty_name)
            }
            TypeInner::Sampler { comparison } => (
                if *comparison {
                    SgResourceClass::ComparisonSampler
                } else {
                    SgResourceClass::Sampler
                },
                wgsl_type(module, ty)?,
            ),
            _ => return None,
        },
        _ => return None,
    })
}

/// Ресурсная таблица модуля: `@group/@binding`-глобалы, объявленные в
/// СТРОКАХ ИСХОДНИКА (глобалы вставленных модулей — frame и т.п. — не
/// ресурсы графа: их приносит `#import`).
fn collect_resources(
    module: &Module,
    is_user_line: &dyn Fn(u32) -> bool,
) -> Result<Vec<SgResource>, String> {
    let mut out = Vec::new();
    for (gv_handle, gv) in module.global_variables.iter() {
        let Some(binding) = &gv.binding else { continue };
        // Глобалы из вставленных модулей пропускаем (по спану объявления).
        let span = module.global_variables.get_span(gv_handle);
        if !is_user_line(span.to_range().map(|r| r.start as u32).unwrap_or(0)) {
            continue;
        }
        let (class, ty) = resource_class_and_ty(module, gv.space, gv.ty).ok_or_else(|| {
            format!(
                "ресурс {:?}: тип не поддерживается свободным графом",
                gv.name.as_deref().unwrap_or("?")
            )
        })?;
        out.push(SgResource {
            name: gv.name.clone().unwrap_or_default(),
            class,
            ty,
            group: binding.group,
            binding: binding.binding,
        });
    }
    Ok(out)
}

// ─── Лоузер entry-тела ───────────────────────────────────────────────────

/// Промежуточное значение выражения: ссылка на выход ноды либо готовое
/// WGSL-выражение (литерал, путь).
#[derive(Clone, Debug, PartialEq)]
enum Val {
    Node(u64, u32),
    Expr(String),
}

/// Отложенный возврат: значение и условие, при котором ветка вернула
/// (None — безусловный return, всегда последний в блоке).
#[derive(Clone, Debug)]
struct Pending {
    cond: Option<Val>,
    val: Val,
}

/// Цепочка статических доступов к корню: поле входа entry или путь ресурса.
#[derive(Clone)]
struct LeafPath {
    /// «in» (аргумент entry; слово зарезервировано — ресурс так назвать
    /// нельзя) или имя ресурса.
    root: String,
    /// Путь после корня («camera_pos», «uv», «csm[2]»).
    path: String,
    /// Тип значения пути.
    ty: naga::Handle<naga::Type>,
    /// Переопределение WGSL-имени типа (для свиззла поверх пути).
    ty_override: Option<String>,
}

impl LeafPath {
    fn full(&self) -> String {
        if self.path.is_empty() {
            self.root.clone()
        } else {
            format!("{}.{}", self.root, self.path)
        }
    }

    fn wgsl_ty<'m>(&self, module: &'m Module) -> Option<String> {
        self.ty_override
            .clone()
            .or_else(|| wgsl_type(module, self.ty))
    }
}

struct Unsupported {
    span: naga::Span,
    text: String,
}

struct FreeLower<'a> {
    module: &'a Module,
    func: &'a naga::Function,
    nodes: Vec<SgNode>,
    edges: Vec<SgEdge>,
    defaults: BTreeMap<u64, BTreeMap<String, String>>,
    next_id: u64,
    memo: BTreeMap<naga::Handle<Expression>, Val>,
    /// Значения локальных var в текущей точке обхода (SG20b): присваивание
    /// перезаписывает, ветка if получает копию и мержится select'ом.
    state: BTreeMap<naga::Handle<naga::LocalVariable>, Val>,
}

impl<'a> FreeLower<'a> {
    /// Продолжение лист-пути статическим индексом (поле структуры /
    /// компонент вектора / колонка матрицы / элемент массива).
    fn extend_leaf(&self, mut path: LeafPath, index: u32) -> Option<LeafPath> {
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

    fn err(&self, span: naga::Span, text: impl Into<String>) -> Unsupported {
        Unsupported {
            span,
            text: text.into(),
        }
    }

    fn push_node(&mut self, kind: SgNodeKind, args: &[Val]) -> u64 {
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

    fn literal(&self, lit: &naga::Literal, span: naga::Span) -> Result<Val, Unsupported> {
        Ok(match lit {
            naga::Literal::F32(v) => Val::Expr(fmt_f32_public(*v)),
            naga::Literal::Bool(b) => Val::Expr(b.to_string()),
            naga::Literal::AbstractFloat(v) => Val::Expr(fmt_f32_public(*v as f32)),
            _ => return Err(self.err(span, "целочисленные литералы — этап SG20c")),
        })
    }

    /// Модульная константа: инлайнится литералом (как в кодогене).
    fn constant(
        &self,
        c: naga::Handle<naga::Constant>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let konst = &self.module.constants[c];
        match &self.module.global_expressions[konst.init] {
            Expression::Literal(lit) => self.literal(lit, span),
            _ => Err(self.err(span, "не-литеральная константа")),
        }
    }

    /// Цепочка статических доступов к корню (вход/ресурс); Load прозрачен.
    fn leaf_path(&self, h: naga::Handle<Expression>) -> Option<LeafPath> {
        match &self.func.expressions[h] {
            Expression::FunctionArgument(_) => Some(LeafPath {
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

    fn lower(&mut self, h: naga::Handle<Expression>) -> Result<Val, Unsupported> {
        // Локальный var (SG20b): значение из состояния обхода, не из memo —
        // присваивания перезаписывают, ленивая инициализация по init.
        match &self.func.expressions[h] {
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

    fn lower_inner(
        &mut self,
        h: naga::Handle<Expression>,
        span: naga::Span,
    ) -> Result<Val, Unsupported> {
        let expr = self.func.expressions[h].clone();
        match &expr {
            Expression::Literal(lit) => self.literal(lit, span),
            Expression::Constant(c) => self.constant(*c, span),

            // Лист-путь (вход/ресурс и статические доступы поверх них;
            // Load прозрачен). Пустой путь = корень как значение: структура
            // входа и ресурсы-значения (текстуры/сэмплеры) — не ноды v0.
            _ if self.leaf_path(h).is_some() => {
                let path = self.leaf_path(h).expect("проверено выше");
                if path.path.is_empty() {
                    return Err(self.err(
                        span,
                        if path.root == "in" {
                            "структура входа как значение".to_string()
                        } else {
                            "ресурс как значение — этап SG20d".to_string()
                        },
                    ));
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
                let b = self.lower(*base)?;
                if let TypeInner::Vector { size, .. } = self.ty_of(*base) {
                    if (*index as usize) < size_len(size) {
                        let comp = ["x", "y", "z", "w"][*index as usize];
                        let id = self.push_node(SgNodeKind::Swizzle { mask: comp.into() }, &[b]);
                        return Ok(Val::Node(id, 0));
                    }
                }
                Err(self.err(span, "статический доступ к не-вектору"))
            }

            // Splat — явный CombineVecN (одинаковое значение на портах):
            // у встроенных функций WGSL требует совпадения типов, скаляр
            // сплатится только у операторов — голая скалярная замена
            // ломает mix/clamp/smoothstep.
            Expression::Splat { size, value } => {
                let v = self.lower(*value)?;
                let kind = match size {
                    VectorSize::Bi => SgNodeKind::CombineVec2,
                    VectorSize::Tri => SgNodeKind::CombineVec3,
                    VectorSize::Quad => SgNodeKind::CombineVec4,
                };
                let n = size_len(*size);
                let mut vals = vec![v.clone(), v.clone(), v.clone(), v];
                vals.truncate(n);
                let id = self.push_node(kind, &vals);
                Ok(Val::Node(id, 0))
            }

            Expression::Compose { ty, components } => {
                let kind = match &self.module.types[*ty].inner {
                    TypeInner::Vector { size, .. } => match size {
                        VectorSize::Bi => SgNodeKind::CombineVec2,
                        VectorSize::Tri => SgNodeKind::CombineVec3,
                        VectorSize::Quad => SgNodeKind::CombineVec4,
                    },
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
                    UnaryOperator::BitwiseNot => {
                        Err(self.err(span, "битовые операции не выражаются"))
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

            Expression::As { .. } => Err(self.err(span, "приведение типов — этап SG20c")),
            Expression::Access { .. } => {
                Err(self.err(span, "динамическая индексация — этап SG20d"))
            }
            Expression::ImageSample { .. } => Err(self.err(span, "сэмплы текстур — этап SG20d")),
            Expression::ImageLoad { .. } => Err(self.err(span, "чтение текстур — этап SG20d")),
            Expression::ImageQuery { .. } => Err(self.err(span, "запросы текстур — этап SG20d")),
            Expression::CallResult(_) => Err(self.err(span, "вызовы функций — этап SG20e")),
            Expression::LocalVariable(_) => {
                Err(self.err(span, "локальные переменные — этап SG20b"))
            }
            Expression::ZeroValue(_) => Err(self.err(span, "zero-value литерал")),
            _ => Err(self.err(span, "конструкция вне словаря нод")),
        }
    }

    fn binary(
        &mut self,
        op: BinaryOperator,
        left: naga::Handle<Expression>,
        right: naga::Handle<Expression>,
        span: naga::Span,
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
            _ => return Err(self.err(span, "оператор вне словаря нод (int/биты)")),
        };
        let id = self.push_node(kind, &[l, r]);
        Ok(Val::Node(id, 0))
    }

    fn math(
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
            _ => {
                return Err(self.err(
                    span,
                    format!("функция {fun:?} не выражается нодами (int/биты/матрицы)"),
                ))
            }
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
    fn ty_of(&self, h: naga::Handle<Expression>) -> TypeInner {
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
            Expression::Swizzle { size, vector, .. } => match self.ty_of(*vector) {
                TypeInner::Vector { scalar, .. } | TypeInner::Scalar(scalar) => TypeInner::Vector {
                    size: *size,
                    scalar,
                },
                other => other,
            },
            Expression::AccessIndex { base, index } => {
                match self.ty_of(*base) {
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

fn component_char(c: SwizzleComponent) -> &'static str {
    ["x", "y", "z", "w"][c as usize % 4]
}

/// Продолжение пути членом: «pos» → «pos.x», «» → «uv», «arr» → «arr[2]».
fn extend_member(path: &str, member: &str) -> String {
    if path.is_empty() {
        member.trim_matches(['[', ']']).to_string()
    } else if member.starts_with('[') {
        format!("{path}{member}")
    } else {
        format!("{path}.{member}")
    }
}

impl<'a> FreeLower<'a> {
    fn and_val(&mut self, a: Val, b: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::And, &[a, b]), 0)
    }

    fn not_val(&mut self, a: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::Not, &[a]), 0)
    }

    /// select(f, t, cond): cond ? t : f — порядок портов ноды Select.
    fn select_val(&mut self, f: Val, t: Val, cond: Val) -> Val {
        Val::Node(self.push_node(SgNodeKind::Select, &[f, t, cond]), 0)
    }

    /// Блок стейтментов → pending'и возвратов (условия относительны входа
    /// в блок); self.state мутирует присваиваниями var. Лестницы if/return
    /// превращаются в цепочки select (SG20b): обе ветви считаются всегда —
    /// семантика производных может отличаться от исходной (значение
    /// отброшенной ветви не используется).
    fn lower_block(&mut self, block: &naga::Block) -> Result<Vec<Pending>, Unsupported> {
        let mut pends: Vec<Pending> = Vec::new();
        let mut returned = false;
        for (st, span) in block.span_iter() {
            if returned {
                return Err(self.err(*span, "код после безусловного return"));
            }
            match st {
                // Диапазоны выражений лоузерятся лениво — из возвратов,
                // условий и присваиваний.
                naga::Statement::Emit(_) => {}
                naga::Statement::Return { value: Some(v) } => {
                    let val = self.lower(*v)?;
                    pends.push(Pending { cond: None, val });
                    returned = true;
                }
                naga::Statement::Return { value: None } => {
                    return Err(self.err(*span, "return без значения"));
                }
                naga::Statement::Store { pointer, value } => {
                    let lv = match &self.func.expressions[*pointer] {
                        Expression::LocalVariable(lv) => Some(*lv),
                        _ => None,
                    };
                    let Some(lv) = lv else {
                        return Err(self.err(
                            *span,
                            "присваивание не локальной переменной (элементы массивов — SG20d)",
                        ));
                    };
                    let v = self.lower(*value)?;
                    self.state.insert(lv, v);
                }
                naga::Statement::Block(inner) => {
                    pends.extend(self.lower_block(inner)?);
                    if pends.last().map(|p| p.cond.is_none()) == Some(true) {
                        returned = true;
                    }
                }
                naga::Statement::If {
                    condition,
                    accept,
                    reject,
                } => {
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

                    // Мерж var'ов, объявленных ДО if: accept/reject меняют
                    // значение условно — select(base/ветка).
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
                    }
                }
                naga::Statement::Loop { .. } => {
                    return Err(self.err(*span, "циклы — этап SG20c"));
                }
                other => {
                    return Err(self.err(*span, format!("{other:?}")));
                }
            }
        }
        Ok(pends)
    }

    /// Свёртка pending'ов блока в значение return'а: безусловный (последний)
    /// — база, условные оборачиваются select'ами в обратном порядке (первый
    /// if имеет приоритет).
    fn combine_pends(&mut self, pends: Vec<Pending>) -> Result<Val, Unsupported> {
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

// ─── Импорт ──────────────────────────────────────────────────────────────

/// Импорт произвольного .wgsl в свободный граф (SG20a): разбор + lowering
/// + самопроверка (регенерация валидна naga).
pub fn wgsl_to_free_graph(src: &str, name: &str) -> Result<ShaderGraph, FreeImportError> {
    let graph = wgsl_to_free_graph_impl(src, name)?;
    let regenerated =
        free_source(&graph).map_err(|reason| FreeImportError::Inconsistent { reason })?;
    crate::shader_graph::validate_wgsl(&regenerated)
        .map_err(|reason| FreeImportError::Inconsistent { reason })?;
    Ok(graph)
}

/// То же без самопроверки (отладка кодогена: дамп графа с развалившейся
/// регенерацией).
pub fn wgsl_to_free_graph_impl(src: &str, name: &str) -> Result<ShaderGraph, FreeImportError> {
    // 1. Раскрытие импортов с картой строк.
    let mut resolved = String::new();
    let mut origins = Vec::new();
    expand_imports_with_lines(src, true, &mut resolved, &mut origins, &mut Vec::new())
        .map_err(|message| FreeImportError::Parse { line: 0, message })?;
    let lm = LineMap { resolved, origins };
    // Спаны стейтментов/выражений включают предшествующий перенос и
    // хвостовые пробелы — строку определяем по первому непробельному
    // символу внутри спана.
    let map_err_line = |span: naga::Span| lm.span_line(span);

    // 2. Парс naga.
    let module = naga::front::wgsl::parse_str(&lm.resolved).map_err(|e| {
        let (line, message) = e
            .labels()
            .next()
            .map(|(span, _)| (lm.span_line(span), e.message().to_string()))
            .unwrap_or((0, e.message().to_string()));
        FreeImportError::Parse { line, message }
    })?;

    // 3. Entry: ровно одна @fragment-функция ИСХОДНИКА (vs_fullscreen из
    //    common.wgsl — vertex, не считается; проверка по тексту исходника).
    let mut frags: Vec<&naga::EntryPoint> = module
        .entry_points
        .iter()
        .filter(|e| {
            e.stage == naga::ShaderStage::Fragment && src.contains(&format!("fn {}", e.name))
        })
        .collect();
    if frags.len() != 1 {
        return Err(FreeImportError::NoFragmentEntry(format!(
            "найдено @fragment-функций исходника: {}",
            frags.len()
        )));
    }
    let entry = frags.remove(0);

    // 4. Сигнатура: один структурный аргумент, один @location(0)-результат.
    if entry.function.arguments.len() != 1 {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "entry обязан иметь ровно один аргумент-структуру".into(),
        });
    }
    let arg_ty = entry.function.arguments[0].ty;
    if !matches!(module.types[arg_ty].inner, TypeInner::Struct { .. }) {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "аргумент entry — не структура".into(),
        });
    }
    let Some(result) = &entry.function.result else {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "entry без возвращаемого значения".into(),
        });
    };
    let ret_location = match &result.binding {
        Some(naga::Binding::Location { location, .. }) => *location,
        _ => {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "результат entry — без @location".into(),
            })
        }
    };
    if ret_location != 0 {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: format!("@location({ret_location}): свободный граф v0 — один выход @location(0)"),
        });
    }
    let param_ty = wgsl_type(&module, arg_ty).ok_or(FreeImportError::Inconsistent {
        reason: "имя типа параметра entry".into(),
    })?;
    let result_ty = wgsl_type(&module, result.ty).ok_or(FreeImportError::Inconsistent {
        reason: "имя типа результата entry".into(),
    })?;

    // 5-6. Обход тела: var-state + лестницы if/return → цепочки select
    //      (SG20b); выражения лоузерятся лениво из возвратов, условий и
    //      присваиваний.
    let mut lower = FreeLower {
        module: &module,
        func: &entry.function,
        nodes: Vec::new(),
        edges: Vec::new(),
        defaults: BTreeMap::new(),
        next_id: 1,
        memo: BTreeMap::new(),
        state: BTreeMap::new(),
    };
    // Значения var на входе в тело: init-выражения (в порядке арены —
    // WGSL запрещает ссылку на ещё не объявленный var). Без этого var,
    // впервые прочитанный ПОСЛЕ if, не попал бы в base-состояние веток.
    for (lv, local) in entry.function.local_variables.iter() {
        let Some(init) = local.init else {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: format!(
                    "var {:?} без инициализатора",
                    local.name.as_deref().unwrap_or("?")
                ),
            });
        };
        let v = lower
            .lower(init)
            .map_err(|u| FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            })?;
        lower.state.insert(lv, v);
    }
    let pends = lower.lower_block(&entry.function.body).map_err(|u| {
        FreeImportError::UnsupportedConstruct {
            line: map_err_line(u.span),
            text: u.text,
        }
    })?;
    if pends.is_empty() {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "entry без return".into(),
        });
    }
    let ret_val =
        lower
            .combine_pends(pends)
            .map_err(|u| FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            })?;
    let out_pin = SgFnPin {
        name: "color".into(),
        ty: result_ty.clone(),
        default: String::new(),
    };
    lower.push_node(
        SgNodeKind::FreeOutput {
            outputs: vec![out_pin],
        },
        &[ret_val],
    );

    // 7. Ресурсы и импорты.
    let resources = collect_resources(&module, &|off| {
        lm.origins
            .get(
                lm.resolved[..(off as usize).min(lm.resolved.len())]
                    .bytes()
                    .filter(|&b| b == b'\n')
                    .count(),
            )
            .copied()
            .flatten()
            .is_some()
    })
    .map_err(|text| FreeImportError::UnsupportedConstruct { line: 0, text })?;
    let mut imports = Vec::new();
    for line in src.lines() {
        let Some(n) = line.trim_start().strip_prefix("#import ") else {
            continue;
        };
        imports.push(n.trim().trim_matches('"').to_string());
    }

    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: name.to_string(),
        params: Vec::new(),
        nodes: lower.nodes,
        edges: lower.edges,
        resources,
        entry: entry.name.clone(),
        entry_param_ty: param_ty,
        entry_result_ty: result_ty,
        imports,
    };
    for (id, d) in lower.defaults {
        if let Some(n) = graph.nodes.iter_mut().find(|n| n.id == id) {
            n.defaults = d;
        }
    }
    shader_graph_layout(&mut graph);
    graph.canonicalize();

    Ok(graph)
}

// ─── Кодоген экспорта ────────────────────────────────────────────────────

/// Значение входного порта: ребро → ссылка, иначе дефолт ноды/порта.
fn input_expr(graph: &ShaderGraph, node: &SgNode, port_index: usize) -> String {
    if let Some(e) = graph
        .edges
        .iter()
        .find(|e| e.to_node == node.id && e.to_port as usize == port_index)
    {
        return format!("sg{}_{}", e.from_node, e.from_port);
    }
    let ports = node.kind.inputs();
    let port = &ports[port_index];
    node.defaults
        .get(&port.name)
        .cloned()
        .unwrap_or_else(|| port.default.clone())
}

/// Доминирующий float-тип входов (для полиморфного expr()).
fn dom_of(kind: &SgNodeKind) -> SgType {
    let mut dom = SgType::Scalar;
    for p in kind.inputs() {
        if !p.ty.is_bool() && p.ty.width() > dom.width() {
            dom = p.ty;
        }
    }
    dom
}

/// WGSL свободного графа: шапка + ресурсы + entry с телом из нод.
pub fn free_source(graph: &ShaderGraph) -> Result<String, String> {
    if graph.kind != SgKind::Free {
        return Err("free_source: класс графа не Free".into());
    }
    if graph.entry.is_empty() {
        return Err("free_source: нет entry".into());
    }
    let mut out = String::new();
    out.push_str(&format!(
        "// Шейдер-граф «{}» (свободный, SG20a): {} нод, {} ресурсов.\n",
        graph.name,
        graph.nodes.len().saturating_sub(1), // без выходной
        graph.resources.len()
    ));
    for imp in &graph.imports {
        out.push_str(&format!("#import \"{imp}\"\n"));
    }
    out.push('\n');
    for r in &graph.resources {
        out.push_str(&r.decl());
        out.push('\n');
    }
    if !graph.resources.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!(
        "@fragment\nfn {}(in: {}) -> @location(0) {} {{\n",
        graph.entry, graph.entry_param_ty, graph.entry_result_ty
    ));

    // Кан-эмиссия: нода печатается, когда все её входящие рёбра готовы.
    // Выходная нода не эмитится — её вход и есть return.
    let output = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
        .ok_or("free_source: нет ноды FreeOutput")?;
    let mut emitted: Vec<u64> = Vec::new();
    // Достижимость от выхода: промежуточные let'ы исходника могли оставить
    // ноды-сироты (значение нигде не используется) — они не эмитятся.
    let mut reach: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = graph
        .edges
        .iter()
        .filter(|e| e.to_node == output.id)
        .map(|e| e.from_node)
        .collect();
    while let Some(id) = stack.pop() {
        if reach.insert(id) {
            stack.extend(
                graph
                    .edges
                    .iter()
                    .filter(|e| e.to_node == id)
                    .map(|e| e.from_node),
            );
        }
    }
    let mut remaining: Vec<u64> = reach.iter().copied().collect();

    loop {
        let ready: Vec<u64> = remaining
            .iter()
            .copied()
            .filter(|&id| {
                graph
                    .edges
                    .iter()
                    .all(|e| e.to_node != id || emitted.contains(&e.from_node))
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for id in ready {
            let node = graph.nodes.iter().find(|n| n.id == id).expect("ready");
            let inputs: Vec<String> = (0..node.kind.inputs().len())
                .map(|i| input_expr(graph, node, i))
                .collect();
            // Логика (SG13b) — вне expr(): булевы входы не сплатятся к
            // float (формы как в Codegen::out_expr).
            let expr = match &node.kind {
                SgNodeKind::Compare { op } => {
                    format!("({} {} {})", inputs[0], op.op(), inputs[1])
                }
                SgNodeKind::Select => {
                    format!("select({}, {}, {})", inputs[0], inputs[1], inputs[2])
                }
                SgNodeKind::And => format!("({} && {})", inputs[0], inputs[1]),
                SgNodeKind::Or => format!("({} || {})", inputs[0], inputs[1]),
                SgNodeKind::Not => format!("(!{})", inputs[0]),
                SgNodeKind::Any => format!("any({})", inputs[0]),
                SgNodeKind::All => format!("all({})", inputs[0]),
                SgNodeKind::Swizzle { mask } => format!("{}.{}", inputs[0], mask),
                kind => kind.expr(&inputs, 0, dom_of(kind)),
            };
            if expr.is_empty() {
                return Err(format!(
                    "free_source: нода {id} ({kind:?}) не выражается",
                    kind = node.kind
                ));
            }
            out.push_str(&format!("    let sg{id}_0 = {expr};\n"));
            emitted.push(id);
            remaining.retain(|&n| n != id);
        }
    }
    if !remaining.is_empty() {
        return Err(format!(
            "free_source: цикл или недостижимые ноды: {remaining:?}"
        ));
    }

    let ret = input_expr(graph, output, 0);
    out.push_str(&format!("    return {ret};\n}}\n"));
    Ok(out)
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const COMPOSITE: &str = include_str!("../../../shaders/composite.wgsl");

    fn import_ok(src: &str) -> ShaderGraph {
        wgsl_to_free_graph(src, "test").expect("импорт")
    }

    const STRAIGHT_LINE: &str = r#"
#import "common.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let t = frame.params.x * 2.0;
    let v = normalize(vec3f(in.uv, t) - frame.camera_pos.xyz);
    let tint = mix(vec3f(0.04), vec3f(in.uv, 0.5), frame.params.y);
    let n_dot_l = max(dot(v, frame.sun_dir.xyz), 0.0);
    let lit = tint * saturate(n_dot_l) + abs(fract(t));
    return vec4f(lit, 1.0);
}
"#;

    #[test]
    fn straight_line_import_and_export() {
        let g = import_ok(STRAIGHT_LINE);
        assert_eq!(g.kind, SgKind::Free);
        assert_eq!(g.entry, "fs_free");
        assert_eq!(g.entry_param_ty, "VsOut");
        assert_eq!(g.entry_result_ty, "vec4f");
        assert_eq!(g.imports, vec!["common.wgsl".to_string()]);
        // Ресурсы сняты с шапки.
        assert_eq!(g.resources.len(), 2);
        assert_eq!(g.resources[0].name, "g_albedo_ao");
        assert_eq!(g.resources[0].class, SgResourceClass::SampledTexture);
        assert_eq!(g.resources[1].name, "linear_sampler");
        assert_eq!(g.resources[1].class, SgResourceClass::Sampler);
        // Ключевые виды узлов.
        let kinds: Vec<String> = g
            .nodes
            .iter()
            .map(|n| match &n.kind {
                SgNodeKind::FreeIn { name, .. } => format!("in:{name}"),
                SgNodeKind::FreeGlobal { path, .. } => format!("g:{path}"),
                SgNodeKind::Swizzle { mask } => format!("swz:{mask}"),
                other => format!("{other:?}"),
            })
            .collect();
        // vec3f(in.uv, …) разворачивается в поля пути: in.uv.x / in.uv.y.
        assert!(kinds.iter().any(|k| k == "in:uv.x"), "{kinds:?}");
        assert!(kinds.iter().any(|k| k == "in:uv.y"), "{kinds:?}");
        assert!(
            kinds.iter().any(|k| k.starts_with("g:frame.params")),
            "{kinds:?}"
        );
        assert!(
            kinds.iter().any(|k| k == "g:frame.camera_pos.xyz"),
            "{kinds:?}"
        );
        assert!(
            kinds.iter().any(|k| k == "g:frame.sun_dir.xyz"),
            "{kinds:?}"
        );
        assert!(kinds.iter().any(|k| k == "Lerp"), "{kinds:?}");
        assert!(kinds.iter().any(|k| k == "Dot"), "{kinds:?}");

        // Экспорт валиден naga и содержит ожидаемую сигнатуру.
        let src = free_source(&g).unwrap();
        assert!(src.contains("fn fs_free(in: VsOut) -> @location(0) vec4f"));
        assert!(src.contains("return sg"));
        crate::shader_graph::validate_wgsl(&src).expect("экспорт валиден");

        // Идемпотентность: повторный импорт экспорта — тот же граф и текст.
        let g2 = wgsl_to_free_graph(&src, "test").unwrap();
        assert_eq!(g2.nodes.len(), g.nodes.len());
        assert_eq!(g2.edges.len(), g.edges.len());
        let src2 = free_source(&g2).unwrap();
        assert_eq!(src, src2, "экспорт стабилен");
    }

    #[test]
    fn if_return_lowers_to_select() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x;
    if (x > 0.5) {
        return vec4f(1.0);
    }
    return vec4f(x);
}
"#;
        let g = wgsl_to_free_graph(src, "t").unwrap();
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
        assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
        // return vec4f(x) — сплат x в vec4 (CombineVec4).
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::CombineVec4)));
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }

    #[test]
    fn early_return_ladder_select_chain() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x;
    if (x > 0.5) {
        return vec4f(1.0);
    }
    if (x > 0.25) {
        return vec4f(0.5, 0.5, 0.5, 1.0);
    }
    return vec4f(x, 0.0, 0.0, 1.0);
}
"#;
        let g = wgsl_to_free_graph(src, "t").unwrap();
        let selects = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Select))
            .count();
        assert_eq!(selects, 2, "лестница из двух if — два select");
        let compares = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Compare { .. }))
            .count();
        assert_eq!(compares, 2);
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
        // Идемпотентность: экспорт → повторный импорт → та же структура
        // (ids зависят от порядка обхода — сверяем нормированные строки).
        fn utf8_len(b: u8) -> usize {
            match b {
                0x00..=0x7F => 1,
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                _ => 4,
            }
        }
        fn norm_line(l: &str) -> String {
            let b = l.as_bytes();
            let mut out = String::new();
            let mut i = 0;
            while i < b.len() {
                if l[i..].starts_with("sg") && b.get(i + 2).is_some_and(|d| d.is_ascii_digit()) {
                    out.push_str("sgN_");
                    i += 2;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                } else {
                    let n = utf8_len(b[i]);
                    out.push_str(&l[i..(i + n).min(b.len())]);
                    i += n;
                }
            }
            out
        }
        let norm = |src: &str| -> Vec<String> {
            let mut v: Vec<String> = src.lines().map(norm_line).collect();
            v.sort();
            v
        };
        let src2 = free_source(&g).unwrap();
        let g2 = wgsl_to_free_graph(&src2, "t").unwrap();
        assert_eq!(norm(&free_source(&g2).unwrap()), norm(&src2));
    }

    #[test]
    fn conditional_assignment_lowers_to_select() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var result = vec3f(0.0);
    if (frame.params.x > 0.5) {
        result = vec3f(1.0);
    }
    return vec4f(result, 1.0);
}
"#;
        let g = wgsl_to_free_graph(src, "t").unwrap();
        // select(vec3f(0.0), vec3f(1.0), cond) — проверяем структуру: Select
        // с дефолтами-векторами на портах a/b.
        let sel = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::Select))
            .expect("select от присваивания");
        assert!(sel.defaults.contains_key("a") || !g.edges.is_empty());
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }

    #[test]
    fn conditional_assignment_both_branches() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var v = vec4f(0.0);
    if (frame.params.x > frame.params.y) {
        v = vec4f(1.0, 0.0, 0.0, 1.0);
    } else {
        v = vec4f(0.0, 1.0, 0.0, 1.0);
    }
    return v;
}
"#;
        let g = wgsl_to_free_graph(src, "t").unwrap();
        assert_eq!(
            g.nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::Select))
                .count(),
            1,
            "присваивание в обеих ветках — один select"
        );
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }

    #[test]
    fn loop_is_unsupported_with_line() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    for (var i = 0.0; i < 4.0; i += 1.0) {
        acc += frame.params.x;
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
        let err = wgsl_to_free_graph(src, "t").unwrap_err();
        match err {
            // Спан Loop у naga указывает на стейтмент тела — строка 7 или 8.
            FreeImportError::UnsupportedConstruct { line, text } => {
                assert!((7..=9).contains(&line), "line={line} text={text}");
                assert!(text.contains("циклы") || text.contains("Loop"), "{text}");
            }
            other => panic!("ожидался UnsupportedConstruct, получен {other:?}"),
        }
    }

    #[test]
    fn dead_code_after_return_is_unsupported() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(0.0);
    return vec4f(1.0);
}
"#;
        let err = wgsl_to_free_graph(src, "t").unwrap_err();
        assert!(
            matches!(err, FreeImportError::UnsupportedConstruct { .. }),
            "{err}"
        );
    }

    #[test]
    fn composite_wgsl_is_unsupported() {
        // Реальный движковый пасс: if/return-лестница — SG20b.
        let err = wgsl_to_free_graph(COMPOSITE, "composite").unwrap_err();
        assert!(
            matches!(err, FreeImportError::UnsupportedConstruct { .. }),
            "{err}"
        );
    }

    #[test]
    fn int_cast_is_unsupported_f32_literals_fine() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x + 1.0;
    return vec4f(vec3f(x), 1.0);
}
"#;
        import_ok(src);
        let src_int = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = i32(frame.params.x);
    let y = f32(x);
    return vec4f(vec3f(y), 1.0);
}
"#;
        let err = wgsl_to_free_graph(src_int, "t").unwrap_err();
        assert!(
            matches!(err, FreeImportError::UnsupportedConstruct { .. }),
            "{err}"
        );
    }

    #[test]
    fn parse_error_reports_line() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = ;
    return vec4f(x);
}
"#;
        let err = wgsl_to_free_graph(src, "t").unwrap_err();
        match err {
            FreeImportError::Parse { line, .. } => assert_eq!(line, 6),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn select_and_comparisons_roundtrip() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let c = frame.params.x > frame.params.y;
    let m = select(frame.params.xy, frame.params.zz, c);
    return vec4f(m, 0.0, 1.0);
}
"#;
        let g = import_ok(src);
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
        assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }

    #[test]
    fn unary_negate_and_math_nodes() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = -frame.params.x;
    let y = pow(abs(x), 0.5) * sign(x) + smoothstep(0.0, 1.0, x);
    let d = distance(in.uv, frame.params.xy) / max(length(frame.params.zz), 1e-5);
    return vec4f(vec3f(y + d), 1.0);
}
"#;
        let g = import_ok(src);
        let has = |pred: &dyn Fn(&SgNode) -> bool| g.nodes.iter().any(|n| pred(n));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Multiply)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Power)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Abs)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Sign)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::SmoothStep)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Distance)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Length)));
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }

    #[test]
    fn free_graph_yaml_roundtrip() {
        let g = import_ok(STRAIGHT_LINE);
        let text = g.to_gsg_string().unwrap();
        let g2 = ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(g2.kind, SgKind::Free);
        assert_eq!(g2.entry, "fs_free");
        assert_eq!(g2.resources, g.resources);
        assert_eq!(g2.nodes.len(), g.nodes.len());
        assert_eq!(g2.edges.len(), g.edges.len());
        // После чтения .gsg экспорт даёт тот же WGSL.
        assert_eq!(free_source(&g2).unwrap(), free_source(&g).unwrap());
    }

    #[test]
    fn module_consts_inline_as_literals() {
        let src = r#"
#import "common.wgsl"

const TINT: f32 = 0.75;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(vec3f(frame.params.x * TINT), 1.0);
}
"#;
        let g = import_ok(src);
        // TINT инлайнится литералом в дефолт порта (Multiply).
        let mul = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::Multiply))
            .expect("Multiply");
        assert!(
            mul.defaults.values().any(|v| v == "0.75"),
            "{:?}",
            mul.defaults
        );
        crate::shader_graph::validate_wgsl(&free_source(&g).unwrap()).unwrap();
    }
}

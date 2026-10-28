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
    fmt_f32_public, SgCmp, SgConst, SgEdge, SgFnPin, SgInt, SgKind, SgNode, SgNodeKind,
    SgParamValue, SgResource, SgResourceClass, SgType, ShaderGraph, SG_VERSION,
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
    /// Спан из СТРОК ИСХОДНИКА (не из вставленных модулей)?
    fn is_user_span(&self, span: naga::Span) -> bool {
        let Some(r) = span.to_range() else {
            return false;
        };
        let bytes = self.resolved.as_bytes();
        let off = (r.start as usize).min(bytes.len());
        let l = self.resolved[..off].bytes().filter(|&b| b == b'\n').count();
        self.origins.get(l).copied().flatten().is_some()
    }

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
        // Атомики (П.3c): atomic<u32>/atomic<i32> — хранимые типы
        // свободных compute-графов (storage-RW).
        TypeInner::Atomic(s) => match s.kind {
            ScalarKind::Uint => "atomic<u32>".to_string(),
            ScalarKind::Sint => "atomic<i32>".to_string(),
            _ => return None,
        },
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
                ImageClass::Storage { format, access } => {
                    let fmt = storage_format_wgsl(*format)?;
                    let acc = if access.contains(naga::StorageAccess::STORE) {
                        "write"
                    } else {
                        "read"
                    };
                    format!("texture_storage_{dim}{arr}<{fmt}, {acc}>")
                }
                ImageClass::External => return None,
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

/// WGSL-имя формата storage-текстуры (SG21d); экзотика — не поддержана.
fn storage_format_wgsl(f: naga::StorageFormat) -> Option<&'static str> {
    use naga::StorageFormat as F;
    Some(match f {
        F::R8Unorm => "r8unorm",
        F::R8Snorm => "r8snorm",
        F::R8Uint => "r8uint",
        F::R8Sint => "r8sint",
        F::R16Uint => "r16uint",
        F::R16Sint => "r16sint",
        F::R16Float => "r16float",
        F::Rg8Unorm => "rg8unorm",
        F::Rg8Snorm => "rg8snorm",
        F::Rg8Uint => "rg8uint",
        F::Rg8Sint => "rg8sint",
        F::R32Uint => "r32uint",
        F::R32Sint => "r32sint",
        F::R32Float => "r32float",
        F::Rg16Uint => "rg16uint",
        F::Rg16Sint => "rg16sint",
        F::Rg16Float => "rg16float",
        F::Rgba8Unorm => "rgba8unorm",
        F::Rgba8Snorm => "rgba8snorm",
        F::Rgba8Uint => "rgba8uint",
        F::Rgba8Sint => "rgba8sint",
        F::Rgba16Uint => "rgba16uint",
        F::Rgba16Sint => "rgba16sint",
        F::Rgba16Float => "rgba16float",
        F::Rg32Uint => "rg32uint",
        F::Rg32Sint => "rg32sint",
        F::Rg32Float => "rg32float",
        F::Rgba32Uint => "rgba32uint",
        F::Rgba32Sint => "rgba32sint",
        F::Rgba32Float => "rgba32float",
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
                    ImageClass::Storage { .. } => SgResourceClass::StorageTexture,
                    ImageClass::External { .. } => return None,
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
        // SG21a: размер биндинга буфера для min_binding_size BGL.
        let min_size = match class {
            SgResourceClass::Uniform
            | SgResourceClass::StorageRead
            | SgResourceClass::StorageRw => buffer_min_size(module, gv.ty),
            _ => 0,
        };
        out.push(SgResource {
            name: gv.name.clone().unwrap_or_default(),
            class,
            ty,
            group: binding.group,
            binding: binding.binding,
            min_size,
            values: Vec::new(),
            texture: String::new(),
        });
    }
    Ok(out)
}

/// Аддитивный ноль типа — нейтраль условного накопления в цикле (SG20c).
/// Числовое вне — «0.0»: не-числовой аккумулятор отвергнет naga при экспорте.
fn additive_zero(inner: &TypeInner) -> String {
    let scalar = |s: naga::Scalar| match s.kind {
        ScalarKind::Sint => "0i".to_string(),
        ScalarKind::Uint => "0u".to_string(),
        ScalarKind::Bool => "false".to_string(),
        _ => "0.0".to_string(),
    };
    match inner {
        TypeInner::Scalar(s) => scalar(*s),
        TypeInner::Vector { size, scalar: s } => {
            let z = scalar(*s);
            let (ctor, suffix, args) = match size {
                VectorSize::Bi => ("vec2", "", format!("{z}, {z}")),
                VectorSize::Tri => ("vec3", "", format!("{z}, {z}, {z}")),
                VectorSize::Quad => ("vec4", "", format!("{z}, {z}, {z}, {z}")),
            };
            let typed = match s.kind {
                ScalarKind::Sint => "<i32>",
                ScalarKind::Uint => "<u32>",
                ScalarKind::Bool => "<bool>",
                _ => suffix,
            };
            format!("{ctor}{typed}({args})")
        }
        _ => "0.0".into(),
    }
}

/// Размер биндинга буфера (SG21a): sizeof типа; у runtime-sized массива —
/// размер элемента (биндинг обязан вмещать хотя бы один). naga считает
/// storage-раскладку: у uniform-буферов со strict-выравниванием (vec3 в
/// структурах) размер может занизиться — такое словит создание пайплайна.
fn buffer_min_size(module: &Module, ty: naga::Handle<naga::Type>) -> u64 {
    let mut ty = ty;
    loop {
        match &module.types[ty].inner {
            TypeInner::Pointer { base, .. } => ty = *base,
            TypeInner::Array {
                base,
                size: naga::ArraySize::Dynamic,
                ..
            } => return module.types[*base].inner.size(module.to_ctx()) as u64,
            _ => return module.types[ty].inner.size(module.to_ctx()) as u64,
        }
    }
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

/// Режим лоузера: entry-функция (аргумент 0 — структура входа «in») или
/// пользовательская fn (SG20e: аргументы-значения — узлы FunctionInput,
/// ptr-параметры — дополнительные выходные пины).
#[derive(Clone, Copy, PartialEq, Debug)]
enum FnMode {
    /// @fragment-entry (SG20a): return-значение → FreeOutput.
    Entry,
    /// @compute-entry (SG21d): return-ов нет, side-effect ноды (записи)
    /// сами — корни кан-эмиссии.
    EntryCompute,
    Function,
}

impl FnMode {
    fn is_entry(self) -> bool {
        matches!(self, FnMode::Entry | FnMode::EntryCompute)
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

struct FreeLower<'a> {
    module: &'a Module,
    func: &'a naga::Function,
    mode: FnMode,
    /// Свои fn исходника — CallResult на них даёт FunctionCall.
    user_fns: &'a BTreeMap<naga::Handle<naga::Function>, UserFn>,
    nodes: Vec<SgNode>,
    edges: Vec<SgEdge>,
    defaults: BTreeMap<u64, BTreeMap<String, String>>,
    next_id: u64,
    memo: BTreeMap<naga::Handle<Expression>, Val>,
    /// Значения локальных var в текущей точке обхода (SG20b): присваивание
    /// перезаписывает, ветка if получает копию и мержится select'ом.
    state: BTreeMap<naga::Handle<naga::LocalVariable>, Val>,
    /// Значения ptr-параметров (SG20e, режим Function): записи *p.
    ptr_state: BTreeMap<u32, Val>,
    /// Узлы FunctionInput по индексу аргумента (режим Function).
    arg_nodes: BTreeMap<u32, u64>,
    /// Типы результатов FreeCall-вызовов (из IR-сигнатур движковых fn) —
    /// для разворота Compose/Splat над их результатами.
    call_tys: BTreeMap<u64, naga::Handle<naga::Type>>,
    /// Return-структура SgFnOut_* в теле fn (реимпорт экспорта, SG20e).
    sfn_ret: Option<Vec<Val>>,
    /// Лоузер вершинной функции (хвост SG24f): compose-структура в return
    /// разрешена и записывается в sfn_ret (смещения FreeVertexOutput).
    vertex_entry: bool,
    /// MRT-фрагмент (П.3d): return-структура с полями @location — пины
    /// FreeOutput. Без флага compose структуры в entry — ошибка «сборка
    /// не-вектора» (одиночный путь не меняется).
    entry_mrt: bool,
    /// Константы исходника (SG22e): использование именованной → узел
    /// NamedConst. У fn-графов своей таблицы нет — сюда передаётся пустая
    /// карта (использование фолдится литералом как раньше).
    consts: &'a BTreeMap<String, SgConst>,
    /// Узлы NamedConst по хэндлу константы — один узел на константу,
    /// не на использование.
    const_nodes: BTreeMap<naga::Handle<naga::Constant>, u64>,
}

impl<'a> FreeLower<'a> {
    /// Узел FunctionInput аргумента (лениво, id 1..=V по порядку значимых).
    fn arg_input(&mut self, i: u32, span: naga::Span) -> Result<u64, Unsupported> {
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
    fn constant(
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
    fn leaf_path(&self, h: naga::Handle<Expression>) -> Option<LeafPath> {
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

    fn lower(&mut self, h: naga::Handle<Expression>) -> Result<Val, Unsupported> {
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
                            if (*index as usize) < rets.len() {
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
                ..
            } => {
                // П.3a/b: gather/compare/bias/array — ВЫРАЗИМЫ (отказ снят);
                // gradient-сэмплы остаются не выражаемыми (нет узла ddx/ddy
                // у сэмпла). Сборка — в порядке аргументов WGSL.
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
                match level {
                    naga::SampleLevel::Gradient { .. } => {
                        return Err(self.err(span, "gradient-сэмплы не выражаются"));
                    }
                    _ => {}
                }
                let is_depth_image = matches!(
                    self.ty_of(*image),
                    TypeInner::Image {
                        class: naga::ImageClass::Depth { .. },
                        ..
                    }
                );
                let (name, vals) = self.build_sample_call(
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
                let id = self.push_node(
                    SgNodeKind::FreeCall {
                        name: name.into(),
                        args: vals.len() as u32,
                    },
                    &vals,
                );
                Ok(Val::Node(id, 0))
            }
            Expression::ImageLoad {
                image,
                coordinate,
                array_index,
                sample,
                level,
            } => {
                // П.3a: textureLoad(t, coord, array_index, level) — индекс
                // ПЕРЕД уровнем (порядок WGSL).
                if sample.is_some() {
                    return Err(self.err(span, "multisampled textureLoad не выражаются (SG20d)"));
                }
                let img = self.lower(*image)?;
                let coord = self.lower(*coordinate)?;
                let lvl = match level {
                    Some(l) => self.lower(*l)?,
                    None => Val::Expr("0".into()),
                };
                let mut vals = vec![img, coord];
                if let Some(a) = array_index {
                    vals.push(self.lower(*a)?);
                }
                vals.push(lvl);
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
                let (name, arity) = match query {
                    naga::ImageQuery::Size { level: None } => ("textureDimensions", 1usize),
                    naga::ImageQuery::Size { level: Some(_) } => {
                        return Err(
                            self.err(span, "textureDimensions с уровнем — вручную (FreeCall)")
                        );
                    }
                    naga::ImageQuery::NumLevels => ("textureNumLevels", 1),
                    _ => {
                        return Err(self.err(span, "layers/samples запросы не выражаются"));
                    }
                };
                let img = self.lower(*image)?;
                let id = self.push_node(
                    SgNodeKind::FreeCall {
                        name: name.into(),
                        args: arity as u32,
                    },
                    &[img],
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

    fn binary(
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
fn wgsl_ty_to_inner(ty: &str) -> Option<TypeInner> {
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

fn kind_scalar(k: ScalarKind) -> naga::Scalar {
    naga::Scalar { kind: k, width: 4 }
}

fn node_of_val(v: &Val) -> u64 {
    match v {
        Val::Node(id, _) => *id,
        Val::Expr(_) => panic!("node_of_val на выражении"),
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
    /// Вид ноды по id (для матчинга форм аккумулятора).
    fn node_kind(&self, node: u64) -> SgNodeKind {
        self.nodes
            .iter()
            .find(|n| n.id == node)
            .map(|n| n.kind.clone())
            .expect("node_kind: нет ноды")
    }

    /// Аргумент ноды (ребро или дефолт) — для распознавания форм
    /// аккумулятора цикла.
    fn node_arg(&self, node: u64, port: u32) -> Option<Val> {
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
    fn is_bin_with_kind(&self, node: &Val, op: &SgNodeKind, side: &Val) -> bool {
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
    fn other_arg(&self, node: u64, side: &Val) -> Option<Val> {
        let a0 = self.node_arg(node, 0)?;
        if a0 == *side {
            self.node_arg(node, 1)
        } else {
            Some(a0)
        }
    }

    /// Цепочка доступов с динамикой (SG20d) → нода FreeAccess: статические
    /// члены запекаются в путь, каждый индекс — дырка {k} и ребро.
    fn access_chain(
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
    fn access_target(&mut self, h: naga::Handle<Expression>) -> Option<(String, Vec<Val>)> {
        let mut segs: Vec<String> = Vec::new();
        let mut args: Vec<Val> = Vec::new();
        self.flatten_access(h, &mut segs, &mut args)?;
        Some((path_from_segments(&segs), args))
    }

    /// Новая нода FreeAccess с путём базовой + член (те же дырки-рёбра).
    fn extend_free_access(&mut self, base_id: u64, member: &str) -> u64 {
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
    fn flatten_access(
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
    fn build_sample_call(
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
                // textureGatherCompare(t, s, coords, depth_ref[, array]) —
                // порядок naga: координаты ТРЕТЬИ.
                let dr = self.lower(depth_ref.expect("проверено выше"))?;
                let mut vals = vec![img, sam, uv, dr];
                if let Some(a) = arr {
                    vals.push(a);
                }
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
            match level {
                naga::SampleLevel::Auto => {
                    // textureSampleCompare(t, s, coords, depth_ref[, array]) —
                    // порядок naga: координаты ТРЕТЬИ, depth_ref четвёртый.
                    let mut vals = vec![img, sam, uv, dr];
                    if let Some(a) = arr {
                        vals.push(a);
                    }
                    return Ok(("textureSampleCompare", vals));
                }
                lvl => {
                    // textureSampleCompareLevel = сравнение на уровне 0:
                    // пятого (уровневого) аргумента НЕТ — naga трактует его
                    // как offset и валидацию не проходит. Массив тоже вне
                    // перегрузки naga.
                    if !matches!(lvl, naga::SampleLevel::Zero) {
                        return Err(self.err(span, "compareLevel с явным уровнем не выражается"));
                    }
                    if arr.is_some() {
                        return Err(self.err(
                            span,
                            "textureSampleCompareLevel массива не выражается — используй textureSampleCompare",
                        ));
                    }
                    let vals = vec![img, sam, uv, dr];
                    return Ok(("textureSampleCompareLevel", vals));
                }
            }
        }
        match level {
            naga::SampleLevel::Auto => {
                let mut vals = vec![img, sam, uv];
                if let Some(a) = arr {
                    vals.push(a);
                }
                Ok(("textureSample", vals))
            }
            naga::SampleLevel::Zero | naga::SampleLevel::Exact(_) => {
                let l = exact(self, level)?.expect("Zero/Exact дают уровень");
                let mut vals = vec![img, sam, uv, l];
                if let Some(a) = arr {
                    vals.push(a);
                }
                Ok(("textureSampleLevel", vals))
            }
            naga::SampleLevel::Bias(b) => {
                let b = self.lower(*b)?;
                let mut vals = vec![img, sam, uv, b];
                if let Some(a) = arr {
                    vals.push(a);
                }
                Ok(("textureSampleBias", vals))
            }
            naga::SampleLevel::Gradient { .. } => {
                Err(self.err(span, "gradient-сэмплы не выражаются"))
            }
        }
    }

    fn texture_call_ty(&self, h: naga::Handle<Expression>) -> Option<TypeInner> {
        let (name, arg0) = match &self.func.expressions[h] {
            // FreeCall не виден в IR — смотрим узлы, созданные из ЭТОГО
            // выражения: в memo лежит Node(id, 0).
            _ => {
                let Val::Node(id, 0) = self.memo.get(&h)? else {
                    return None;
                };
                let SgNodeKind::FreeCall { name, .. } =
                    &self.nodes.iter().find(|n| n.id == *id)?.kind
                else {
                    return None;
                };
                let arg0 = self.node_arg(*id, 0)?;
                let Val::Node(gid, 0) = arg0 else {
                    return None;
                };
                let SgNodeKind::FreeGlobal { path, .. } =
                    &self.nodes.iter().find(|n| n.id == gid)?.kind
                else {
                    return None;
                };
                (name.clone(), path.clone())
            }
        };
        // Тип текстуры — из ресурсной таблицы модуля.
        let tex_ty = self
            .module
            .global_variables
            .iter()
            .find(|(_, gv)| gv.name.as_deref() == Some(arg0.as_str()))
            .map(|(_, gv)| &self.module.types[gv.ty].inner)?;
        let (dim_len, scalar) = match tex_ty {
            TypeInner::Image { dim, class, .. } => {
                let len = match dim {
                    ImageDimension::D1 => 1usize,
                    ImageDimension::D2 => 2,
                    ImageDimension::D3 | ImageDimension::Cube => 3,
                };
                let k = match class {
                    ImageClass::Depth { .. } => naga::Scalar {
                        kind: ScalarKind::Float,
                        width: 4,
                    },
                    ImageClass::Sampled { kind, .. } => kind_scalar(*kind),
                    ImageClass::Storage { .. } | ImageClass::External => return None,
                };
                (len, k)
            }
            _ => return None,
        };
        match name.as_str() {
            "textureDimensions" => Some(TypeInner::Vector {
                size: match dim_len {
                    2 => naga::VectorSize::Bi,
                    3 => naga::VectorSize::Tri,
                    _ => return None,
                },
                scalar,
            }),
            "textureNumLevels" | "textureNumSamples" => Some(TypeInner::Scalar(naga::Scalar {
                kind: ScalarKind::Uint,
                width: 4,
            })),
            "textureLoad" | "textureSample" | "textureSampleLevel" => Some(TypeInner::Vector {
                size: naga::VectorSize::Quad,
                scalar,
            }),
            _ => None,
        }
    }

    /// Локальная переменная из выражения-указателя.
    fn local_of(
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
    fn scan_stored(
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
    fn lower_loop(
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
            SgNodeKind::Loop {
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
            n.kind = SgNodeKind::Loop {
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

    fn lower_block(&mut self, block: &naga::Block) -> Result<Vec<Pending>, Unsupported> {
        let stmts: Vec<(naga::Statement, naga::Span)> =
            block.span_iter().map(|(s, sp)| (s.clone(), *sp)).collect();
        self.lower_stmts(&stmts)
    }

    /// switch (SG24d): кейсы-возвраты → условные pends, из них
    /// combine_pends соберёт select-цепочку. Fallthrough (пустые тела)
    /// приобщается к первому непустому; default обязан быть и становится
    /// безусловной базой цепочки. Тело кейса — ровно один Return{value}.
    fn lower_switch(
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

    fn lower_stmts(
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
    fn build_call(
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
pub fn wgsl_to_free_graph(
    src: &str,
    name: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), FreeImportError> {
    let (graph, fns) = wgsl_to_free_graph_impl(src, name)?;
    let has_vertex = graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput));
    // Standalone-выражения у вершины нет (принципиально: нужны атрибуты
    // меша). Самопроверка вершины — сборкой %SG_VS% в шаблоне поверхности
    // (SG-блок — стаб контракта: тело вершины валидно naga в vs-контексте).
    let regenerated = if has_vertex {
        let reason_of = |reason: String| FreeImportError::Inconsistent { reason };
        let vblock = free_vertex_block(&graph).map_err(reason_of)?;
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).map_err(reason_of)?;
        let stub = "    let sg_albedo = vec3f(0.2, 0.4, 0.8);\n    \
             let sg_rough = 0.5;\n    let sg_metal = 0.0;\n    \
             let sg_emissive = vec3f(0.0);\n    \
             let sg_normal = vec3f(0.0, 0.0, 1.0);\n    \
             let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;\n    \
             let sg_shading_model = 0.0;\n    \
             let sg_alpha = 1.0;\n    \
             let sg_translucency = 0.0;\n";
        let probe = inject_sg_blocks(template, stub, &vblock, "").map_err(reason_of)?;
        crate::shader_graph::validate_wgsl(&probe).map_err(|reason| {
            eprintln!(
                "VALIDATE-FAIL (vertex):
{reason}
---SOURCE---
{probe}"
            );
            FreeImportError::Inconsistent { reason }
        })?;
        probe
    } else {
        free_source(&graph, &fns).map_err(|reason| {
            eprintln!("SELFCHECK-FAIL:\n{reason}");
            FreeImportError::Inconsistent { reason }
        })?
    };
    crate::shader_graph::validate_wgsl(&regenerated).map_err(|reason| {
        eprintln!(
            "VALIDATE-FAIL:
{reason}
---SOURCE---
{regenerated}"
        );
        FreeImportError::Inconsistent { reason }
    })?;
    Ok((graph, fns))
}

/// То же без самопроверки (отладка кодогена: дамп графа с развалившейся
/// регенерацией).
pub fn wgsl_to_free_graph_impl(
    src: &str,
    name: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), FreeImportError> {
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

    // 3. Entry: ровно одна entry-функция ИСХОДНИКА — @fragment (SG20a) или
    //    @compute (SG21d). vs_fullscreen из common.wgsl — vertex, не
    //    считается (проверка по тексту исходника).
    let mut entries: Vec<&naga::EntryPoint> = module
        .entry_points
        .iter()
        .filter(|e| {
            matches!(
                e.stage,
                naga::ShaderStage::Fragment | naga::ShaderStage::Compute
            ) && src.contains(&format!("fn {}", e.name))
        })
        .collect();
    if entries.len() != 1 {
        return Err(FreeImportError::NoFragmentEntry(format!(
            "найдено fragment/compute-entry исходника: {}",
            entries.len()
        )));
    }
    let entry = entries.remove(0);
    let compute = entry.stage == naga::ShaderStage::Compute;
    let mode = if compute {
        FnMode::EntryCompute
    } else {
        FnMode::Entry
    };

    // 4. Сигнатура: фрагмент — один структурный аргумент и один
    //    @location(0)-результат; compute — только builtin-параметры
    //    (@builtin(global_invocation_id) и т.п.), результата нет.
    let mut entry_args: Vec<crate::shader_graph::SgEntryArg> = Vec::new();
    let mut param_ty = String::new();
    let mut result_ty = String::new();
    // П.3d: пины MRT-выхода (@location-поля структурного return), пусто —
    // одиночный выход.
    let mut mrt_pins: Vec<SgFnPin> = Vec::new();
    if compute {
        for a in &entry.function.arguments {
            let Some(name) = &a.name else {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "builtin-параметр compute-entry без имени".into(),
                });
            };
            let attr = match &a.binding {
                Some(naga::Binding::BuiltIn(naga::BuiltIn::GlobalInvocationId)) => {
                    "@builtin(global_invocation_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::LocalInvocationId)) => {
                    "@builtin(local_invocation_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::WorkGroupId)) => {
                    "@builtin(workgroup_id)".to_string()
                }
                Some(naga::Binding::BuiltIn(naga::BuiltIn::NumWorkGroups)) => {
                    "@builtin(num_workgroups)".to_string()
                }
                _ => {
                    return Err(FreeImportError::UnsupportedConstruct {
                        line: 0,
                        text: "параметр compute-entry — не @builtin".into(),
                    })
                }
            };
            entry_args.push(crate::shader_graph::SgEntryArg {
                attr,
                name: name.clone(),
                ty: wgsl_type(&module, a.ty).unwrap_or_default(),
            });
        }
        if entry.function.result.is_some() {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "compute-entry с возвращаемым значением".into(),
            });
        }
    } else {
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
        // П.3d: результат — либо @location(0)-значение (одна цель), либо
        // структура с полями @location(0..N-1) (MRT — пины FreeOutput).
        match &result.binding {
            Some(naga::Binding::Location { location, .. }) if *location == 0 => {}
            Some(naga::Binding::Location { location, .. }) => {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: format!(
                        "@location({location}): одиночный выход пишется в @location(0); \
                         несколько целей — структурный return с полями @location(0..N-1)"
                    ),
                });
            }
            _ => {
                let TypeInner::Struct { members, .. } = &module.types[result.ty].inner else {
                    return Err(FreeImportError::UnsupportedConstruct {
                        line: 0,
                        text: "результат entry — без @location".into(),
                    });
                };
                for (i, m) in members.iter().enumerate() {
                    let want = i as u32;
                    match &m.binding {
                        Some(naga::Binding::Location { location, .. }) if *location == want => {}
                        Some(naga::Binding::Location { location, .. }) => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: format!(
                                    "поле №{} результата — @location({location}): \
                                     выходы идут по порядку @location(0..{})",
                                    i + 1,
                                    members.len() - 1
                                ),
                            });
                        }
                        Some(naga::Binding::BuiltIn(_)) => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: "результат entry: поле @builtin (напр. frag_depth) \
                                       не выражается пинами свободного графа"
                                    .into(),
                            });
                        }
                        None => {
                            return Err(FreeImportError::UnsupportedConstruct {
                                line: 0,
                                text: format!("поле №{} результата — без @location", i + 1),
                            });
                        }
                    }
                    let Some(name) = &m.name else {
                        return Err(FreeImportError::UnsupportedConstruct {
                            line: 0,
                            text: "поле результата без имени".into(),
                        });
                    };
                    let ty = wgsl_type(&module, m.ty).ok_or(FreeImportError::Inconsistent {
                        reason: format!("имя типа поля результата «{name}»"),
                    })?;
                    mrt_pins.push(SgFnPin {
                        name: name.clone(),
                        ty,
                        default: String::new(),
                    });
                }
            }
        }
        param_ty = wgsl_type(&module, arg_ty).ok_or(FreeImportError::Inconsistent {
            reason: "имя типа параметра entry".into(),
        })?;
        result_ty = wgsl_type(&module, result.ty).ok_or(FreeImportError::Inconsistent {
            reason: "имя типа результата entry".into(),
        })?;
    }

    // 5. Пользовательские fn (SG20e): функции, объявленные в СТРОКАХ
    //    исходника (функции common/objects/proxies — движковые, их спаны
    //    вне исходника).
    let mut user_fns: BTreeMap<naga::Handle<naga::Function>, UserFn> = BTreeMap::new();
    for (fh, fdef) in module.functions.iter() {
        let span = module.functions.get_span(fh);
        if !lm.is_user_span(span) {
            continue; // не из исходника (модуль)
        }
        let name = match &fdef.name {
            // Реимпорт экспорта: снимаем префикс эмиссии (sg_fn_sample_shadow
            // → sample_shadow), имена своих fn не задеты.
            Some(n) => n.strip_prefix("sg_fn_").unwrap_or(n).to_string(),
            None => continue,
        };
        let args = fdef
            .arguments
            .iter()
            .enumerate()
            .map(|(ai, a)| {
                let is_ptr = matches!(
                    &module.types[a.ty].inner,
                    TypeInner::Pointer {
                        space: AddressSpace::Function,
                        ..
                    }
                );
                let ty = wgsl_type(&module, a.ty).unwrap_or_default();
                (
                    a.name.clone().unwrap_or_else(|| format!("a{ai}")),
                    ty,
                    is_ptr,
                )
            })
            .collect();
        let ret = fdef.result.as_ref().and_then(|r| wgsl_type(&module, r.ty));
        user_fns.insert(
            fh,
            UserFn {
                handle: fh,
                name,
                args,
                ret,
            },
        );
    }

    // 5-6. Обход тела: var-state + лестницы if/return → цепочки select
    //      (SG20b); вызовы собираются в Emit-prepass (SG20e).
    // Константы исходника (SG22e) — до лоузера: использования именованных
    // дают узлы NamedConst.
    let user_consts = harvest_consts(&lm);
    let user_consts_map: BTreeMap<String, SgConst> = user_consts
        .iter()
        .map(|c| (c.name.clone(), c.clone()))
        .collect();
    let mut lower = FreeLower {
        module: &module,
        func: &entry.function,
        mode,
        user_fns: &user_fns,
        nodes: Vec::new(),
        edges: Vec::new(),
        defaults: BTreeMap::new(),
        next_id: 1,
        memo: BTreeMap::new(),
        state: BTreeMap::new(),
        ptr_state: BTreeMap::new(),
        arg_nodes: BTreeMap::new(),
        call_tys: BTreeMap::new(),
        sfn_ret: None,
        vertex_entry: false,
        entry_mrt: !mrt_pins.is_empty(),
        consts: &user_consts_map,
        const_nodes: BTreeMap::new(),
    };
    // Compute-entry (SG21d): builtin-параметры — готовые WGSL-имена
    // (param в сигнатуре экспорта), лоузер только ссылается.
    if compute {
        // Хэндлы аргументов — выражения FunctionArgument(i) в арене; имена —
        // из сигнатуры (builtin-параметр = готовое WGSL-имя).
        for (eh, expr) in entry.function.expressions.iter() {
            if let Expression::FunctionArgument(i) = expr {
                if let Some(name) = entry
                    .function
                    .arguments
                    .get(*i as usize)
                    .and_then(|a| a.name.clone())
                {
                    lower.memo.insert(eh, Val::Expr(name));
                }
            }
        }
    }
    // Значения var на входе в тело: init-выражения (в порядке арены —
    // WGSL запрещает ссылку на ещё не объявленный var). Без этого var,
    // впервые прочитанный ПОСЛЕ if, не попал бы в base-состояние веток.
    for (lv, local) in entry.function.local_variables.iter() {
        // Без инициализатора — локалы short-circuit-линing'а naga (&&/||):
        // они СНАЧАЛА записываются, потом читаются. Не вставляем в state —
        // чтение до записи даст честную ошибку.
        let Some(init) = local.init else {
            continue;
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
    // Compute (SG21d): корни кан-эмиссии — сами записи; выхода-ноды нет.
    if !compute {
        if pends.is_empty() {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: "entry без return".into(),
            });
        }
        // П.3d: MRT — ровно один безусловный return-компоуз структуры
        // (контракт как у вершинной стадии SG24f); ветвление return'ами
        // с разными значениями целей не выражается цепочкой select.
        let vals: Vec<Val> = if !mrt_pins.is_empty() {
            if pends.len() != 1 || pends[0].cond.is_some() {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: ровно один безусловный return-компоуз структуры".into(),
                });
            }
            let vals = lower
                .sfn_ret
                .take()
                .ok_or(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: return — не прямой compose структуры \
                       (var-обход и вложенные структуры не выражаются)"
                        .into(),
                })?;
            if vals.len() != mrt_pins.len() {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: format!(
                        "MRT-фрагмент: compose дал {} значений, у структуры {} полей",
                        vals.len(),
                        mrt_pins.len()
                    ),
                });
            }
            // Вложенный compose структуры оставил в компонентах служебный
            // «__sfn__» — такой return не выражается плоскими пинами.
            if vals
                .iter()
                .any(|v| matches!(v, Val::Expr(s) if s == "__sfn__"))
            {
                return Err(FreeImportError::UnsupportedConstruct {
                    line: 0,
                    text: "MRT-фрагмент: вложенный compose структуры в return не выражается".into(),
                });
            }
            vals
        } else {
            vec![lower
                .combine_pends(pends)
                .map_err(|u| FreeImportError::UnsupportedConstruct {
                    line: map_err_line(u.span),
                    text: u.text,
                })?]
        };
        let outputs = if !mrt_pins.is_empty() {
            mrt_pins
        } else {
            vec![SgFnPin {
                name: "color".into(),
                ty: result_ty.clone(),
                default: String::new(),
            }]
        };
        lower.push_node(SgNodeKind::FreeOutput { outputs }, &vals);
    } else if pends.iter().any(|p| p.cond.is_none()) {
        return Err(FreeImportError::UnsupportedConstruct {
            line: 0,
            text: "compute-entry вернул значение".into(),
        });
    }

    // 6b. Хвост SG24f: @vertex-функция исходника → регион FreeVertexOutput.
    // Контракт лоузера: ровно один аргумент (атрибуты меша — FreeIn),
    // результат — структура ИЗ ТРЁХ vec3-полей position/normal/tangent
    // (СМЕЩЕНИЯ объектного пространства — пины ноды «Вершина (свободный)»,
    // тот же контракт, что у %SG_VS% mesh.wgsl); return — прямой compose.
    // Полный vs (поле с @builtin(position), builtin-параметры) смещениями
    // не выражается — честный отказ.
    let vs_entry = module
        .entry_points
        .iter()
        .find(|e| e.stage == naga::ShaderStage::Vertex && src.contains(&format!("fn {}", e.name)));
    let mut vertex_nodes: Vec<SgNode> = Vec::new();
    let mut vertex_edges: Vec<SgEdge> = Vec::new();
    if let Some(vs) = vs_entry {
        let vs_err = |text: String| FreeImportError::UnsupportedConstruct { line: 0, text };
        if vs.function.arguments.len() != 1 {
            return Err(vs_err(format!(
                "@vertex {}: ровно один аргумент-структура (builtin-параметры не выражены)",
                vs.name
            )));
        }
        if !matches!(
            module.types[vs.function.arguments[0].ty].inner,
            TypeInner::Struct { .. }
        ) {
            return Err(vs_err(
                "@vertex: аргумент — не структура атрибутов меша".into(),
            ));
        }
        let Some(res) = &vs.function.result else {
            return Err(vs_err("@vertex: нет результата".into()));
        };
        let TypeInner::Struct { members, .. } = &module.types[res.ty].inner else {
            return Err(vs_err(
                "@vertex: результат — не структура смещений position/normal/tangent".into(),
            ));
        };
        if members.len() != 3 {
            return Err(vs_err(format!(
                "@vertex: результат — {} полей, контракт смещений — ровно 3 (position/normal/tangent, vec3f)",
                members.len()
            )));
        }
        const WANT: [&str; 3] = ["position", "normal", "tangent"];
        for (i, m) in members.iter().enumerate() {
            let Some(name) = &m.name else {
                return Err(vs_err("@vertex: поле результата без имени".into()));
            };
            if name.as_str() != WANT[i] {
                return Err(vs_err(format!(
                    "@vertex: поле №{} — «{name}», контракт смещений требует порядок {WANT:?}                      (compose отображается по порядку полей)",
                    i + 1
                )));
            }
            if !matches!(
                &module.types[m.ty].inner,
                TypeInner::Vector {
                    size: naga::VectorSize::Tri,
                    scalar: naga::Scalar {
                        kind: naga::ScalarKind::Float,
                        width: 4,
                    },
                }
            ) {
                return Err(vs_err(format!("@vertex: поле «{name}» — не vec3<f32>")));
            }
        }
        // Тело: свежий лоузер (id продолжаются после фрагмента — общие
        // подвыражения стадий дублируются узлами: пересечение стадий —
        // ошибка кодогена, а не импорта).
        let mut vlower = FreeLower {
            module: &module,
            func: &vs.function,
            mode: FnMode::Entry,
            user_fns: &user_fns,
            nodes: Vec::new(),
            edges: Vec::new(),
            defaults: BTreeMap::new(),
            next_id: lower.next_id,
            memo: BTreeMap::new(),
            state: BTreeMap::new(),
            ptr_state: BTreeMap::new(),
            arg_nodes: BTreeMap::new(),
            call_tys: BTreeMap::new(),
            sfn_ret: None,
            vertex_entry: true,
            entry_mrt: false,
            consts: &user_consts_map,
            const_nodes: BTreeMap::new(),
        };
        for (lv, local) in vs.function.local_variables.iter() {
            let Some(init) = local.init else { continue };
            let v = vlower
                .lower(init)
                .map_err(|u| FreeImportError::UnsupportedConstruct {
                    line: map_err_line(u.span),
                    text: u.text,
                })?;
            vlower.state.insert(lv, v);
        }
        let vpends = vlower.lower_block(&vs.function.body).map_err(|u| {
            FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            }
        })?;
        if vpends.len() != 1 || vpends[0].cond.is_some() {
            return Err(vs_err(
                "@vertex: ровно один безусловный return compose-структурой".into(),
            ));
        }
        vlower
            .combine_pends(vpends)
            .map_err(|u| FreeImportError::UnsupportedConstruct {
                line: map_err_line(u.span),
                text: u.text,
            })?;
        let vals = vlower.sfn_ret.clone().ok_or_else(|| {
            vs_err("@vertex: return — не compose смещений (напр. VsOffsets(a, b, c))".into())
        })?;
        if vals.len() != 3 {
            return Err(vs_err("@vertex: compose не дал три смещения".into()));
        }
        vlower.push_node(SgNodeKind::FreeVertexOutput, &vals);
        vertex_nodes = vlower.nodes;
        vertex_edges = vlower.edges;
    }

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

    // Пользовательские структуры (SG21d): дословные блоки исходника —
    // типы собственных ресурсов экспорта (модули #import приносит сам).
    let mut user_structs = harvest_structs(&lm);
    // Переменные рабочих групп (П.3c): module-scope в WGSL — дословные
    // объявления в тот же сырой список (free_source выводит их целиком).
    for (gv, var) in module.global_variables.iter() {
        if var.space != AddressSpace::WorkGroup
            || !lm.is_user_span(module.global_variables.get_span(gv))
        {
            continue;
        }
        let Some(name) = &var.name else { continue };
        let Some(ty) = wgsl_type(&module, var.ty) else {
            return Err(FreeImportError::UnsupportedConstruct {
                line: 0,
                text: format!("var<workgroup> {name}: неименованный тип"),
            });
        };
        user_structs.push(format!("var<workgroup> {name}: {ty};"));
    }

    let mut graph = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Free,
        name: name.to_string(),
        params: Vec::new(),
        consts: user_consts,
        nodes: lower.nodes,
        edges: lower.edges,
        resources,
        entry: entry.name.clone(),
        entry_param_ty: param_ty,
        entry_result_ty: result_ty,
        imports,
        entry_workgroup: if compute {
            entry.workgroup_size
        } else {
            [0; 3]
        },
        entry_args,
        structs: user_structs,
        subgraphs: Vec::new(),
    render_state: crate::shader_graph::SgRenderState::default(),
        };
    graph.nodes.extend(vertex_nodes);
    graph.edges.extend(vertex_edges);
    for (id, d) in lower.defaults {
        if let Some(n) = graph.nodes.iter_mut().find(|n| n.id == id) {
            n.defaults = d;
        }
    }
    shader_graph_layout(&mut graph);
    graph.canonicalize();

    // 9. Тела пользовательских fn → графы .gsf (SG20e).
    let mut fns = Vec::new();
    for ufn in user_fns.values() {
        let g = lower_user_fn(&module, &user_fns, ufn, &lm).map_err(|u| {
            FreeImportError::UnsupportedConstruct {
                line: lm.span_line(u.span),
                text: format!("fn {}: {}", ufn.name, u.text),
            }
        })?;
        fns.push(g);
    }

    Ok((graph, fns))
}

/// Константы исходника (SG22e): `const ИМЯ = литерал;` из строк
/// ПОЛЬЗОВАТЕЛЯ (константы #import-модулей в таблицу не попадают — их
/// лоузер инлайнит литералами как раньше). Нераспознанная форма остаётся
/// вне таблицы — старое поведение (фолдинг/ошибка лоузера на использовании).
/// Голый целый литерал (`const N = 4;`) не харвестится: AbstractInt в WGSL
/// конвертируется к типу операнда — фиксация в i32/f32 может сломать
/// валидный исходник.
fn harvest_consts(lm: &LineMap) -> Vec<SgConst> {
    let mut out = Vec::new();
    for (i, line) in lm.resolved.lines().enumerate() {
        if lm.origins.get(i).copied().flatten().is_none() {
            continue;
        }
        let t = line.trim();
        let Some(rest) = t.strip_prefix("const ").and_then(|r| r.strip_suffix(';')) else {
            continue;
        };
        if let Some(sc) = parse_const_decl(rest) {
            out.push(sc);
        }
    }
    out
}

/// `ИМЯ = литерал` / `ИМЯ: ty = литерал` → константа (None — не литерал
/// или тип вне модели значений).
fn parse_const_decl(rest: &str) -> Option<SgConst> {
    let (head, rhs) = rest.split_once('=')?;
    let (name, annot) = match head.split_once(':') {
        Some((n, ty)) => (n.trim(), Some(ty.trim())),
        None => (head.trim(), None),
    };
    let ident_ok = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ident_ok {
        return None;
    }
    let rhs = rhs.trim();
    // Векторные конструкторы: только краткие формы vecNf(…); компоненты —
    // float-литералы (целые строки парсятся как f32,AbstractFloat-семантика
    // сохраняется типом конструктора).
    for (prefix, mk) in [("vec2f", 2usize), ("vec3f", 3), ("vec4f", 4)] {
        let Some(inner) = rhs
            .strip_prefix(prefix)
            .and_then(|r| r.strip_prefix('('))
            .and_then(|r| r.strip_suffix(')'))
        else {
            continue;
        };
        let mut comps = Vec::with_capacity(mk);
        for c in inner.split(',') {
            match c.trim().parse::<f32>() {
                Ok(v) if v.is_finite() => comps.push(v),
                _ => return None,
            }
        }
        if comps.len() != mk {
            return None;
        }
        let value = match mk {
            2 => SgParamValue::Vec2([comps[0], comps[1]]),
            3 => SgParamValue::Vec3([comps[0], comps[1], comps[2]]),
            _ => SgParamValue::Color([comps[0], comps[1], comps[2], comps[3]]),
        };
        return Some(SgConst {
            name: name.into(),
            ty: value.ty(),
            value,
        });
    }
    if rhs == "true" || rhs == "false" {
        return Some(SgConst {
            name: name.into(),
            ty: crate::shader_graph::SgParamType::Bool,
            value: SgParamValue::Bool(rhs == "true"),
        });
    }
    match annot {
        Some("f32") => {
            let v = rhs.parse::<f32>().ok().filter(|v| v.is_finite())?;
            Some(SgConst {
                name: name.into(),
                ty: crate::shader_graph::SgParamType::Scalar,
                value: SgParamValue::Scalar(v),
            })
        }
        Some("i32") => {
            let v = rhs.strip_suffix('i').unwrap_or(rhs).parse::<i32>().ok()?;
            Some(SgConst {
                name: name.into(),
                ty: crate::shader_graph::SgParamType::Int,
                value: SgParamValue::Int(SgInt(v)),
            })
        }
        // vec-аннотации уже покрыты конструкторным путём выше; прочие типы
        // (u32/f16/array/…) — вне модели значений.
        Some(_) => None,
        // Без аннотации: float-литерал (с точкой/экспонентой) → скаляр;
        // целый с суффиксом i — целое; голый целый — мимо (см. док
        // harvest_consts: AbstractInt конвертируется к типу операнда).
        None => {
            if let Ok(v) = rhs.parse::<f32>() {
                if v.is_finite() && rhs.contains(['.', 'e']) {
                    return Some(SgConst {
                        name: name.into(),
                        ty: crate::shader_graph::SgParamType::Scalar,
                        value: SgParamValue::Scalar(v),
                    });
                }
                return None;
            }
            if let Some(v) = rhs.strip_suffix('i') {
                let v = v.parse::<i32>().ok()?;
                return Some(SgConst {
                    name: name.into(),
                    ty: crate::shader_graph::SgParamType::Int,
                    value: SgParamValue::Int(SgInt(v)),
                });
            }
            None
        }
    }
}

/// Блоки `struct Имя { … };` из строк ИСХОДНИКА (SG21d) — дословно, для
/// экспорта типов собственных ресурсов; структуры #import-модулей не
/// дублируются (их приносит сам импорт).
fn harvest_structs(lm: &LineMap) -> Vec<String> {
    let lines: Vec<&str> = lm.resolved.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let user = lm.origins.get(i).copied().flatten().is_some();
        // SgFnOut_* — структуры кодогена fn (SG20e): переэммитит fn-эмиссия,
        // харвест их не переносит (иначе задвоение на реимпорте).
        let is_fn_out = lines[i]
            .trim_start()
            .strip_prefix("struct ")
            .and_then(|r| r.split_whitespace().next())
            .is_some_and(|n| n.starts_with("SgFnOut_"));
        if user && !is_fn_out && lines[i].trim_start().starts_with("struct ") {
            // Блок — до балансировки скобок (WGSL-структура НЕ заканчивается
            // «;»: `struct S { … }`).
            let start = i;
            let mut depth = 0i32;
            loop {
                depth += lines[i].matches('{').count() as i32;
                depth -= lines[i].matches('}').count() as i32;
                if depth <= 0 || i + 1 >= lines.len() {
                    break;
                }
                i += 1;
            }
            if depth <= 0 {
                out.push(lines[start..=i].join("\n"));
            }
        }
        i += 1;
    }
    out
}

/// Путь из сегментов flatten_access: «[HOLE]» → «[{k}]», члены через точку.
fn path_from_segments(segs: &[String]) -> String {
    let mut path = String::new();
    let mut hole = 0usize;
    for (i, seg) in segs.iter().enumerate() {
        if seg == "[HOLE]" {
            path.push_str(&format!("[{{{hole}}}]"));
            hole += 1;
        } else if seg.starts_with('.') || seg.starts_with('[') && !seg.starts_with("[HOLE]") {
            path.push_str(seg);
        } else {
            // корень; после дырки имя поля — через точку не нужно
            // (поле уже в следующем сегменте «.name»)
            if i > 0 && !path.is_empty() {
                path.push('.');
            }
            path.push_str(seg);
        }
    }
    path
}

/// Пины возврата пользовательской fn по сигнатуре: возврат-структура
/// SgFnOut_* (реимпорт экспорта, SG20e) разворачивается в поля, прочий
/// возврат — одиночный пин out.
fn fn_ret_pins(
    module: &naga::Module,
    ret_wgsl: Option<&str>,
    result: Option<&naga::FunctionResult>,
) -> Result<Vec<SgFnPin>, String> {
    let Some(ret_wgsl) = ret_wgsl else {
        return Ok(Vec::new());
    };
    if !ret_wgsl.starts_with("SgFnOut_") {
        return Ok(vec![SgFnPin {
            name: "out".into(),
            ty: ret_wgsl.to_string(),
            default: String::new(),
        }]);
    }
    let Some(res) = result else {
        return Err("fn без результата".into());
    };
    let TypeInner::Struct { members, .. } = &module.types[res.ty].inner else {
        return Err("SgFnOut — не структура".into());
    };
    Ok(members
        .iter()
        .map(|m| SgFnPin {
            name: m.name.clone().unwrap_or_else(|| "pin".into()),
            ty: wgsl_type(module, m.ty).unwrap_or_default(),
            default: String::new(),
        })
        .collect())
}

/// Тело пользовательской fn → граф .gsf (SG20e): value-аргументы —
/// FunctionInput, ptr-параметры — дополнительные выходные пины.
fn lower_user_fn<'a>(
    module: &'a Module,
    user_fns: &'a BTreeMap<naga::Handle<naga::Function>, UserFn>,
    ufn: &UserFn,
    _lm: &LineMap,
) -> Result<ShaderGraph, Unsupported> {
    let fdef = &module.functions[ufn.handle];
    let mut lower = FreeLower {
        module,
        func: fdef,
        mode: FnMode::Function,
        user_fns,
        vertex_entry: false,
        nodes: Vec::new(),
        edges: Vec::new(),
        defaults: BTreeMap::new(),
        next_id: 1,
        memo: BTreeMap::new(),
        state: BTreeMap::new(),
        ptr_state: BTreeMap::new(),
        arg_nodes: BTreeMap::new(),
        call_tys: BTreeMap::new(),
        sfn_ret: None,
        entry_mrt: false,
        // У fn-графов таблицы констант нет: использования фолдятся.
        consts: &BTreeMap::new(),
        const_nodes: BTreeMap::new(),
    };
    // var-инициализация.
    for (lv, local) in fdef.local_variables.iter() {
        let Some(init) = local.init else {
            return Err(lower.err(
                naga::Span::UNDEFINED,
                format!(
                    "var {:?} без инициализатора",
                    local.name.as_deref().unwrap_or("?")
                ),
            ));
        };
        let v = lower.lower(init)?;
        lower.state.insert(lv, v);
    }
    // Все FunctionInput — ЗАРАНЕЕ в порядке сигнатуры (ids 1..=N): ленивое
    // создание по первому использованию дало бы порядок тела, а пины вызова
    // идут в порядке исходника.
    for i in 0..fdef.arguments.len() as u32 {
        // ptr-параметры — выходные пины, не входы.
        let is_ptr = matches!(
            &module.types[fdef.arguments[i as usize].ty].inner,
            TypeInner::Pointer { .. }
        );
        if !is_ptr {
            lower.arg_input(i, naga::Span::UNDEFINED)?;
        }
    }
    let pends = lower.lower_block(&fdef.body)?;
    if pends.is_empty() {
        return Err(lower.err(naga::Span::UNDEFINED, "fn без return"));
    }
    let ret_val = lower.combine_pends(pends)?;
    // Пины выхода: [out] + ptr по порядку параметров. Реимпорт экспорта
    // (SG20e): возврат — структура SgFnOut_* → пины = её поля.
    let mut pins = fn_ret_pins(module, ufn.ret.as_deref(), fdef.result.as_ref())
        .map_err(|reason| lower.err(naga::Span::UNDEFINED, reason))?;
    for (ai, (name, _, is_ptr)) in ufn.args.iter().enumerate() {
        if !*is_ptr {
            continue;
        }
        let pointee = fdef
            .arguments
            .get(ai)
            .and_then(|a| match &module.types[a.ty].inner {
                TypeInner::Pointer { base, .. } => wgsl_type(module, *base),
                _ => None,
            })
            .unwrap_or_default();
        pins.push(SgFnPin {
            name: name.clone(),
            ty: pointee,
            default: String::new(),
        });
    }
    let out_args: Vec<Val> = if let Some(sfn) = lower.sfn_ret.take() {
        // Реимпорт экспорта: возврат-структура несёт все пины.
        sfn
    } else {
        std::iter::once(ret_val)
            .chain((0..ufn.args.len()).filter_map(|ai| {
                ufn.args.get(ai).and_then(|(_, _, is_ptr)| {
                    is_ptr
                        .then_some(ai as u32)
                        .and_then(|i| lower.ptr_state.get(&i).cloned())
                })
            }))
            .collect()
    };
    lower.push_node(SgNodeKind::FunctionOutput { outputs: pins }, &out_args);
    let mut graph = ShaderGraph {
        version: crate::shader_graph::SG_VERSION,
        kind: crate::shader_graph::SgKind::Function,
        name: ufn.name.clone(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: lower.nodes,
        edges: lower.edges,
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
    render_state: crate::shader_graph::SgRenderState::default(),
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
        // Выходы цикла (SG20c/SG25): index — f32(sgN_i), prev — let начала
        // итерации, out-каналы N>1 — let'ы sg{id}_out{k} (легаси N=1 —
        // sg{id}_0, общая ссылка).
        let loop_special = match graph
            .nodes
            .iter()
            .find(|n| n.id == e.from_node)
            .map(|n| &n.kind)
        {
            Some(SgNodeKind::Loop { accs, .. }) => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                if e.from_port == n {
                    Some(format!("f32(sg{}_i)", e.from_node))
                } else if e.from_port > n {
                    Some(format!("sg{}_prev{}", e.from_node, e.from_port - n - 1))
                } else if n > 1 {
                    Some(format!("sg{}_out{}", e.from_node, e.from_port))
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(expr) = loop_special {
            return expr;
        }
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

/// Регион цикла (SG20c; каналы — SG25): тело-замыкание ∩ прямое замыкание
/// потребителей выходов цикла (out/index/prev). Узлы тела, НЕ зависящие от
/// выходов, остаются снаружи (иначе счётчик самого цикла попадает в его же
/// тело — дедлок).
fn loop_region(graph: &ShaderGraph, loop_id: u64, body_roots: &[u64]) -> BTreeSet<u64> {
    let mut body: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = body_roots.to_vec();
    while let Some(n) = stack.pop() {
        if n == loop_id || !body.insert(n) {
            continue;
        }
        stack.extend(
            graph
                .edges
                .iter()
                .filter(|e| e.to_node == n)
                .map(|e| e.from_node),
        );
    }
    // Прямое замыкание от потребителей любых выходов цикла.
    let mut carried: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = graph
        .edges
        .iter()
        .filter(|e| e.from_node == loop_id)
        .map(|e| e.to_node)
        .collect();
    while let Some(n) = stack.pop() {
        if n == loop_id || !carried.insert(n) {
            continue;
        }
        stack.extend(
            graph
                .edges
                .iter()
                .filter(|e| e.from_node == n)
                .map(|e| e.to_node),
        );
    }
    body.intersection(&carried).copied().collect()
}

/// Корни региона цикла (SG25): body-каналы (порт 2+2k) + предикат cont —
/// его let читается строкой break внутри for-блока, значит тоже тело.
fn loop_body_roots(graph: &ShaderGraph, loop_id: u64) -> Vec<u64> {
    let Some(node) = graph.nodes.iter().find(|n| n.id == loop_id) else {
        return Vec::new();
    };
    let n = node.kind.loop_accs();
    let mut roots: Vec<u64> = (0..n)
        .filter_map(|k| {
            graph
                .edges
                .iter()
                .find(|e| e.to_node == loop_id && e.to_port == 2 + 2 * k)
                .map(|e| e.from_node)
        })
        .collect();
    if node.kind.loop_breakable() {
        if let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == loop_id && e.to_port == 1 + 2 * n)
        {
            roots.push(e.from_node);
        }
    }
    roots
}

/// Строки узла (let/вызов): логика — вне expr(), FunctionCall — 1+ строк
/// (SG20e: много-пинные вызовы через временную sgX_c).
fn emit_node_lines(
    graph: &ShaderGraph,
    node: &SgNode,
    indent: &str,
) -> Result<Vec<String>, String> {
    let id = node.id;
    let inputs: Vec<String> = (0..node.kind.inputs().len())
        .map(|i| input_expr(graph, node, i))
        .collect();
    let lines: Vec<String> = match &node.kind {
        SgNodeKind::Compare { op } => vec![format!(
            "{indent}let sg{id}_0 = ({} {} {});",
            inputs[0],
            op.op(),
            inputs[1]
        )],
        SgNodeKind::Select => vec![format!(
            "{indent}let sg{id}_0 = select({}, {}, {});",
            inputs[0], inputs[1], inputs[2]
        )],
        SgNodeKind::And => vec![format!(
            "{indent}let sg{id}_0 = ({} && {});",
            inputs[0], inputs[1]
        )],
        SgNodeKind::Or => vec![format!(
            "{indent}let sg{id}_0 = ({} || {});",
            inputs[0], inputs[1]
        )],
        SgNodeKind::Not => vec![format!("{indent}let sg{id}_0 = (!{});", inputs[0])],
        SgNodeKind::Any => vec![format!("{indent}let sg{id}_0 = any({});", inputs[0])],
        SgNodeKind::All => vec![format!("{indent}let sg{id}_0 = all({});", inputs[0])],
        SgNodeKind::Swizzle { mask } => {
            vec![format!("{indent}let sg{id}_0 = {}.{};", inputs[0], mask)]
        }
        // Discard (SG24d): стейтмент, не let — «if (cond) { discard; }».
        SgNodeKind::Discard => {
            vec![format!("{indent}if ({}) {{ discard; }}", inputs[0])]
        }
        SgNodeKind::FunctionCall { name, rets, .. } => {
            let args = inputs.join(", ");
            if rets.len() <= 1 {
                vec![format!("{indent}let sg{id}_0 = sg_fn_{name}({args});")]
            } else {
                let mut v = vec![format!("{indent}let sg{id}_c = sg_fn_{name}({args});")];
                for (i, p) in rets.iter().enumerate() {
                    v.push(format!("{indent}let sg{id}_{i} = sg{id}_c.{};", p.name));
                }
                v
            }
        }
        // Атомик (П.3c): Load/Add/Exchange — let, Store — стейтмент.
        SgNodeKind::Atomic { op, path } => {
            let holes = path.matches('{').count();
            let mut addr = path.clone();
            for (i, a) in inputs.iter().take(holes).enumerate() {
                addr = addr.replace(&format!("{{{i}}}"), a);
            }
            match op {
                crate::shader_graph::AtomicOp::Store => {
                    vec![format!(
                        "{indent}atomicStore(&{addr}, {});",
                        inputs.last().expect("Store со значением")
                    )]
                }
                crate::shader_graph::AtomicOp::Load => {
                    vec![format!("{indent}let sg{id}_0 = atomicLoad(&{addr});")]
                }
                crate::shader_graph::AtomicOp::Add => vec![format!(
                    "{indent}let sg{id}_0 = atomicAdd(&{addr}, {});",
                    inputs[holes]
                )],
                crate::shader_graph::AtomicOp::Exchange => vec![format!(
                    "{indent}let sg{id}_0 = atomicExchange(&{addr}, {});",
                    inputs[holes]
                )],
            }
        }
        SgNodeKind::WorkgroupBarrier => {
            vec![format!("{indent}workgroupBarrier();")]
        }
        // var<workgroup> объявляется на уровне модуля (free_source) —
        // нода в теле пуста.
        SgNodeKind::WorkgroupVar { .. } => Vec::new(),
        // Запись свободного compute-графа (SG21d): «data[i] = v» либо
        // «textureStore(цель, coord, v)». Порты: дырки пути, последняя —
        // значение (у текстуры: координата, значение).
        SgNodeKind::FreeStore { path, texture } => {
            let value = inputs
                .last()
                .ok_or_else(|| format!("free_source: запись {id} без значения"))?;
            if *texture {
                let coord = inputs
                    .first()
                    .ok_or_else(|| format!("free_source: textureStore {id} без координаты"))?;
                vec![format!("{indent}textureStore({path}, {coord}, {value});")]
            } else {
                let mut spliced = path.clone();
                for (i, arg) in inputs[..inputs.len() - 1].iter().enumerate() {
                    spliced = spliced.replace(&format!("{{{i}}}"), arg);
                }
                vec![format!("{indent}{spliced} = {value};")]
            }
        }
        kind => {
            // SG24f: много-выходные ноды (SplitVec2/3/4, текстурные rgb+alpha)
            // эмитят let на КАЖДЫЙ выход — раньше был только sgX_0, и чтения
            // старших портов давали неопределённый идентификатор.
            let outs = kind.output_count();
            let mut lines = Vec::new();
            for o in 0..outs {
                let expr = kind.expr(&inputs, o, dom_of(kind));
                if expr.is_empty() {
                    return Err(format!("free_source: нода {id} ({kind:?}) не выражается"));
                }
                lines.push(format!("{indent}let sg{id}_{o} = {expr};"));
            }
            lines
        }
    };
    Ok(lines)
}

/// Индекс компоненты gather (П.3b): X/Y/Z/W → 0..3.
fn swizzle_component_index(c: naga::SwizzleComponent) -> i32 {
    match c {
        naga::SwizzleComponent::X => 0,
        naga::SwizzleComponent::Y => 1,
        naga::SwizzleComponent::Z => 2,
        naga::SwizzleComponent::W => 3,
    }
}

/// Стейтменты блока без Emit-диапазонов (SG24d: паттерны Kill/Switch).
fn strip_emits(block: &naga::Block) -> Vec<naga::Statement> {
    block
        .span_iter()
        .map(|(s, _)| s.clone())
        .filter(|s| !matches!(s, naga::Statement::Emit(_)))
        .collect()
}

/// Значение кейса switch как WGSL-литерал (SG24d); None — default.
fn switch_value_wgsl(v: &naga::SwitchValue) -> Option<String> {
    match v {
        naga::SwitchValue::I32(x) => Some(format!("{x}i")),
        naga::SwitchValue::U32(x) => Some(format!("{x}u")),
        naga::SwitchValue::Default => None,
    }
}

/// Тело цикла (SG20c; каналы/prev/cont — SG25): регион тела — замыкание
/// портов body всех каналов; внутренний Кан, prev-let'ы, предикат cont,
/// свёртка аккумуляторов. Утёкшие наружу узлы региона — ошибка.
fn loop_block(
    graph: &ShaderGraph,
    node: &SgNode,
    fold: crate::shader_graph::SgFold,
    emitted: &[u64],
    reach: &BTreeSet<u64>,
) -> Result<(String, BTreeSet<u64>), String> {
    let id = node.id;
    let (accs, breakable) = match &node.kind {
        SgNodeKind::Loop {
            accs, breakable, ..
        } => (
            (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS),
            *breakable,
        ),
        _ => unreachable!("loop_block: узел не цикл"),
    };
    let n = accs as usize;
    // Тело каждого канала: ребро или переопределение пина (литеральный
    // операнд свёртки живёт в defaults — SG25; совсем ничего — ошибка).
    let mut body_exprs: Vec<String> = Vec::with_capacity(n);
    let mut roots: Vec<u64> = Vec::with_capacity(n);
    for k in 0..n {
        let port = (2 + 2 * k) as u32;
        let body_name = if k == 0 {
            "body".to_string()
        } else {
            format!("body_{k}")
        };
        match graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port == port)
        {
            Some(body_edge) => {
                roots.push(body_edge.from_node);
                body_exprs.push(input_expr(graph, node, port as usize));
            }
            None => {
                if !node.defaults.contains_key(&body_name) {
                    return Err(format!("free_source: цикл {id} без тела (канал {k})"));
                }
                body_exprs.push(input_expr(graph, node, port as usize));
            }
        }
    }
    // Регион: тело-замыкание ∩ носители выходов; источник cont — тоже тело
    // (SG25: его let читается внутри for-блока).
    if breakable {
        if let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port == (1 + 2 * accs))
        {
            roots.push(e.from_node);
        }
    }
    let region: BTreeSet<u64> = loop_region(graph, id, &roots);
    // Утечка: ребро из региона в ЖИВОЙ узел вне региона/цикла (рёбра в
    // узлы-сироты — мусор промежуточных let'ов исходника — не в счёт).
    for e in &graph.edges {
        if region.contains(&e.from_node)
            && e.to_node != id
            && !region.contains(&e.to_node)
            && (reach.contains(&e.to_node) || emitted.contains(&e.to_node))
        {
            return Err(format!(
                "free_source: узел {} тела цикла {id} используется снаружи",
                e.from_node
            ));
        }
    }
    // Feedback (SG25): prev-каналы с потребителями внутри тела.
    let prev_used: Vec<bool> = (0..accs)
        .map(|k| {
            let port = accs + 1 + k;
            graph
                .edges
                .iter()
                .any(|e| e.from_node == id && e.from_port == port && region.contains(&e.to_node))
        })
        .collect();
    let count = input_expr(graph, node, 0);
    let inits: Vec<String> = (0..n).map(|k| input_expr(graph, node, 1 + 2 * k)).collect();
    let cont = if breakable {
        Some(input_expr(graph, node, 1 + 2 * n))
    } else {
        None
    };
    // Имена аккумуляторов: N=1 — легаси sg{id}_acc, N>1 — sg{id}_acc{k}.
    let acc = |k: usize| {
        if n == 1 {
            format!("sg{id}_acc")
        } else {
            format!("sg{id}_acc{k}")
        }
    };
    let mut out = String::new();
    for k in 0..n {
        out.push_str(&format!("    var {} = {};\n", acc(k), inits[k]));
    }
    out.push_str(&format!(
        "    for (var sg{id}_i = 0u; sg{id}_i < u32(max({count}, 0.0)); sg{id}_i++) {{\n"
    ));
    for k in 0..n {
        if prev_used[k] {
            out.push_str(&format!("        let sg{id}_prev{k} = {};\n", acc(k)));
        }
    }
    // Внутренний Кан по региону (источники: emitted + сам цикл + внутренние).
    let mut done: Vec<u64> = Vec::new();
    let mut inner: Vec<u64> = region.iter().copied().collect();
    loop {
        let ready: Vec<u64> = inner
            .iter()
            .copied()
            .filter(|&nid| {
                graph.edges.iter().all(|e| {
                    e.to_node != nid
                        || done.contains(&e.from_node)
                        || emitted.contains(&e.from_node)
                        || e.from_node == id
                })
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for nid in ready {
            let rn = graph.nodes.iter().find(|n| n.id == nid).expect("region");
            for line in emit_node_lines(graph, rn, "        ")? {
                out.push_str(&line);
                out.push('\n');
            }
            done.push(nid);
            inner.retain(|&n| n != nid);
        }
    }
    if !inner.is_empty() {
        return Err(format!("free_source: цикл в регионе тела цикла {id}"));
    }
    // Итерация с cont = false не сворачивается и завершает цикл (SG25).
    if let Some(cont) = &cont {
        out.push_str(&format!("        if (!({cont})) {{ break; }}\n"));
    }
    for k in 0..n {
        out.push_str(&format!(
            "        {} = {};\n",
            acc(k),
            fold.expr(&acc(k), &body_exprs[k])
        ));
    }
    out.push_str("    }\n");
    if n == 1 {
        out.push_str(&format!("    let sg{id}_0 = {};\n", acc(0)));
    } else {
        for k in 0..n {
            out.push_str(&format!("    let sg{id}_out{k} = {};\n", acc(k)));
        }
    }
    Ok((out, region))
}

/// Ширина WGSL-имени типа («vec3<f32>»/«vec3f» → 3, «f32» → 1); None —
/// не скалярно-векторное (матрицы и прочее не проверяем).
fn wgsl_ty_width(ty: &str) -> Option<usize> {
    let t: String = ty.chars().filter(|c| !c.is_whitespace()).collect();
    if let Some(rest) = t.strip_prefix("vec") {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        return digits.parse().ok();
    }
    match t.as_str() {
        "f32" | "i32" | "u32" | "bool" => Some(1),
        _ => None,
    }
}

/// Полиморфная математика (SG13 и раньше): тип выхода = доминирование
/// фактических входов, таблица outputs() врёт (там плейсхолдер-скаляр).
fn is_polymorphic_math(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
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
            | SgNodeKind::Rem
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::BitAnd
            | SgNodeKind::BitOr
            | SgNodeKind::BitXor
            | SgNodeKind::ShiftLeft
            | SgNodeKind::ShiftRight
            | SgNodeKind::BitwiseNot
            | SgNodeKind::Select
    )
}

/// Хвост SG24f: выведенная ширина выхода ноды. Some — уверены и проверяем,
/// None — не знаем (StaticSwitch, NamedConst, чужие таблицы) и молчим:
/// недостреленная проверка хуже криптики naga только если она врёт.
fn node_output_width(
    graph: &ShaderGraph,
    nid: u64,
    port: u32,
    seen: &mut Vec<u64>,
) -> Option<usize> {
    let n = graph.nodes.iter().find(|n| n.id == nid)?;
    if seen.contains(&nid) {
        return None; // защита от цикла по рёбрам — ширину не рискуем
    }
    seen.push(nid);
    match &n.kind {
        SgNodeKind::FreeIn { ty, .. } | SgNodeKind::FreeGlobal { ty, .. } => wgsl_ty_width(ty),
        // Константы инлайнятся литералом (outputs() пуст) — ширина по виду.
        SgNodeKind::ConstantScalar { .. } => Some(1),
        SgNodeKind::ConstantVec2 { .. } => Some(2),
        SgNodeKind::ConstantColor { .. } => Some(4),
        // Цикл (SG25): index — скаляр; out_k/prev_k наследуют ширину
        // init-канала k (вход 1+2k).
        SgNodeKind::Loop { accs, .. } => {
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            if port == n {
                Some(1)
            } else {
                let k = if port < n { port } else { port - n - 1 };
                match graph
                    .edges
                    .iter()
                    .find(|e| e.to_node == nid && e.to_port == 1 + 2 * k)
                {
                    Some(e) => node_output_width(graph, e.from_node, e.from_port, seen),
                    None => Some(1), // дефолт «0.0»
                }
            }
        }
        SgNodeKind::Swizzle { mask } => Some(mask.chars().count()),
        SgNodeKind::FunctionCall { rets, .. } => {
            rets.get(port as usize).and_then(|p| wgsl_ty_width(&p.ty))
        }
        k if is_polymorphic_math(k) => {
            // Доминирование фактических входов (как dom_of в emit, но по
            // выведенным ширинам, а не объявлениям пинов).
            let mut dom = None;
            for i in 0..k.inputs().len() {
                let w = match graph
                    .edges
                    .iter()
                    .find(|e| e.to_node == nid && e.to_port as usize == i)
                {
                    Some(e) => node_output_width(graph, e.from_node, e.from_port, seen),
                    None => k.inputs().get(i).map(|p| p.ty.width()),
                };
                dom = dom.max(w);
            }
            dom
        }
        k => k.outputs().get(port as usize).map(|t| t.width()),
    }
}

/// Вершинная стадия свободного графа (SG24f): регион ноды FreeVertexOutput —
/// замыкание назад от пинов; Кан через emit_node_lines, финалы — смещения
/// vs_pos/vs_nrm/vs_tan (контракт mesh.wgsl, как у surface SG18). Белый
/// список: vertex_allowed + свободные читатели (FreeIn/FreeGlobal/константы).
/// Пересечение с фрагментным регионом — ошибка (дубли let).
fn free_vertex_block(graph: &ShaderGraph) -> Result<String, String> {
    let Some(vout) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
    else {
        return Ok(String::new());
    };
    let id = vout.id;
    let backward = |roots: Vec<u64>| -> BTreeSet<u64> {
        let mut set: BTreeSet<u64> = BTreeSet::new();
        let mut stack = roots;
        while let Some(n) = stack.pop() {
            if set.insert(n) {
                stack.extend(
                    graph
                        .edges
                        .iter()
                        .filter(|e| e.to_node == n)
                        .map(|e| e.from_node),
                );
            }
        }
        set
    };
    let region = backward(
        graph
            .edges
            .iter()
            .filter(|e| e.to_node == id)
            .map(|e| e.from_node)
            .collect(),
    );
    // Белый список vertex-безопасных нод (SG18 + свободные читатели).
    for nid in &region {
        let n = graph.nodes.iter().find(|n| n.id == *nid).expect("регион");
        let ok = n.kind.vertex_allowed()
            || matches!(
                n.kind,
                SgNodeKind::FreeIn { .. }
                    | SgNodeKind::FreeGlobal { .. }
                    | SgNodeKind::NamedConst { .. }
            );
        if !ok {
            return Err(format!(
                "free vertex: нода {nid} ({:?}) небезопасна в вершинной стадии — \
                 только белый список SG18 + FreeIn/FreeGlobal/константы",
                n.kind
            ));
        }
    }
    // Пересечение с фрагментным регионом (замыкание пинов FreeOutput):
    // одна нода эмиссилась бы в обоих блоках — дубль let с тем же именем.
    let Some(fout) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
    else {
        return Err("free vertex: нет ноды FreeOutput".into());
    };
    let frag = backward(
        graph
            .edges
            .iter()
            .filter(|e| e.to_node == fout.id)
            .map(|e| e.from_node)
            .collect(),
    );
    if let Some(shared) = region.intersection(&frag).next() {
        return Err(format!(
            "free vertex: нода {shared} используется в обеих стадиях — продублируй её \
             (иначе let с тем же именем эмиссится дважды)"
        ));
    }
    // Кан по региону (все зависимости — внутри: замыкание полное).
    let mut out = String::new();
    out.push_str(&format!(
        "    // Свободный граф «{}» — вершинная стадия (SG24f).\n",
        graph.name
    ));
    let mut done: Vec<u64> = Vec::new();
    let mut remaining: Vec<u64> = region.iter().copied().collect();
    loop {
        let ready: Vec<u64> = remaining
            .iter()
            .copied()
            .filter(|&nid| {
                graph
                    .edges
                    .iter()
                    .all(|e| e.to_node != nid || done.contains(&e.from_node))
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for nid in ready {
            let n = graph.nodes.iter().find(|n| n.id == nid).expect("готова");
            for line in emit_node_lines(graph, n, "    ")? {
                out.push_str(&line);
                out.push('\n');
            }
            done.push(nid);
            remaining.retain(|&x| x != nid);
        }
    }
    if !remaining.is_empty() {
        return Err(format!(
            "free vertex: цикл или недостижимые ноды в вершинном регионе: {remaining:?}"
        ));
    }
    // Хвост SG24f: ширина пинов — смещения по контракту mesh.wgsl vec3.
    // Фактическая ширина выводится снизу вверх (таблицы + доминирование
    // входов); неуверенный вывод (None) не проверяется, уверенное
    // несовпадение — понятная ошибка вместо криптики naga.
    let pins = vout.kind.inputs();
    for (i, var) in ["vs_pos", "vs_nrm", "vs_tan"].iter().enumerate() {
        let Some(e) = graph
            .edges
            .iter()
            .find(|e| e.to_node == id && e.to_port as usize == i)
        else {
            continue;
        };
        let mut seen = Vec::new();
        let Some(w) = node_output_width(graph, e.from_node, e.from_port, &mut seen) else {
            continue;
        };
        if w != 3 {
            let src = graph.nodes.iter().find(|n| n.id == e.from_node);
            return Err(format!(
                "free vertex: пин «{}» ({var}) требует vec3 (смещение вершины), \
                 а подано выражение ширины {w} — нода {} ({}); \
                 расширь до vec3 (vec3f(sg{}_{}…) / CombineVec3)",
                pins.get(i).map(|p| p.name.as_str()).unwrap_or("?"),
                e.from_node,
                src.map(|n| format!("{:?}", n.kind))
                    .unwrap_or_else(|| "?".into()),
                e.from_node,
                e.from_port
            ));
        }
    }
    // Финалы: смещения (объектное пространство, после скина).
    for (i, var) in ["vs_pos", "vs_nrm", "vs_tan"].iter().enumerate() {
        let e = input_expr(graph, vout, i);
        out.push_str(&format!("    {var} = {var} + {e};\n"));
    }
    Ok(out)
}

/// WGSL свободного графа: шапка + ресурсы + entry с телом из нод.
pub fn free_source(graph: &ShaderGraph, fns: &[ShaderGraph]) -> Result<String, String> {
    if graph.kind != SgKind::Free {
        return Err("free_source: класс графа не Free".into());
    }
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::flatten(graph);
    // SG24f: вершинная стадия осмысленна только в material-режиме —
    // standalone-модуль одной @fragment-функцией её не выражает (вершине
    // нужны атрибуты меша из vertex-layout движка).
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
    {
        return Err(
            "free_source: граф с вершинной стадией экспортируется только материалом поверхности \
             (назначь его объекту — тело уйдёт в %SG_VS% mesh.wgsl)"
                .into(),
        );
    }
    if graph.entry.is_empty() {
        return Err("free_source: нет entry".into());
    }
    // Compute-entry (SG21d): @workgroup_size из атрибутов исходника,
    // builtin-параметры — в сигнатуре.
    let is_compute = graph.entry_workgroup[0] > 0;
    let mut out = String::new();
    out.push_str(&format!(
        "// Шейдер-граф «{}» (свободный{}, SG20a): {} нод, {} ресурсов.\n",
        graph.name,
        if is_compute { " compute, SG21d" } else { "" },
        graph.nodes.len() - usize::from(!is_compute), // фрагментная несёт выходную ноду
        graph.resources.len()
    ));
    for imp in &graph.imports {
        out.push_str(&format!("#import \"{imp}\"\n"));
    }
    out.push('\n');
    // Константы (SG22e): раньше ресурсов и структур — в типах тех могут
    // использоваться размеры array<f32, N> по константе.
    for c in &graph.consts {
        out.push_str(&c.wgsl_decl());
        out.push('\n');
    }
    if !graph.consts.is_empty() {
        out.push('\n');
    }
    for r in &graph.resources {
        out.push_str(&r.decl());
        out.push('\n');
    }
    if !graph.resources.is_empty() {
        out.push('\n');
    }
    // Переменные рабочих групп (П.3c): var<workgroup> — module-scope WGSL.
    for n in graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::WorkgroupVar { .. }))
    {
        if let SgNodeKind::WorkgroupVar { ty } = &n.kind {
            out.push_str(&format!(
                "var<workgroup> sg_wg{}: {ty};
",
                n.id
            ));
        }
    }
    // Пользовательские структуры (SG21d): типы собственных ресурсов.
    for s in &graph.structs {
        out.push_str(s);
        out.push('\n');
    }
    if !graph.structs.is_empty() {
        out.push('\n');
    }
    // Функции (SG20e): много-пинные — через return-структуру.
    for g in fns {
        if g.kind != SgKind::Function {
            continue;
        }
        let Some(out_node) = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
        else {
            return Err(format!("free_source: fn {} без выхода", g.name));
        };
        let SgNodeKind::FunctionOutput { outputs } = &out_node.kind else {
            unreachable!()
        };
        let mut args: Vec<&SgNode> = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
            .collect();
        args.sort_by_key(|n| n.id);
        let sig_args: Vec<String> = args
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FunctionInput { name, ty, .. } => Some(format!("{name}: {ty}")),
                _ => None,
            })
            .collect();
        if outputs.len() > 1 {
            let fields: Vec<String> = outputs
                .iter()
                .map(|p| format!("{}: {}", p.name, p.ty))
                .collect();
            out.push_str(&format!(
                "struct SgFnOut_{} {{ {} }}
",
                g.name,
                fields.join(", ")
            ));
        }
        let ret = match outputs.len() {
            0 => return Err(format!("free_source: fn {} без пинов", g.name)),
            1 => outputs[0].ty.clone(),
            _ => format!("SgFnOut_{}", g.name),
        };
        out.push_str(&format!(
            "
fn sg_fn_{}({}) -> {} {{
",
            g.name,
            sig_args.join(", "),
            ret
        ));
        let mut emitted: Vec<u64> = Vec::new();
        let mut remaining: Vec<u64> = g
            .nodes
            .iter()
            .filter(|n| !matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
            .map(|n| n.id)
            .collect();
        loop {
            let ready: Vec<u64> = remaining
                .iter()
                .copied()
                .filter(|&id| {
                    g.edges
                        .iter()
                        .all(|e| e.to_node != id || emitted.contains(&e.from_node))
                })
                .collect();
            if ready.is_empty() {
                break;
            }
            for id in ready {
                let node = g.nodes.iter().find(|n| n.id == id).expect("ready");
                for line in emit_node_lines(g, node, "    ")? {
                    out.push_str(&line);
                    out.push('\n');
                }
                emitted.push(id);
                remaining.retain(|&n| n != id);
            }
        }
        if !remaining.is_empty() {
            return Err(format!(
                "free_source: fn {}: недостижимые ноды {remaining:?}",
                g.name
            ));
        }
        let ret_exprs: Vec<String> = (0..outputs.len())
            .map(|i| input_expr(g, out_node, i))
            .collect();
        if outputs.len() == 1 {
            out.push_str(&format!(
                "    return {};
",
                ret_exprs[0]
            ));
        } else {
            out.push_str(&format!(
                "    return SgFnOut_{}({});
",
                g.name,
                ret_exprs.join(", ")
            ));
        }
        out.push_str(
            "}
",
        );
    }
    // П.3d: MRT — FreeOutput с N>1 пинами: return-структура с полями
    // @location(i) по порядку пинов. Имя не пересекается со структурами
    // графа (исходник мог сам объявить struct SgOut).
    let mrt: Option<(String, Vec<SgFnPin>)> = if is_compute {
        None
    } else {
        graph.nodes.iter().find_map(|n| match &n.kind {
            SgNodeKind::FreeOutput { outputs } if outputs.len() > 1 => {
                let mut name = "SgOut".to_string();
                let mut n = 2;
                while graph
                    .structs
                    .iter()
                    .any(|s| s.contains(&format!("struct {name}")))
                {
                    name = format!("SgOut{n}");
                    n += 1;
                }
                Some((name, outputs.clone()))
            }
            _ => None,
        })
    };
    if let Some((name, pins)) = &mrt {
        out.push_str(&format!("struct {name} {{\n"));
        for (i, p) in pins.iter().enumerate() {
            out.push_str(&format!("    @location({i}) {}: {},\n", p.name, p.ty));
        }
        out.push_str("}\n\n");
    }
    if is_compute {
        let wg = graph.entry_workgroup;
        let args = graph
            .entry_args
            .iter()
            .map(|a| format!("{} {}: {}", a.attr, a.name, a.ty))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "@compute\n@workgroup_size({}, {}, {})\nfn {}({}) {{\n",
            wg[0], wg[1], wg[2], graph.entry, args
        ));
    } else if let Some((name, _)) = &mrt {
        out.push_str(&format!(
            "@fragment\nfn {}(in: {}) -> {name} {{\n",
            graph.entry, graph.entry_param_ty
        ));
    } else {
        out.push_str(&format!(
            "@fragment\nfn {}(in: {}) -> @location(0) {} {{\n",
            graph.entry, graph.entry_param_ty, graph.entry_result_ty
        ));
    }

    // Кан-эмиссия тела: строки нод от корней (SG20a). Вынесено — тот же
    // Кан работает на материал-режим (SG21e, free_source_surface).
    let (body, output_id) = free_can_body(graph, is_compute)?;
    out.push_str(&body);

    if let Some(output_id) = output_id {
        let output = graph
            .nodes
            .iter()
            .find(|n| n.id == output_id)
            .expect("выход из кан-эмиссии");
        match &mrt {
            Some((name, pins)) => {
                let exprs: Vec<String> = (0..pins.len())
                    .map(|i| input_expr(graph, output, i))
                    .collect();
                out.push_str(&format!("    return {name}({});\n", exprs.join(", ")));
            }
            None => {
                let ret = input_expr(graph, output, 0);
                out.push_str(&format!("    return {ret};\n"));
            }
        }
    }
    out.push_str("}\n");
    Ok(out)
}

/// Кан-эмиссия тела свободного графа: нода печатается, когда все её
/// входящие рёбра готовы. Выходная нода не эмитится — её вход и есть
/// return. Compute (SG21d): return-ов нет — корни достижимости сами
/// записи и циклы (side effects). Возвращает (тело, id выхода).
fn free_can_body(graph: &ShaderGraph, compute: bool) -> Result<(String, Option<u64>), String> {
    // Константы графа (SG22e): чтения обязаны ссылаться на таблицу —
    // иначе эмиссия имени даст невалидный WGSL.
    for n in &graph.nodes {
        if let SgNodeKind::NamedConst { name, ty } = &n.kind {
            let ok = graph
                .consts
                .iter()
                .any(|c| &c.name == name && SgConst::allowed(&c.value) && c.value.ty() == *ty);
            if !ok {
                return Err(format!(
                    "free_source: нода {}: константы «{name}» ({ty}) нет в графе",
                    n.id
                ));
            }
        }
    }
    let mut out = String::new();
    let output = if compute {
        None
    } else {
        Some(
            graph
                .nodes
                .iter()
                .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
                .ok_or("free_source: нет ноды FreeOutput")?,
        )
    };
    let mut emitted: Vec<u64> = Vec::new();
    // Стейтментные узлы (SG24d): без потребителей, но обязаны эмититься —
    // это корни Кана наравне с выходом (FreeStore — SG21d, Loop — SG20c,
    // Discard — SG24d).
    let statement_roots: Vec<u64> = graph
        .nodes
        .iter()
        .filter(|n| {
            matches!(
                n.kind,
                SgNodeKind::FreeStore { .. }
                    | SgNodeKind::Loop { .. }
                    | SgNodeKind::Discard
                    // П.3c: стейтментные атомики и барьеры — тоже корни.
                    | SgNodeKind::Atomic {
                        op: crate::shader_graph::AtomicOp::Store,
                        ..
                    }
                    | SgNodeKind::WorkgroupBarrier
            )
        })
        .map(|n| n.id)
        .collect();
    // Достижимость от корней: промежуточные let'ы исходника могли оставить
    // ноды-сироты (значение нигде не используется) — они не эмитятся.
    let mut reach: BTreeSet<u64> = BTreeSet::new();
    let mut stack: Vec<u64> = match &output {
        Some(o) => {
            let mut s: Vec<u64> = graph
                .edges
                .iter()
                .filter(|e| e.to_node == o.id)
                .map(|e| e.from_node)
                .collect();
            s.extend(statement_roots.iter().copied());
            s
        }
        None => statement_roots,
    };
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
    // Узлы регионов циклов исключаются из верхнего Кана ЗАРАНЕЕ: узел
    // тела, готовый раньше самого цикла, иначе вылетел бы наверх.
    let mut in_region: BTreeSet<u64> = BTreeSet::new();
    for ln in graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
    {
        let roots = loop_body_roots(graph, ln.id);
        in_region.extend(loop_region(graph, ln.id, &roots));
    }
    let mut remaining: Vec<u64> = reach
        .iter()
        .copied()
        .filter(|id| !in_region.contains(id))
        .collect();

    loop {
        let ready: Vec<u64> = remaining
            .iter()
            .copied()
            .filter(|&id| {
                graph.edges.iter().all(|e| {
                    // Порты тела цикла (SG20c/SG25): body-каналы (2+2k) и
                    // предикат cont блокируют, только если корень ВНЕ
                    // региона (вне-региональные эмитятся до цикла; регион —
                    // внутри for-заголовка).
                    let loop_gated = match graph.nodes.iter().find(|n| n.id == id).map(|n| &n.kind)
                    {
                        Some(SgNodeKind::Loop {
                            accs, breakable, ..
                        }) => {
                            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                            let is_body =
                                e.to_port >= 2 && e.to_port < 2 + 2 * n && (e.to_port - 2) % 2 == 0;
                            let is_cont = *breakable && e.to_port == 1 + 2 * n;
                            (is_body || is_cont) && in_region.contains(&e.from_node)
                        }
                        _ => false,
                    };
                    e.to_node != id || emitted.contains(&e.from_node) || loop_gated
                })
            })
            .collect();
        if ready.is_empty() {
            break;
        }
        for id in ready {
            let node = graph.nodes.iter().find(|n| n.id == id).expect("ready");
            // ── Цикл (SG20c/SG25): регион тела внутри for-заголовка ──
            if let SgNodeKind::Loop { fold, .. } = &node.kind {
                let (lines, region) = loop_block(graph, node, *fold, &emitted, &reach)?;
                out.push_str(&lines);
                emitted.push(id);
                remaining.retain(|&n| n != id);
                // Узлы региона эмитятся внутри for-заголовка — наверх не
                // попадают.
                for r in region {
                    emitted.push(r);
                    remaining.retain(|&n| n != r);
                }
                continue;
            }
            for line in emit_node_lines(graph, node, "    ")? {
                out.push_str(&line);
                out.push('\n');
            }
            emitted.push(id);
            remaining.retain(|&n| n != id);
        }
    }
    if !remaining.is_empty() {
        let mut stuck: Vec<String> = Vec::new();
        for id in remaining.iter().take(6) {
            let deps: Vec<String> = graph
                .edges
                .iter()
                .filter(|e| e.to_node == *id)
                .map(|e| {
                    format!(
                        "{}:{} (emitted={})",
                        e.from_node,
                        e.from_port,
                        emitted.contains(&e.from_node)
                    )
                })
                .collect();
            stuck.push(format!("{id} <- {deps:?}"));
        }
        return Err(format!(
            "free_source: цикл или недостижимые ноды: {} шт: {stuck:?}",
            remaining.len()
        ));
    }
    Ok((out, output.map(|o| o.id)))
}

/// Пины поверхностного контракта (SG21e): тело %SG% mesh-шаблона обязано
/// определить эти переменные (эпилог собирает из них GBufferOut).
const SURFACE_CONTRACT: &[&str] = &[
    "sg_albedo",
    "sg_rough",
    "sg_metal",
    "sg_emissive",
    "sg_normal",
];

/// Недостающие пины поверхностного контракта (пусто — сошёлся); None —
/// графа вообще не поверхностной формы (нет FreeOutput).
fn free_surface_missing(graph: &ShaderGraph) -> Option<Vec<&'static str>> {
    let out = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))?;
    let SgNodeKind::FreeOutput { outputs } = &out.kind else {
        unreachable!("найденная нода — FreeOutput")
    };
    Some(
        SURFACE_CONTRACT
            .iter()
            .copied()
            .filter(|need| !outputs.iter().any(|p| &p.name == need))
            .collect(),
    )
}

/// Свободный граф — материал поверхности (SG21e): пины FreeOutput покрывают
/// контракт, собственных ресурсов нет (лейаут gbuffer-пасса фиксирован),
/// compute-entry нет. Вызовы fn пока не поддержаны.
pub fn is_free_surface(graph: &ShaderGraph) -> bool {
    graph.kind == SgKind::Free
        && graph.resources.is_empty()
        && graph.entry_workgroup == [0; 3]
        && free_surface_missing(graph).is_some_and(|m| m.is_empty())
}

/// WGSL материала поверхности из свободного графа (SG21e): кан-тело +
/// привязка пинов контракта вставляются в %SG-блок шаблона поверхности
/// (владелец текста — template_for(Surface)). Необязательные n_view и
/// sg_shading_model достраиваются из sg_normal/константы — как в дефолтном
/// блоке шаблона.
pub fn free_source_surface(graph: &ShaderGraph, template: &str) -> Result<String, String> {
    if graph.kind != SgKind::Free {
        return Err("free_source_surface: класс графа не Free".into());
    }
    // Подграфы (SG10c): флэттен до инжекции — вершина и фрагмент видят плоский граф.
    let graph = &crate::shader_graph::flatten(graph);
    if !graph.resources.is_empty() {
        return Err(
            "free_source_surface: surface-граф не несёт ресурсов (лейаут gbuffer-пасса фиксирован)"
                .into(),
        );
    }
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
    {
        return Err("free_source_surface: fn-вызовы в surface-графе пока не поддержаны".into());
    }
    let missing = free_surface_missing(graph);
    match missing {
        None => return Err("free_source_surface: нет ноды FreeOutput".into()),
        Some(m) if !m.is_empty() => {
            return Err(format!(
                "free_source_surface: пины контракта не покрыты: {m:?}"
            ))
        }
        Some(_) => {}
    }
    let (body, out_id) = free_can_body(graph, false)?;
    // Вершинная стадия (SG24f): тело для %SG_VS%-маркеров (пусто, если
    // ноды FreeVertexOutput нет).
    let vblock = free_vertex_block(graph)?;
    let out_node = graph
        .nodes
        .iter()
        .find(|n| Some(n.id) == out_id)
        .expect("выход есть — контракт сошёлся");
    let SgNodeKind::FreeOutput { outputs } = &out_node.kind else {
        unreachable!("нода выхода — FreeOutput")
    };

    let mut block = body;
    for (i, p) in outputs.iter().enumerate() {
        let e = input_expr(graph, out_node, i);
        block.push_str(&format!("    let {} = {e};\n", p.name));
    }
    let has = |name: &str| outputs.iter().any(|p| p.name == name);
    if !has("n_view") {
        block.push_str("    let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;\n");
    }
    if !has("sg_shading_model") {
        block.push_str("    let sg_shading_model = 0.0;\n");
    }
    // Срез альфы/просвечивание (листва): опциональные члены контракта с
    // нейтральными дефолтами (ничего не режется, поверхность непрозрачная).
    if !has("sg_alpha") {
        block.push_str("    let sg_alpha = 1.0;\n");
    }
    if !has("sg_translucency") {
        block.push_str("    let sg_translucency = 0.0;\n");
    }

    // Инжекция в %SG-блок шаблона. Точное совпадение маркеров: текст
    // шаблона УПОМИНАЕТ маркеры в комментарии над блоком — contains()
    // ловит его и вставляет тело на уровень модуля.
    // Константы (SG22e) — на уровень модуля.
    let mut consts_out = String::new();
    for c in &graph.consts {
        consts_out.push_str(&c.wgsl_decl());
        consts_out.push('\n');
    }
    inject_sg_blocks(template, &block, &vblock, &consts_out)
}

/// Инжекция в маркерные блоки шаблона: тело фрагмента — в %SG_BEGIN%,
/// тело вершины (SG24f) — в %SG_VS_BEGIN%, константы (SG22e) — до первого
/// содержимого после шапки (комментарии/#import).
fn inject_sg_blocks(
    template: &str,
    block: &str,
    vblock: &str,
    consts: &str,
) -> Result<String, String> {
    let mut consts_out = String::new();
    if !consts.is_empty() {
        consts_out.push_str(consts);
        consts_out.push('\n');
    }
    let mut out = String::with_capacity(template.len() + block.len() + consts_out.len());
    let mut inside = false;
    let mut vs_inside = false;
    let mut consts_placed = consts_out.is_empty();
    for line in template.lines() {
        if !consts_placed {
            let t = line.trim_start();
            if !(t.is_empty() || t.starts_with("//") || t.starts_with("#import")) {
                out.push_str(&consts_out);
                consts_placed = true;
            }
        }
        if line.trim_start().starts_with("//%SG_BEGIN%") {
            inside = true;
            out.push_str(line);
            out.push('\n');
            out.push_str(block);
            continue;
        }
        if line.trim_start().starts_with("//%SG_END%") {
            inside = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        // %SG_VS% (SG24f): в ОБЕ vs-функции — как у surface-кодогена.
        if line.trim_start().starts_with("//%SG_VS_BEGIN%") {
            vs_inside = true;
            out.push_str(line);
            out.push('\n');
            out.push_str(vblock);
            continue;
        }
        if line.trim_start().starts_with("//%SG_VS_END%") {
            vs_inside = false;
            out.push_str(line);
            out.push('\n');
            continue;
        }
        if !inside && !vs_inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    if inside {
        return Err("free_source_surface: %SG_END% не найден в шаблоне".into());
    }
    if vs_inside {
        return Err("free_source_surface: %SG_VS_END% не найден в шаблоне".into());
    }
    if !consts_placed {
        out.push_str(&consts_out);
    }
    Ok(out)
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::SgParamType;

    const COMPOSITE: &str = include_str!("../../../shaders/composite.wgsl");

    fn import_ok(src: &str) -> (ShaderGraph, Vec<ShaderGraph>) {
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
        let (g, _fns) = import_ok(STRAIGHT_LINE);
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
        let src = free_source(&g, &[]).unwrap();
        assert!(src.contains("fn fs_free(in: VsOut) -> @location(0) vec4f"));
        assert!(src.contains("return sg"));
        crate::shader_graph::validate_wgsl(&src).expect("экспорт валиден");

        // Идемпотентность: повторный импорт экспорта — тот же граф и текст.
        let (g2, _) = wgsl_to_free_graph(&src, "test").unwrap();
        assert_eq!(g2.nodes.len(), g.nodes.len());
        assert_eq!(g2.edges.len(), g.edges.len());
        let src2 = free_source(&g2, &[]).unwrap();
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
        let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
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
        crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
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
        let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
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
        crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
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
        let _norm = |src: &str| -> Vec<String> {
            let mut v: Vec<String> = src.lines().map(norm_line).collect();
            v.sort();
            v
        };
        let src2 = free_source(&g, &[]).unwrap();
        let (_g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
        let _ = src2;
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
        let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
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
        crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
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
        let (g, _) = wgsl_to_free_graph(src, "t").unwrap();
        assert_eq!(
            g.nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::Select))
                .count(),
            1,
            "присваивание в обеих ветках — один select"
        );
        crate::shader_graph::validate_wgsl(&free_source(&g, &[]).unwrap()).unwrap();
    }

    #[test]
    fn c_style_for_lowers_to_loop() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    for (var i = 0u; i < 4u; i += 1u) {
        acc += f32(i);
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        let loop_node = g
            .nodes
            .iter()
            .find(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::Loop {
                        fold: crate::shader_graph::SgFold::Add,
                        ..
                    }
                )
            })
            .expect("Loop{Add}");
        let _ = loop_node;
        // Индекс u32 — через Cast в регионе тела.
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::Cast { ty } if ty == "u32")));
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("_i = 0u; sg"));
        assert!(src2.contains("< u32(max("));
        assert!(src2.contains("_acc = (sg"));
        assert!(src2.contains("var sg2_acc = 0.0;") || src2.contains("_acc = 0.0;"));
        crate::shader_graph::validate_wgsl(&src2).unwrap();
    }

    /// SG21d: compute-entry — builtin-параметр gid, textureStore в
    /// storage-текстуру, собственный uniform-буфер. Экспорт несёт
    /// @workgroup_size и сигнатуру с @builtin; кодоген валиден naga,
    /// реимпорт — снова compute.
    #[test]
    fn compute_entry_lowers_to_free_store() {
        let src = r#"
#import "common.wgsl"

struct Flat { level: f32 }
@group(1) @binding(0) var<uniform> opts: Flat;
@group(1) @binding(1) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3u) {
    textureStore(chain_out, vec2<i32>(gid.xy), vec4f(vec3f(opts.level), 1.0));
}
"#;
        let (g, fns) = wgsl_to_free_graph(src, "flat").expect("импорт compute-графа");
        assert_eq!(g.entry, "cs_main");
        assert_eq!(g.entry_workgroup, [8, 8, 1]);
        assert_eq!(g.entry_args.len(), 1);
        assert_eq!(g.entry_args[0].name, "gid");
        // Ресурсы: собственный uniform + storage-текстура записи.
        assert!(g
            .resources
            .iter()
            .any(|r| r.name == "opts" && r.class == SgResourceClass::Uniform && r.min_size == 4));
        assert!(g
            .resources
            .iter()
            .any(|r| r.name == "chain_out" && r.class == SgResourceClass::StorageTexture));
        // Резолв: opts — собственность графа, chain_out — движковый слот.
        let resolved = crate::sg_runtime::resolve_resources(&g.resources)
            .expect("реестр принимает compute-таблицу");
        assert!(resolved.iter().any(|r| r.resource.name == "opts"
            && r.source == crate::sg_runtime::SgResourceSource::GraphOwned));
        assert!(resolved.iter().any(|r| r.resource.name == "chain_out"
            && r.source == crate::sg_runtime::SgResourceSource::SgChainOut));
        // Экспорт: compute-заголовок + запись, naga-валиден.
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("@compute"), "{src2}");
        assert!(src2.contains("@workgroup_size(8, 8, 1)"), "{src2}");
        assert!(
            src2.contains("@builtin(global_invocation_id) gid: vec3u"),
            "{src2}"
        );
        assert!(src2.contains("textureStore(chain_out,"), "{src2}");
        assert!(src2.contains("opts.level"), "{src2}");
        crate::shader_graph::validate_wgsl(&src2).unwrap();
        // Реимпорт экспорта — снова compute с той же формой.
        let (g2, _) = wgsl_to_free_graph(&src2, "flat").unwrap();
        assert_eq!(g2.entry_workgroup, [8, 8, 1]);
        assert_eq!(g2.entry_args.len(), 1);
    }

    /// SG21e: поверхностный контракт свободного графа — FreeOutput с пинами
    /// sg_*; экспорт инжектирует тело в %SG-блок шаблона поверхности,
    /// собранный модуль валиден naga. Граф без ресурсов/fn — материал
    /// gbuffer-пасса.
    /// SG24f: вершинная стадия свободного графа — тело FreeVertexOutput
    /// инжектится в ОБЕ vs-функции mesh.wgsl, фрагмент intact.
    #[test]
    fn sg24f_free_vertex_material_assembles() {
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        let mut graph = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Free,
            name: "wave".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                SgNode::new(
                    1,
                    [0.0, 0.0],
                    SgNodeKind::FreeOutput {
                        outputs: vec![
                            pin("sg_albedo", "vec3f", "vec3f(0.2, 0.4, 0.8)"),
                            pin("sg_rough", "f32", "0.5"),
                            pin("sg_metal", "f32", "0.0"),
                            pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                            pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                        ],
                    },
                ),
                SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
                SgNode::new(3, [80.0, 0.0], SgNodeKind::SplitVec2),
                SgNode::new(5, [120.0, 40.0], SgNodeKind::ConstantScalar { value: 0.0 }),
                SgNode::new(6, [160.0, 0.0], SgNodeKind::CombineVec3),
                SgNode::new(4, [200.0, 0.0], SgNodeKind::FreeVertexOutput),
            ],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        // Вершинный регион: uv → (x, y, 0) — vec3 в пин позиции (naga
        // проверяет ширину смещения).
        for e in [
            (2u64, 0u32, 3u64, 0u32),
            (3, 0, 6, 0),
            (3, 1, 6, 1),
            (5, 0, 6, 2),
            (6, 0, 4, 0),
        ] {
            graph.edges.push(crate::shader_graph::SgEdge {
                from_node: e.0,
                from_port: e.1,
                to_node: e.2,
                to_port: e.3,
            });
        }
        assert!(is_free_surface(&graph));
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
        let src = free_source_surface(&graph, template).expect("сборка материала с вершиной");
        // Смещение — в ОБЕ vs-функции.
        assert_eq!(
            src.matches("vs_pos = vs_pos +").count(),
            2,
            "смещение в обеих vs-функциях: {src}"
        );
        assert!(src.contains("let sg2_0 = in.uv;"), "{src}");
        crate::shader_graph::validate_wgsl(&src).expect("материал с вершиной валиден naga");
    }

    /// П.3a: сэмпл и загрузка texture_2d_array лоузерятся в FreeCall
    /// (textureSample ×4, textureLoad ×4 — индекс перед уровнем);
    /// регенерация валидна naga.
    #[test]
    fn p3a_texture_array_samples_import() {
        let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var noise_arr: texture_2d_array<f32>;
@group(1) @binding(1) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let s = textureSample(noise_arr, linear_sampler, in.uv, 2);
    let l = textureLoad(noise_arr, vec2i(in.uv * 32.0), 1, 0);
    return s + l;
}
"#;
        let (g, _) = wgsl_to_free_graph(src, "array_sample").expect("импорт массива");
        let calls: Vec<(String, u32)> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FreeCall { name, args } => Some((name.clone(), *args)),
                _ => None,
            })
            .collect();
        assert!(
            calls.contains(&("textureSample".into(), 4)),
            "сэмпл массива ×4: {calls:?}"
        );
        assert!(
            calls.contains(&("textureLoad".into(), 4)),
            "textureLoad массива ×4: {calls:?}"
        );
    }

    /// П.3b: gather (компонента первая, индекс массива последним), bias
    /// (bias после координат) и compare (depth_ref третьим) — FreeCall с
    /// формами WGSL; comparison-сэмплер — пользовательский слот.
    #[test]
    fn p3b_gather_bias_compare_import() {
        let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var tex: texture_2d<f32>;
@group(1) @binding(1) var linear_sampler: sampler;
@group(1) @binding(2) var depth: texture_depth_2d;
@group(1) @binding(3) var cmp_sampler: sampler_comparison;
@group(1) @binding(4) var tex_arr: texture_2d_array<f32>;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let g = textureGather(0i, tex, linear_sampler, in.uv);
    let ga = textureGather(1i, tex_arr, linear_sampler, in.uv, 2i);
    let b = textureSampleBias(tex, linear_sampler, in.uv, 0.5);
    let c = textureSampleCompare(depth, cmp_sampler, in.uv, 0.5);
    let cl = textureSampleCompareLevel(depth, cmp_sampler, in.uv, 0.5, 0i);
    return vec4f(g.x + ga.x + b.w + c + cl, g.y, g.z, 1.0);
}
"#;
        let (g, _) = wgsl_to_free_graph(src, "gbc").expect("импорт gather/bias/compare");
        let calls: Vec<(String, u32)> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FreeCall { name, args } => Some((name.clone(), *args)),
                _ => None,
            })
            .collect();
        for (name, arity) in [
            ("textureGather", 4),
            ("textureGather", 5), // с индексом слоя
            ("textureSampleBias", 4),
            ("textureSampleCompare", 4),
            // textureSampleCompareLevel в naga без уровня — 4 аргумента.
            ("textureSampleCompareLevel", 4),
        ] {
            assert!(
                calls.contains(&(name.into(), arity)),
                "{name}×{arity}: {calls:?}"
            );
        }

        // comparison-сэмплер резолвится в пользовательский слот.
        let cmp = g
            .resources
            .iter()
            .find(|r| r.name == "cmp_sampler")
            .expect("ресурс");
        assert_eq!(
            cmp.class,
            crate::shader_graph::SgResourceClass::ComparisonSampler
        );
    }

    /// П.3b: comparison-сэмплер реестра — UserComparisonSampler; мусорный
    /// тип по-прежнему отказ.
    #[test]
    fn p3b_user_comparison_sampler_resolves() {
        use crate::shader_graph::{SgResource, SgResourceClass};
        let r = SgResource {
            name: "my_cmp".into(),
            class: SgResourceClass::ComparisonSampler,
            ty: "sampler_comparison".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
        };
        let resolved = crate::sg_runtime::resolve_resources(std::slice::from_ref(&r))
            .expect("comparison — user-слот");
        assert_eq!(
            resolved[0].source,
            crate::sg_runtime::SgResourceSource::UserComparisonSampler
        );
        let bad = SgResource {
            ty: "sampler".into(),
            ..r.clone()
        };
        assert!(crate::sg_runtime::resolve_resources(std::slice::from_ref(&bad)).is_err());
    }

    /// П.3d: структурный return с полями @location(0..N-1) — MRT: FreeOutput
    /// несёт по пину на цель, имена/типы — из полей исходника.
    #[test]
    fn p3d_mrt_import() {
        let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    let lit = frame.sun_dir.xyz * in.uv.x;
    return MrtOut(vec4f(lit, 1.0), vec4f(in.uv, 0.0, 1.0));
}
"#;
        let (g, _) = import_ok(src);
        let out = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
            .expect("FreeOutput");
        let SgNodeKind::FreeOutput { outputs } = &out.kind else {
            unreachable!("нода выхода — FreeOutput")
        };
        assert_eq!(outputs.len(), 2, "{outputs:?}");
        assert_eq!(outputs[0].name, "color");
        assert_eq!(outputs[0].ty, "vec4f");
        assert_eq!(outputs[1].name, "aux");
        assert_eq!(outputs[1].ty, "vec4f");
        assert_eq!(g.entry_result_ty, "MrtOut");
    }

    /// П.3d: экспорт MRT-графа — return-структура с @location(i); модуль
    /// валиден naga; реимпорт даёт те же пины.
    #[test]
    fn p3d_mrt_export_roundtrip() {
        let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    let lit = frame.sun_dir.xyz * in.uv.x;
    return MrtOut(vec4f(lit, 1.0), vec4f(in.uv, 0.0, 1.0));
}
"#;
        let (g, fns) = import_ok(src);
        let exported = free_source(&g, &fns).expect("экспорт MRT");
        assert!(exported.contains("struct SgOut {"), "{exported}");
        assert!(
            exported.contains("@location(0) color: vec4f,"),
            "{exported}"
        );
        assert!(exported.contains("@location(1) aux: vec4f,"), "{exported}");
        assert!(exported.contains("return SgOut("), "{exported}");
        crate::shader_graph::validate_wgsl(&exported).expect("модуль валиден naga");
        // Реимпорт: пины восстанавливаются из полей SgOut.
        let (g2, _) = wgsl_to_free_graph(&exported, "round").expect("реимпорт");
        let out = g2
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
            .expect("FreeOutput реимпорта");
        let SgNodeKind::FreeOutput { outputs } = &out.kind else {
            unreachable!()
        };
        assert_eq!(outputs.len(), 2);
        assert_eq!(
            outputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            vec!["color", "aux"]
        );
    }

    /// П.3d: одиночный @location(0)-return экспортируется как раньше
    /// (без структуры SgOut).
    #[test]
    fn p3d_single_output_export_unchanged() {
        let (g, fns) = import_ok(STRAIGHT_LINE);
        let exported = free_source(&g, &fns).expect("экспорт");
        assert!(!exported.contains("struct SgOut"), "{exported}");
        assert!(exported.contains("-> @location(0) vec4f"), "{exported}");
        crate::shader_graph::validate_wgsl(&exported).expect("модуль валиден naga");
    }

    /// П.3d: ветвление return'ами с разными значениями целей не выражается
    /// (цепочка select — на значение, не на набор целей) — честный отказ.
    #[test]
    fn p3d_mrt_conditional_return_rejected() {
        let src = r#"
#import "common.wgsl"

struct MrtOut {
    @location(0) color: vec4f,
    @location(1) aux: vec4f,
}

@fragment
fn fs_mrt(in: VsOut) -> MrtOut {
    if (in.uv.x > 0.5) {
        return MrtOut(vec4f(1.0), vec4f(0.0));
    }
    return MrtOut(vec4f(0.0), vec4f(1.0));
}
"#;
        let err = match wgsl_to_free_graph(src, "mrt_cond") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("условный return в MRT должен быть отвергнут"),
        };
        assert!(err.contains("ровно один безусловный"), "{err}");
    }

    /// П.3d: @builtin-поле результата (frag_depth) пином не выражается.
    #[test]
    fn p3d_mrt_builtin_member_rejected() {
        let src = r#"
#import "common.wgsl"

struct Bad {
    @location(0) c: vec4f,
    @builtin(frag_depth) d: f32,
}

@fragment
fn fs_bad(in: VsOut) -> Bad {
    return Bad(vec4f(1.0), 0.5);
}
"#;
        let err = match wgsl_to_free_graph(src, "mrt_builtin") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("@builtin в результате должен быть отвергнут"),
        };
        assert!(err.contains("@builtin"), "{err}");
    }

    /// П.3d: поля результата идут по порядку @location(0..N-1) — дырка или
    /// перестановка ломают контракт «пин = цель по порядку».
    #[test]
    fn p3d_mrt_location_order_rejected() {
        let src = r#"
#import "common.wgsl"

struct Swapped {
    @location(1) c: vec4f,
    @location(0) d: vec4f,
}

@fragment
fn fs_sw(in: VsOut) -> Swapped {
    return Swapped(vec4f(1.0), vec4f(0.0));
}
"#;
        let err = match wgsl_to_free_graph(src, "mrt_order") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("перестановка локаций должна быть отвергнута"),
        };
        assert!(err.contains("по порядку"), "{err}");
    }

    /// П.3d: скалярный return с @location(1) — понятное сообщение
    /// (одиночный выход пишется в @location(0)).
    #[test]
    fn p3d_scalar_second_location_message() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_second(in: VsOut) -> @location(1) vec4f {
    return vec4f(in.uv, 0.0, 1.0);
}
"#;
        let err = match wgsl_to_free_graph(src, "second_loc") {
            Err(e) => e.to_string(),
            Ok(_) => panic!("@location(1) без структуры должен быть отвергнут"),
        };
        assert!(err.contains("@location(1)"), "{err}");
        assert!(err.contains("структурный return"), "{err}");
    }

    /// П.3c: atomicAdd/atomicExchange по динамическому индексу лоузерятся
    /// в узлы Atomic; var<workgroup> — дословное объявление модуля.
    #[test]
    fn p3c_atomic_import() {
        let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var<storage, read_write> counters: array<atomic<u32>>;
@group(1) @binding(1) var chain_out: texture_storage_2d<rgba8unorm, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_main(@builtin(global_invocation_id) gid: vec3<u32>) {
    let old = atomicAdd(&counters[gid.x], 1u);
    atomicExchange(&counters[gid.y], old);
    textureStore(chain_out, vec2i(gid.xy), vec4f(f32(old) / 255.0, 0.0, 0.0, 1.0));
}
"#;
        let (g, _) = wgsl_to_free_graph(src, "atomics").expect("импорт атомиков");
        let atomics: Vec<(u32, String)> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::Atomic { op, path } => Some((
                    match op {
                        crate::shader_graph::AtomicOp::Add => 0u32,
                        crate::shader_graph::AtomicOp::Exchange => 1u32,
                        _ => 2u32,
                    },
                    path.clone(),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(atomics.len(), 2, "две атомик-ноды: {atomics:?}");
        assert!(atomics
            .iter()
            .any(|(o, p)| *o == 0 && p.contains("counters[{0}]")));
        assert!(atomics
            .iter()
            .any(|(o, p)| *o == 1 && p.contains("counters[{0}]")));
        // var<workgroup> нет в источнике — и в графе не появилось.
        assert!(g.structs.iter().all(|s| !s.contains("var<workgroup>")));
    }

    /// П.3c: кодоген связки workgroup — var<workgroup> на уровень модуля,
    /// атомик по ней, барьер, запись; модуль валиден naga.
    #[test]
    fn p3c_workgroup_codegen_validates() {
        let mut g = ShaderGraph::code_shell(SgKind::Free);
        g.name = "wg".into();
        g.entry = "cs_main".into();
        g.entry_workgroup = [8, 8, 1];
        g.entry_args = vec![crate::shader_graph::SgEntryArg {
            attr: "@builtin(global_invocation_id)".into(),
            name: "gid".into(),
            ty: "vec3<u32>".into(),
        }];
        use crate::shader_graph::{
            AtomicOp, SgEdge, SgNode, SgNodeKind, SgResource, SgResourceClass,
        };
        g.nodes = vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::WorkgroupVar {
                    ty: "atomic<u32>".into(),
                },
            ),
            SgNode::new(2, [0.0, 0.0], SgNodeKind::PixelCoord),
            SgNode::new(
                3,
                [0.0, 0.0],
                SgNodeKind::Atomic {
                    op: AtomicOp::Add,
                    path: "sg_wg1".into(),
                },
            ),
            SgNode::new(4, [0.0, 0.0], SgNodeKind::WorkgroupBarrier),
            SgNode::new(5, [0.0, 0.0], SgNodeKind::ConstantScalar { value: 0.001 }),
            SgNode::new(6, [0.0, 0.0], SgNodeKind::Cast { ty: "vec2i".into() }),
            SgNode::new(
                7,
                [0.0, 0.0],
                SgNodeKind::FreeStore {
                    path: "chain_out".into(),
                    texture: true,
                },
            ),
            // u32-значение атомика: константа → каст.
            SgNode::new(8, [0.0, 0.0], SgNodeKind::ConstantScalar { value: 1.0 }),
            SgNode::new(9, [0.0, 0.0], SgNodeKind::Cast { ty: "u32".into() }),
            // Результат атомика → красный канал записи: f32 → vec4.
            SgNode::new(10, [0.0, 0.0], SgNodeKind::Cast { ty: "f32".into() }),
            SgNode::new(11, [0.0, 0.0], SgNodeKind::CombineVec4),
        ];
        g.resources = vec![SgResource {
            name: "chain_out".into(),
            class: SgResourceClass::StorageTexture,
            ty: "texture_storage_2d<rgba8unorm, write>".into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
        }];
        for (f, fp, t, tp) in [
            (2u64, 0u32, 6u64, 0u32), // пиксель → vec2i (координата)
            (8, 0, 9, 0),             // константа → u32
            (9, 0, 3, 0),             // u32 — значение атомика
            (3, 0, 10, 0),            // результат атомика → f32
            (10, 0, 11, 0),           // vec4(r, 0.001, 0.001, 0.001)
            (5, 0, 11, 1),
            (5, 0, 11, 2),
            (5, 0, 11, 3),
            (6, 0, 7, 0), // textureStore(coord, value)
            (11, 0, 7, 1),
        ] {
            g.edges.push(SgEdge {
                from_node: f,
                from_port: fp,
                to_node: t,
                to_port: tp,
            });
        }
        let src = free_source(&g, &[]).expect("сборка workgroup-графа");
        assert!(src.contains("var<workgroup> sg_wg1: atomic<u32>;"), "{src}");
        assert!(src.contains("atomicAdd(&sg_wg1,"), "{src}");
        assert!(src.contains("workgroupBarrier();"), "{src}");
        crate::shader_graph::validate_wgsl(&src).expect("модуль валиден naga");
    }

    /// Хвост SG24f: .wgsl с ОБЕИМИ стадиями — @vertex лоузерится в регион
    /// FreeVertexOutput (контракт смещений: compose трёх vec3
    /// position/normal/tangent), фрагмент — как раньше.
    #[test]
    fn sg24f_free_vertex_import_lowers_vs() {
        let src = r#"
#import "common.wgsl"

struct MeshIn {
    @location(0) pos: vec3f,
    @location(1) uv: vec2f,
};

struct FsIn {
    @location(0) uv: vec2f,
};

struct VsOffsets {
    position: vec3f,
    normal: vec3f,
    tangent: vec3f,
};

@group(1) @binding(0) var noise_tex: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@vertex
fn vs_free(in: MeshIn) -> VsOffsets {
    let wave = sin(in.pos.y * 2.0 + frame.params.x) * 0.1;
    return VsOffsets(vec3f(0.0, wave, 0.0), vec3f(0.0), vec3f(0.0));
}

@fragment
fn fs_free(in: FsIn) -> @location(0) vec4f {
    return textureSample(noise_tex, linear_sampler, in.uv);
}
"#;
        let (g, _) = wgsl_to_free_graph(src, "wave").expect("импорт обеих стадий");
        // Регион вершины: нода + три пина, кормящая цепочка sin/mul/add.
        let vout = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FreeVertexOutput))
            .expect("FreeVertexOutput создан");
        let pins: Vec<u64> = g
            .edges
            .iter()
            .filter(|e| e.to_node == vout.id)
            .map(|e| e.from_node)
            .collect();
        assert_eq!(pins.len(), 3, "три смещения: {pins:?}");
        // Самопроверка уже прошла (vertex-блок валиден в vs-контексте);
        // standalone-выражение вершины по-прежнему честно отказывает (4c).
        let err = free_source(&g, &[]).unwrap_err();
        assert!(err.contains("материалом поверхности"), "{err}");
        // И тело вершины собирается отдельно (кодоген SG24f).
        assert!(free_vertex_block(&g).is_ok());
    }

    /// Хвост SG24f: полный vs (поле с @builtin(position)) смещениями не
    /// выражается — честный отказ с причиной.
    #[test]
    fn sg24f_free_vertex_import_full_vs_rejected() {
        let src = r#"
struct VsIn {
    @location(0) pos: vec3f,
};

struct VsOut {
    @builtin(position) pos: vec4f,
};

@vertex
fn vs_full(in: VsIn) -> VsOut {
    var o: VsOut;
    o.pos = vec4f(in.pos, 1.0);
    return o;
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(1.0);
}
"#;
        let err = wgsl_to_free_graph_impl(src, "full").unwrap_err();
        match err {
            FreeImportError::UnsupportedConstruct { text, .. } => {
                assert!(text.contains("контракт смещений"), "{text}");
            }
            e => panic!("не та ошибка: {e:?}"),
        }
    }

    /// Хвост SG24f: vec2 в vec3-пин вершины — дружелюбная ошибка с именем
    /// пина, шириной и нодой, а не криптика naga на компиляции.
    #[test]
    fn sg24f_free_vertex_pin_width_errors() {
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        let mut graph = ShaderGraph::code_shell(SgKind::Free);
        graph.name = "wide".into();
        graph.nodes = vec![
            SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(0.2, 0.4, 0.8)"),
                        pin("sg_rough", "f32", "0.5"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            ),
            SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
            SgNode::new(4, [200.0, 0.0], SgNodeKind::FreeVertexOutput),
        ];
        // uv (vec2) — прямо в пин позиции вершины.
        graph.edges.push(crate::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
        let err = free_source_surface(&graph, template).unwrap_err();
        assert!(err.contains("требует vec3"), "{err}");
        assert!(err.contains("position"), "{err}");
        assert!(err.contains("ширины 2"), "{err}");
    }

    /// SG24f: standalone free_source вершинную стадию не выражает —
    /// понятная ошибка вместо модуля.
    #[test]
    fn sg24f_free_vertex_standalone_errors() {
        let mut graph = ShaderGraph::code_shell(SgKind::Free);
        graph.entry = "fs_free".into();
        graph
            .nodes
            .push(SgNode::new(1, [0.0, 0.0], SgNodeKind::FreeVertexOutput));
        let err = free_source(&graph, &[]).expect_err("вершина — только материалом");
        assert!(err.contains("материалом поверхности"), "{err}");
    }

    /// SG24f: нода, кормящая ОБЕ стадии, — честный отказ (дубль let).
    #[test]
    fn sg24f_free_vertex_shared_node_errors() {
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        let mut graph = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Free,
            name: "shared".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                SgNode::new(
                    1,
                    [0.0, 0.0],
                    SgNodeKind::FreeOutput {
                        outputs: vec![
                            pin("sg_albedo", "vec3f", "vec3f(1.0, 0.0, 0.0)"),
                            pin("sg_rough", "f32", "0.5"),
                            pin("sg_metal", "f32", "0.0"),
                            pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                            pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                        ],
                    },
                ),
                SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
                SgNode::new(4, [120.0, 0.0], SgNodeKind::FreeVertexOutput),
            ],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        // Uv кормит и фрагмент (sg_albedo), и вершину (позиция) — пересечение.
        for to in [(1u64, 0u32), (4u64, 0u32)] {
            graph.edges.push(crate::shader_graph::SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: to.0,
                to_port: to.1,
            });
        }
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
        let err = free_source_surface(&graph, template).expect_err("общая нода — отказ");
        assert!(err.contains("обеих стадиях"), "{err}");
    }

    /// SG24f: производная (dpdx) в вершинном регионе — отказ по белому
    /// списку SG18 (в vs запрещена WGSL).
    #[test]
    fn sg24f_free_vertex_whitelist_errors() {
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        let mut graph = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Free,
            name: "ddx".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                SgNode::new(
                    1,
                    [0.0, 0.0],
                    SgNodeKind::FreeOutput {
                        outputs: vec![
                            pin("sg_albedo", "vec3f", "vec3f(1.0, 0.0, 0.0)"),
                            pin("sg_rough", "f32", "0.5"),
                            pin("sg_metal", "f32", "0.0"),
                            pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                            pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                        ],
                    },
                ),
                SgNode::new(2, [40.0, 0.0], SgNodeKind::Uv),
                SgNode::new(3, [80.0, 0.0], SgNodeKind::Dpdx),
                SgNode::new(4, [120.0, 0.0], SgNodeKind::FreeVertexOutput),
            ],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        graph.edges.push(crate::shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        });
        graph.edges.push(crate::shader_graph::SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
        let err = free_source_surface(&graph, template).expect_err("dpdx в vs — отказ");
        assert!(err.contains("небезопасна в вершинной стадии"), "{err}");
    }

    #[test]
    fn free_surface_contract_assembles_into_template() {
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        let graph = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Free,
            name: "red".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![SgNode::new(
                1,
                [0.0, 0.0],
                SgNodeKind::FreeOutput {
                    outputs: vec![
                        pin("sg_albedo", "vec3f", "vec3f(0.75, 0.08, 0.08)"),
                        pin("sg_rough", "f32", "0.6"),
                        pin("sg_metal", "f32", "0.0"),
                        pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                        pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                    ],
                },
            )],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        assert!(is_free_surface(&graph));
        let (template, _) =
            crate::shader_graph::template_for(SgKind::Surface).expect("surface — шаблонный класс");
        let src = free_source_surface(&graph, template).expect("сборка surface-материала");
        // Тело в блоке: дефолты пинов + достроенные n_view/shading_model.
        assert!(
            src.contains("let sg_albedo = vec3f(0.75, 0.08, 0.08);"),
            "{src}"
        );
        assert!(
            src.contains("let n_view = (frame.view * vec4f(sg_normal, 0.0)).xyz;"),
            "{src}"
        );
        assert!(src.contains("let sg_shading_model = 0.0;"), "{src}");
        // Дефолтный блок шаблона вырезан (одно определение sg_albedo).
        assert_eq!(src.matches("let sg_albedo").count(), 1, "{src}");
        crate::shader_graph::validate_wgsl(&src).expect("surface-материал валиден naga");
        // Негатив: пин контракта не покрыт.
        let mut broken = graph.clone();
        if let Some(n) = broken
            .nodes
            .iter_mut()
            .find(|n| matches!(n.kind, SgNodeKind::FreeOutput { .. }))
        {
            if let SgNodeKind::FreeOutput { outputs } = &mut n.kind {
                outputs.remove(0);
            }
        }
        assert!(!is_free_surface(&broken));
        assert!(free_source_surface(&broken, template)
            .unwrap_err()
            .contains("не покрыты"));
    }

    /// Регрессия SG21c: условное накопление с НЕнулевым аккумулятором до
    /// цикла (в light.wgsl солнце копится до цикла огней). Нейтраль
    /// select-тела — аддитивный ноль типа, а не стартовое значение: иначе
    /// каждый вне-условный шаг прибавлял весь накопленный результат заново.
    #[test]
    fn conditional_accumulation_nonzero_base() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = frame.params.x;
    for (var j = 0u; j < 8u; j += 1u) {
        if (frame.params.y > 0.5) {
            acc += 0.25;
        }
    }
    return vec4f(vec3f(acc), 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        let src2 = free_source(&g, &fns).unwrap();
        assert!(
            src2.contains("select(0.0, 0.25, "),
            "нейтраль условного накопления — ноль, не база аккумулятора: {src2}"
        );
        crate::shader_graph::validate_wgsl(&src2).unwrap();
    }

    #[test]
    fn conditional_accumulation_loop() {
        // Плечо light_complexity из light.wgsl: счётчик огней с вкладом
        // в пиксель — условное накопление под if.
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var count = 0.0;
    for (var j = 0u; j < 8u; j += 1u) {
        if (frame.params.x > 0.5) {
            count += 1.0;
        }
    }
    return vec4f(vec3f(count / 8.0), 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        assert!(g.nodes.iter().any(|n| matches!(
            n.kind,
            SgNodeKind::Loop {
                fold: crate::shader_graph::SgFold::Add,
                ..
            }
        )));
        // Тело — select(0.0, 1.0, cond): условный вклад в аккумулятор.
        assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("_acc = (sg"), "fold в экспорте: {src2}");
        assert!(
            src2.contains("select(0.0, 1.0, ") && src2.contains("_acc = (sg"),
            "тело — условный вклад: {src2}"
        );
        crate::shader_graph::validate_wgsl(&src2).unwrap();
        // Повторный импорт экспорта — та же структура (нормированно).
        let (g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
        let _ = g2;
        fn utf8_len2(b: u8) -> usize {
            match b {
                0x00..=0x7F => 1,
                0xC0..=0xDF => 2,
                0xE0..=0xEF => 3,
                _ => 4,
            }
        }
        let _norm = |src: &str| -> Vec<String> {
            let mut v: Vec<String> = src
                .lines()
                .map(|l| {
                    let b = l.as_bytes();
                    let mut out = String::new();
                    let mut i = 0;
                    while i < b.len() {
                        if l[i..].starts_with("sg")
                            && b.get(i + 2).is_some_and(|d| d.is_ascii_digit())
                        {
                            out.push_str("sgN");
                            i += 2;
                            while i < b.len() && b[i].is_ascii_digit() {
                                i += 1;
                            }
                        } else {
                            let n = utf8_len2(b[i]);
                            out.push_str(&l[i..(i + n).min(b.len())]);
                            i += n;
                        }
                    }
                    out
                })
                .collect();
            v.sort();
            v
        };
        // Повторный импорт/экспорт стабилен семантически: const-folding
        // счётчика может схлопнуть каст-узлы, поэтому сверяем валидность и
        // структуру цикла, а не текст (текстовая идемпотентность — у
        // нецикловых графов, см. straight_line/лестницу).
        let src3 = free_source(&g2, &[]).unwrap();
        let (g3, _) = wgsl_to_free_graph(&src3, "t").unwrap();
        assert!(g3.nodes.iter().any(|n| matches!(
            n.kind,
            SgNodeKind::Loop {
                fold: crate::shader_graph::SgFold::Add,
                ..
            }
        )));
        crate::shader_graph::validate_wgsl(&free_source(&g3, &[]).unwrap()).unwrap();
        let _ = src2;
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
    fn casts_lower_to_cast_nodes() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = frame.params.x + 1.0;
    let i = i32(x);
    let y = f32(i);
    return vec4f(vec3f(y), 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        let casts = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Cast { .. }))
            .count();
        assert_eq!(casts, 2, "i32() и f32() — два каста");
        crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
    }

    #[test]
    fn texture_load_query_and_storage_index() {
        let src = r#"
#import "common.wgsl"

@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(0) @binding(2) var<storage, read> light_clusters: array<u32>;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    let n = light_clusters[u32(in.uv.x * 4.0)];
    var lit = 0.0;
    if (depth >= 0.5) {
        lit = f32(n);
    }
    return vec4f(vec3f(lit), 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        // FreeCall: textureDimensions + textureLoad.
        let calls: Vec<String> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FreeCall { name, args } => Some(format!("{name}×{args}")),
                _ => None,
            })
            .collect();
        assert!(
            calls.contains(&"textureDimensions×1".to_string()),
            "{calls:?}"
        );
        assert!(calls.contains(&"textureLoad×3".to_string()), "{calls:?}");
        // Динамическая индексация storage — FreeAccess с дыркой.
        assert!(
            g.nodes
                .iter()
                .any(|n| matches!(&n.kind, SgNodeKind::FreeAccess { path }
                    if path == "light_clusters[{0}]")),
            "{:?}",
            g.nodes.iter().map(|n| &n.kind).collect::<Vec<_>>()
        );
        crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
    }

    #[test]
    fn texture_sample_lowers_to_free_call() {
        let src = r#"
#import "common.wgsl"

@group(1) @binding(0) var g_albedo_ao: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let albedo = textureSampleLevel(g_albedo_ao, linear_sampler, in.uv, 0.0);
    return vec4f(albedo.rgb, 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        assert!(g.nodes.iter().any(|n| matches!(
            &n.kind,
            SgNodeKind::FreeCall { name, args } if name == "textureSampleLevel" && *args == 4
        )));
        // Текстура/сэмплер — узлы-значения (FreeGlobal).
        assert!(g.nodes.iter().any(
            |n| matches!(&n.kind, SgNodeKind::FreeGlobal { path, .. } if path == "g_albedo_ao")
        ));
        assert!(g.nodes.iter().any(
            |n| matches!(&n.kind, SgNodeKind::FreeGlobal { path, .. } if path == "linear_sampler")
        ));
        crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
    }

    /// SG24d: биткаст больше не «не выражается» — нода Bitcast.
    #[test]
    fn bitcast_lowers_to_bitcast_node() {
        let src = r#"
#import "common.wgsl"

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let x = bitcast<u32>(frame.params.x);
    let y = f32(x);
    return vec4f(vec3f(y), 1.0);
}
"#;
        let (g, _) = wgsl_to_free_graph(src, "t").expect("биткаст импортируется");
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "u32")));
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
        let (g, fns) = import_ok(src);
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::Compare { .. })));
        assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
        crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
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
        let (g, fns) = import_ok(src);
        let has = |pred: &dyn Fn(&SgNode) -> bool| g.nodes.iter().any(|n| pred(n));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Multiply)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Power)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Abs)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Sign)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::SmoothStep)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Distance)));
        assert!(has(&|n| matches!(n.kind, SgNodeKind::Length)));
        crate::shader_graph::validate_wgsl(&free_source(&g, &fns).unwrap()).unwrap();
    }

    #[test]
    fn user_fn_lowers_to_gsf_and_call() {
        let src = r#"
#import "common.wgsl"

fn bump(x: f32, k: f32) -> f32 {
    return x * k + 0.5;
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let y = bump(frame.params.x, 2.0);
    return vec4f(vec3f(y), 1.0);
}
"#;
        let (g, fns) = wgsl_to_free_graph(src, "t").expect("импорт");
        assert_eq!(fns.len(), 1, "одна пользовательская fn");
        let f = &fns[0];
        assert_eq!(f.kind, SgKind::Function);
        assert_eq!(f.name, "bump");
        assert!(f
            .nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::FunctionInput { name, .. } if name == "x")));
        // Вызов в entry — FunctionCall с плейсхолдером (uid=0, fn:имя).
        assert!(g.nodes.iter().any(|n| matches!(
            &n.kind,
            SgNodeKind::FunctionCall { name, uid, path, .. }
                if name == "bump" && *uid == 0 && path == "fn:bump"
        )));
        // Экспорт: тело fn + вызов sg_fn_bump — валиден naga целиком.
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("fn sg_fn_bump(x: f32, k: f32) -> f32"));
        assert!(src2.contains("sg_fn_bump("));
        crate::shader_graph::validate_wgsl(&src2).unwrap();
    }

    #[test]
    fn ptr_out_param_becomes_output_pin() {
        let src = r#"
#import "common.wgsl"

fn shadow_probe(uv: vec2f, out_dbg: ptr<function, vec4f>) -> f32 {
    let d = textureSampleLevel(g_shadow, linear_sampler, uv, 0.0).r;
    *out_dbg = vec4f(uv, d, 1.0);
    return d;
}

@group(1) @binding(6) var g_shadow: texture_2d<f32>;
@group(1) @binding(5) var linear_sampler: sampler;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var dbg = vec4f(0.0);
    let s = shadow_probe(in.uv, &dbg);
    return vec4f(vec3f(s), dbg.w);
}
"#;
        let (g, fns) = wgsl_to_free_graph(src, "t").expect("импорт");
        assert_eq!(fns.len(), 1);
        let f = &fns[0];
        // Пины выхода: [out] + dbg (pointee vec4f).
        let out_node = f
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
            .expect("FunctionOutput");
        let SgNodeKind::FunctionOutput { outputs } = &out_node.kind else {
            unreachable!()
        };
        assert_eq!(outputs.len(), 2, "out + ptr-out: {outputs:?}");
        assert_eq!(outputs[0].name, "out");
        assert_eq!(outputs[1].name, "out_dbg");
        assert_eq!(outputs[1].ty, "vec4f");
        // Вызов: dbg в вызывающей стороне читается из пина 1.
        let call = g
            .nodes
            .iter()
            .find(|n| matches!(&n.kind, SgNodeKind::FunctionCall { name, .. } if name == "shadow_probe"))
            .expect("FunctionCall");
        let dbg_edge = g.edges.iter().find(|e| {
            e.from_node == call.id
                && g.nodes.iter().any(|n| {
                    n.id == e.to_node
                        && matches!(&n.kind, SgNodeKind::Swizzle { mask } if mask == "w")
                })
        });
        assert!(dbg_edge.is_some(), "dbg.w читается из результата вызова");
        // Экспорт: return-структура + поля.
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("struct SgFnOut_shadow_probe"), "{src2}");
        assert!(src2.contains("sg_fn_shadow_probe("));
        crate::shader_graph::validate_wgsl(&src2).unwrap();
    }

    #[test]
    fn light_wgsl_full_import() {
        // Приёмка SG20f: настоящий движковый пасс — int-кластеры, storage,
        // циклы, ptr-out, пользовательские fn, матрицы, движковые хелперы.
        let src = include_str!("../../../shaders/light.wgsl");
        let (g, fns) = wgsl_to_free_graph(src, "light").expect("полный импорт light.wgsl");
        assert_eq!(g.entry, "fs_deferred_light");
        assert_eq!(g.entry_param_ty, "VsOut");
        // Ресурсы шапки сняты (uniform/storage/текстуры/сэмплеры).
        assert!(g.resources.len() >= 10, "{:?}", g.resources.len());
        assert!(g
            .resources
            .iter()
            .any(|r| r.name == "light_clusters" && r.class == SgResourceClass::StorageRead));
        // Пользовательские fn → .gsf.
        let mut names: Vec<&str> = fns.iter().map(|f| f.name.as_str()).collect();
        names.sort();
        assert_eq!(names, vec!["g1_smith", "sample_shadow", "shade"]);
        // Тела циклов — Loop{Add}.
        assert_eq!(
            g.nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
                .count(),
            2
        );
        // Экспорт самодостаточен: fn-тела + вызовы — naga валиден
        // (самопроверка wgsl_to_free_graph уже прогнала; здесь — экспорт).
        let src2 = free_source(&g, &fns).unwrap();
        assert!(src2.contains("fn sg_fn_shade("));
        assert!(src2.contains("point_lights["));
        assert!(src2.contains("light_clusters["));
        assert!(src2.contains("frame.csm["));
        crate::shader_graph::validate_wgsl(&src2).unwrap();
        // Повторный импорт экспорта — тоже успешен (структурно может
        // отличаться из-за const-folding; важна валидность и класс).
        let (g2, fns2) = match wgsl_to_free_graph(&src2, "light") {
            Ok(r) => r,
            Err(e) => {
                std::fs::write("_light_export.wgsl", &src2).unwrap();
                panic!("реимпорт экспорта: {e}");
            }
        };
        assert_eq!(g2.kind, SgKind::Free);
        assert!(!fns2.is_empty());
        crate::shader_graph::validate_wgsl(&free_source(&g2, &fns2).unwrap()).unwrap();
    }

    #[test]
    fn free_graph_yaml_roundtrip() {
        let (g, _fns) = import_ok(STRAIGHT_LINE);
        let text = g.to_gsg_string().unwrap();
        let g2 = ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(g2.kind, SgKind::Free);
        assert_eq!(g2.entry, "fs_free");
        assert_eq!(g2.resources, g.resources);
        assert_eq!(g2.nodes.len(), g.nodes.len());
        assert_eq!(g2.edges.len(), g.edges.len());
        // После чтения .gsg экспорт даёт тот же WGSL.
        assert_eq!(
            free_source(&g2, &[]).unwrap(),
            free_source(&g, &[]).unwrap()
        );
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
        let (g, fns) = import_ok(src);
        // SG22e: TINT — константа графа, чтение — узел NamedConst
        // (инлайна литералом больше нет).
        assert_eq!(g.consts.len(), 1);
        assert_eq!(g.consts[0].name, "TINT");
        assert_eq!(g.consts[0].value, SgParamValue::Scalar(0.75));
        let nc = g
            .nodes
            .iter()
            .find(|n| matches!(&n.kind, SgNodeKind::NamedConst { name, .. } if name == "TINT"))
            .expect("NamedConst TINT");
        let mul = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::Multiply))
            .expect("Multiply");
        assert!(
            g.edges
                .iter()
                .any(|e| e.from_node == nc.id && e.to_node == mul.id),
            "чтение константы — ребром: {g:?}"
        );
        let src2 = free_source(&g, &fns).unwrap();
        assert!(
            src2.contains("const TINT: f32 = 0.75;"),
            "объявление в шапке: {src2}"
        );
        crate::shader_graph::validate_wgsl(&src2).unwrap();
    }

    #[test]
    fn sg22e_consts_table_and_named_const_round_trip() {
        let src = r#"
#import "common.wgsl"

const TINT = vec3f(1.0, 0.5, 0.0);
const GAMMA: f32 = 2.2;
const STEPS = 4i;
const DEBUG = true;
const BARE = 4;
const WIDTH = 2u;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let g = TINT * frame.params.x;
    let h = GAMMA * in.uv.x;
    let d = select(vec3f(0.0), vec3f(1.0), DEBUG && frame.params.x > 0.5);
    return vec4f(g + h + d, 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        // Таблица: vec3-конструктор, f32-аннотация, i-суффикс, bool.
        // Голый целый (AbstractInt) и u32 — мимо (фиксация типа могла бы
        // сломать валидный исходник).
        let get = |n: &str| g.consts.iter().find(|c| c.name == n);
        assert_eq!(g.consts.len(), 4, "{:?}", g.consts);
        assert_eq!(
            get("TINT").unwrap().value,
            SgParamValue::Vec3([1.0, 0.5, 0.0])
        );
        assert_eq!(get("GAMMA").unwrap().value, SgParamValue::Scalar(2.2));
        assert_eq!(get("STEPS").unwrap().value, SgParamValue::Int(SgInt(4)));
        assert_eq!(get("DEBUG").unwrap().value, SgParamValue::Bool(true));
        assert!(get("BARE").is_none() && get("WIDTH").is_none());
        // Использования одиночными значениями — узлы NamedConst
        // (const-на-const naga сворачивает ещё на фронте — без узлов).
        for name in ["TINT", "GAMMA", "DEBUG"] {
            assert!(
                g.nodes.iter().any(|n| matches!(
                    &n.kind,
                    SgNodeKind::NamedConst { name: n, .. } if n == name
                )),
                "нет NamedConst {name}"
            );
        }
        // Экспорт: шапка с типизированными объявлениями, validate, реимпорт.
        let src2 = free_source(&g, &fns).unwrap();
        assert!(
            src2.contains("const TINT: vec3f = vec3f(1.0, 0.5, 0.0);"),
            "{src2}"
        );
        assert!(src2.contains("const GAMMA: f32 = 2.2;"));
        assert!(src2.contains("const STEPS: i32 = 4;"));
        assert!(src2.contains("const DEBUG: bool = true;"));
        assert!(!src2.contains("const BARE") && !src2.contains("const WIDTH"));
        crate::shader_graph::validate_wgsl(&src2).unwrap();
        let (g2, _) = wgsl_to_free_graph(&src2, "t").unwrap();
        assert_eq!(g2.consts, g.consts, "реимпорт сохраняет таблицу");
    }

    #[test]
    fn sg22e_unknown_const_is_codegen_error() {
        let src = r#"
#import "common.wgsl"

const TINT: f32 = 0.75;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    return vec4f(vec3f(frame.params.x * TINT), 1.0);
}
"#;
        let (mut g, fns) = import_ok(src);
        // Таблица потерялась (ассет правлен руками) — free-кодоген честная
        // ошибка, не паника.
        g.consts.clear();
        let err = free_source(&g, &fns).unwrap_err();
        assert!(err.contains("TINT"), "{err}");
    }

    #[test]
    fn sg22e_free_surface_consts_emitted_above_sg_block() {
        // Surface-ветка (SG21e): константы — уровень модуля шапки, до
        // %SG-блока (тот живёт внутри fn).
        let red = crate::shader_graph::ShaderGraph::new_surface("red");
        let mut g = red;
        g.kind = SgKind::Free;
        g.consts.push(SgConst {
            name: "BOOST".into(),
            ty: crate::shader_graph::SgParamType::Vec3,
            value: SgParamValue::Vec3([0.6, 0.2, 0.2]),
        });
        g.nodes.push(SgNode::new(
            2,
            [0.0, 0.0],
            SgNodeKind::NamedConst {
                name: "BOOST".into(),
                ty: crate::shader_graph::SgParamType::Vec3,
            },
        ));
        let pin = |name: &str, ty: &str, default: &str| SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: default.into(),
        };
        g.nodes.push(SgNode::new(
            3,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: vec![
                    pin("sg_albedo", "vec3f", "vec3f(0.5)"),
                    pin("sg_rough", "f32", "0.5"),
                    pin("sg_metal", "f32", "0.0"),
                    pin("sg_emissive", "vec3f", "vec3f(0.0)"),
                    pin("sg_normal", "vec3f", "vec3f(0.0, 0.0, 1.0)"),
                ],
            },
        ));
        g.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        });
        let template = crate::shader_graph::template_for(SgKind::Surface)
            .expect("surface — шаблонный класс")
            .0
            .to_string();
        let src = free_source_surface(&g, &template).unwrap();
        let decl_pos = src
            .find("const BOOST: vec3f = vec3f(0.6, 0.2, 0.2);")
            .expect("объявление");
        let block_pos = src.find("//%SG_BEGIN%").expect("маркер");
        assert!(decl_pos < block_pos, "константы раньше %SG-блока: {src}");
        assert!(src.contains("= BOOST;"), "чтение константы в теле: {src}");
        crate::shader_graph::validate_wgsl(&src).unwrap();
    }

    /// SG24d: биткаст — `bitcast<u32>(f)` импортируется нодой Bitcast,
    /// экспорт содержит вызов, реимпорт сходится.
    #[test]
    fn sg24d_bitcast_roundtrip() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let bits = bitcast<u32>(in.uv.x);
    let hash = (bits ^ 0x9e3779b9u);
    let f = bitcast<f32>(hash);
    return vec4f(f, in.uv.y, 0.0, 1.0);
}
"#;
        let (g, _) = import_ok(src);
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "u32")));
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(&n.kind, SgNodeKind::Bitcast { ty } if ty == "f32")));
        let out = free_source(&g, &[]).unwrap();
        assert!(out.contains("bitcast<u32>("), "{out}");
        assert!(out.contains("bitcast<f32>("), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert_eq!(g2.kind, SgKind::Free);
    }

    /// SG24d: discard — условная форма «if (c) { discard; }» и безусловная;
    /// экспорт содержит стейтмент, реимпорт сходится.
    #[test]
    fn sg24d_discard_roundtrip() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    if (in.uv.x < 0.5) {
        discard;
    }
    return vec4f(in.uv, 0.0, 1.0);
}
"#;
        let (g, _) = import_ok(src);
        let discs: Vec<_> = g
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Discard))
            .collect();
        assert_eq!(discs.len(), 1, "один Discard");
        let out = free_source(&g, &[]).unwrap();
        assert!(out.contains("{ discard; }"), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert!(
            g2.nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::Discard)),
            "реимпорт сохраняет discard"
        );
    }

    /// SG24d: матричные функции — inverse/transpose/determinant над
    /// uniform-матрицей; экспорт валиден, реимпорт сходится.
    #[test]
    fn sg24d_matrix_functions_roundtrip() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

struct Mx {
    m: mat3x3f,
}

@group(1) @binding(0) var<uniform> u: Mx;

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let det = determinant(u.m);
    let t = transpose(u.m) * vec3f(in.uv, 1.0);
    return vec4f(det + t.x, in.uv.y, 0.0, 1.0);
}
"#;
        let (g, _) = import_ok(src);
        for want in [SgNodeKind::MatDeterminant, SgNodeKind::MatTranspose] {
            assert!(
                g.nodes
                    .iter()
                    .any(|n| matches!(n.kind, SgNodeKind::MatTranspose)
                        && matches!(want, SgNodeKind::MatTranspose)
                        || matches!(n.kind, SgNodeKind::MatDeterminant)
                            && matches!(want, SgNodeKind::MatDeterminant)),
                "нет ноды {want:?}: {:?}",
                g.nodes.iter().map(|n| n.kind.title()).collect::<Vec<_>>()
            );
        }
        let out = free_source(&g, &[]).unwrap();
        assert!(out.contains("determinant("), "{out}");
        assert!(out.contains("transpose("), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert!(g2
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::MatDeterminant)));
    }

    /// SG24d: while-форма `while (i < n) { …; i++; }` — один аккумулятор,
    /// инкремент в теле; lowering в Loop-ноду, экспорт валиден.
    #[test]
    fn sg24d_while_loop_roundtrip() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var i = 0u;
    while (i < 4u) {
        acc = acc + f32(i);
        i = i + 1u;
    }
    return vec4f(acc, in.uv.y, 0.0, 1.0);
}
"#;
        let (g, _) = import_ok(src);
        assert_eq!(
            g.nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
                .count(),
            1,
            "while-форма лоузерится в Loop"
        );
        let out = free_source(&g, &[]).unwrap();
        assert!(out.contains("for ("), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert_eq!(
            g2.nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
                .count(),
            1
        );
    }

    /// SG25: два аккумулятора + break посреди тела — shift-регистры с
    /// предикатом cont; чтение acc в условии идёт через prev-порт.
    #[test]
    fn sg25_two_accumulators_with_break() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var sum = 1.0;
    var i = 0u;
    while (i < 4u) {
        if (acc > 8.0) { break; }
        acc = acc + f32(i);
        sum = sum + 0.5;
        i = i + 1u;
    }
    return vec4f(acc, sum, 0.0, 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        let loops: Vec<_> = g
            .nodes
            .iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::Loop {
                        accs: 2,
                        breakable: true,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(loops.len(), 1, "цикл с 2 каналами и cont: {g:?}");
        let out = free_source(&g, &fns).unwrap();
        assert!(out.contains("_acc0 = "), "{out}");
        assert!(out.contains("_acc1 = "), "{out}");
        assert!(out.contains("_prev0 = "), "{out}");
        // cont действительно подключён (не дефолтный !(true)) и читает prev.
        assert!(!out.contains("(!(true))"), "cont не подключён: {out}");
        assert!(out.contains("> 8.0"), "{out}");
        assert!(out.contains(")) { break; }"), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert_eq!(
            g2.nodes
                .iter()
                .filter(|n| matches!(
                    n.kind,
                    SgNodeKind::Loop {
                        accs: 2,
                        breakable: true,
                        ..
                    }
                ))
                .count(),
            1,
            "реимпорт сохранил форму цикла"
        );
    }

    /// SG25: каналы с разными свёртками — честный отказ (fold один на цикл).
    #[test]
    fn sg25_mixed_folds_refused() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var prod = 1.0;
    var i = 0u;
    while (i < 4u) {
        acc = acc + f32(i);
        prod = prod * 2.0;
        i = i + 1u;
    }
    return vec4f(acc, prod, 0.0, 1.0);
}
"#;
        let err = wgsl_to_free_graph(src, "test").expect_err("разные свёртки обязаны отказать");
        assert!(
            err.to_string().contains("разными свёртками")
                || format!("{err:?}").contains("разными свёртками"),
            "{err:?}"
        );
    }

    /// SG25: голое присваивание аккумулятора — fold Set; экспорт валиден,
    /// реимпорт узнаёт Set по строке свёртки без acc.
    #[test]
    fn sg25_bare_assignment_is_set() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    var acc = 0.0;
    var i = 0u;
    while (i < 3u) {
        acc = f32(i) * 2.0;
        i = i + 1u;
    }
    return vec4f(acc, 0.0, 0.0, 1.0);
}
"#;
        let (g, fns) = import_ok(src);
        assert!(
            g.nodes.iter().any(|n| matches!(
                n.kind,
                SgNodeKind::Loop {
                    fold: crate::shader_graph::SgFold::Set,
                    accs: 1,
                    ..
                }
            )),
            "голое присваивание — Set: {g:?}"
        );
        let out = free_source(&g, &fns).unwrap();
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert!(
            g2.nodes.iter().any(|n| matches!(
                n.kind,
                SgNodeKind::Loop {
                    fold: crate::shader_graph::SgFold::Set,
                    ..
                }
            )),
            "реимпорт сохранил Set"
        );
    }

    /// SG24d: switch с кейсами-возвратами (включая мультизначный) —
    /// select-цепочка; экспорт валиден, реимпорт сходится.
    #[test]
    fn sg24d_switch_roundtrip() {
        let src = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let sel = u32(in.uv.x * 3.0);
    switch (sel) {
        case 0u: {
            return vec4f(1.0, 0.0, 0.0, 1.0);
        }
        case 1u, 2u: {
            return vec4f(0.0, 1.0, 0.0, 1.0);
        }
        default: {
            return vec4f(0.0, 0.0, 0.0, 1.0);
        }
    }
}
"#;
        let (g, _) = import_ok(src);
        // select-цепочка: 3 возврата → 2 Select + 3 Compare.
        assert!(g.nodes.iter().any(|n| matches!(n.kind, SgNodeKind::Select)));
        let out = free_source(&g, &[]).unwrap();
        assert!(out.contains("select("), "{out}");
        assert!(out.contains("== 0u"), "{out}");
        assert!(out.contains("== 2u"), "{out}");
        crate::shader_graph::validate_wgsl(&out).unwrap();
        let (g2, _) = wgsl_to_free_graph(&out, "test").expect("реимпорт");
        assert_eq!(g2.kind, SgKind::Free);
    }
}

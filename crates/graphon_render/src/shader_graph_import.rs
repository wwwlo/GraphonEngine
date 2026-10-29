//! Обратный импорт .wgsl в шейдер-граф (SG14a): «Импорт как граф».
//!
//! Работает ТОЛЬКО для WGSL, порождённого кодогеном
//! ([`crate::shader_graph::fragment_source`]): файл обязан быть одним из
//! трёх шаблонов с заменённым блоком (возможны вставки sg_params-декларации,
//! [`SG_SHADOW_DECLS`] и [`SG_ENV_DECLS`]). Каждая строка `let sg{id}_{порт} = …;`
//! разворачивается в ноду; вид узнaётся по структуре выражения — тем же
//! формам, что эмитят expr-ветки кодогена. Нода с несколькими выходами
//! (Split*/SampleTexture/PointLightByIndex/Loop) приходит несколькими
//! строками с одним id — мержится по нему. Константы инлайнятся кодогеном
//! в точке использования — узлы под них создаются, только если литерал не
//! совпал с дефолтом порта.
//!
//! Честные потери (код восстанавливается байт-в-байт после нормализации):
//! • StaticSwitch свёрнут кодогеном в прямое ребро — переключатель не
//!   восстанавливается, строка-алиас `let sgA_0 = sgB_C;` выбрасывается;
//! • имена параметров не живут в WGSL — слоты страницы становятся `p00…`;
//! • дефолты параметров обнуляются;
//! • позиции нод не хранятся в коде — авто-раскладка слоями.
//!
//! Самопроверка: импортированный граф регенерируется и сравнивается с
//! исходником после нормализации (маскируется строка-комментарий со
//! счётчиком нод, выбрасываются строки-алиасы).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::shader_graph::{
    self, fmt_f32, sg_params_decls, SgCmp, SgConst, SgEdge, SgFold, SgKind, SgNode, SgNodeKind,
    SgParam, SgParamType, SgParamValue, ShaderGraph, MAX_SG_PARAMS, SG_BEGIN, SG_END,
    SG_ENV_DECLS, SG_SHADOW_DECLS, SG_VERSION, SURFACE_EPILOGUE,
};

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum SgImportError {
    /// Файл не совпал ни с одним из трёх шаблонов (чужой/рукописный .wgsl).
    NotTemplate,
    /// Конструкция вне словаря нод — с номером строки блока.
    UnsupportedConstruct { line: usize, text: String },
    /// Файл похож на шаблонный, но регенерация разошлась (баг импортёра).
    Inconsistent { reason: String },
}

impl fmt::Display for SgImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SgImportError::NotTemplate => write!(
                f,
                "файл не порождён кодогеном шейдер-графов (не совпал ни с \
                 surface-, ни с glass-, ни с post-шаблоном)"
            ),
            SgImportError::UnsupportedConstruct { line, text } => write!(
                f,
                "строка {line}: конструкция не выражается нодами графа: {text}"
            ),
            SgImportError::Inconsistent { reason } => {
                write!(f, "импорт не сошёлся с кодогеном: {reason}")
            }
        }
    }
}

impl std::error::Error for SgImportError {}

/// Sidecar переопределённых дефолтов пинов: строки «// graphon-default:
/// id порт = выражение» вынимаются из блока до разбора (иначе парсер
/// споткнётся о комментарий) и применяются к нодам после него. Выражение
/// — дословный хвост строки (может содержать пробелы и «=»).
fn extract_defaults_sidecar(block: &str) -> (String, BTreeMap<(u64, String), String>) {
    const PREFIX: &str = "// graphon-default: ";
    let mut side = BTreeMap::new();
    let mut kept: Vec<&str> = Vec::new();
    for l in block.lines() {
        let Some(rest) = l.trim_start().strip_prefix(PREFIX) else {
            kept.push(l);
            continue;
        };
        let rest = rest.trim();
        let Some((id_str, tail)) = rest.split_once(' ') else {
            continue;
        };
        let (Ok(id), Some((port, expr))) = (id_str.parse::<u64>(), tail.split_once(" = ")) else {
            continue;
        };
        side.insert((id, port.trim().to_string()), expr.trim().to_string());
    }
    (
        kept.join(
            "
",
        ),
        side,
    )
}

// ─── Функции (SG19): fn sg_fn_* ↔ графы .gsf ─────────────────────────────

/// Разобранная функция из сгенерированного кода: сигнатура + тело.
#[derive(Clone, Debug)]
pub struct FnDef {
    /// Имя после префикса `sg_fn_` (санитизированное).
    pub name: String,
    /// Параметры: (имя, WGSL-тип).
    pub params: Vec<(String, String)>,
    /// Возвращаемые пины: один («out») или поля return-структуры.
    pub rets: Vec<crate::shader_graph::SgFnPin>,
    /// Строки тела (let/var, без return).
    pub body: String,
    /// Выражения return (одно; для структуры — позиционные аргументы ctor).
    pub rets_expr: Vec<String>,
}

/// Тип порта-пина (bool, ширина) из WGSL-имени типа.
fn pin_ty(ty: &str) -> Ty {
    let t = crate::shader_graph::sg_type_of_wgsl_public(ty);
    (t.is_bool(), t.width() as u8)
}

fn fn_pin(name: &str, ty: &str) -> crate::shader_graph::SgFnPin {
    crate::shader_graph::SgFnPin {
        name: name.to_string(),
        ty: ty.to_string(),
        default: String::new(),
    }
}

/// Число аргументов «математической» ноды кодогена (SG19c): вызовы с такими
/// именами извлекаются из выражений в узлы (а не в override-строки) — типы
/// текут через рёбра, полиморфный сплат работает.
fn codegen_fn_arity(name: &str) -> Option<usize> {
    const UNARY: &[&str] = &[
        "sqrt",
        "exp",
        "exp2",
        "log",
        "log2",
        "inverseSqrt",
        "sign",
        "ceil",
        "round",
        "trunc",
        "fract",
        "floor",
        "sin",
        "cos",
        "tan",
        "normalize",
        "saturate",
        "abs",
        "length",
        "dpdx",
        "dpdy",
        "fwidth",
        "oneMinus",
        "hash12",
        "linear_depth",
        "oct_decode",
        "oct_normal_world",
        "tonemap_aces",
        "apply_grade",
    ];
    const BINARY: &[&str] = &[
        "min",
        "max",
        "pow",
        "step",
        "dot",
        "distance",
        "atan2",
        "reflect",
        "edge_fade",
        "point_light_falloff",
        "world_pos",
        "view_pos",
        "fresnel_schlick",
        "apply_vignette",
    ];
    const TERNARY: &[&str] = &[
        "mix",
        "smoothstep",
        "clamp",
        "project_to_uv",
        "sky_radiance",
    ];
    if UNARY.contains(&name) {
        Some(1)
    } else if BINARY.contains(&name) {
        Some(2)
    } else if TERNARY.contains(&name) {
        Some(3)
    } else {
        None
    }
}

/// Верхнеуровневое разбиение по запятым (со скобочной глубиной).
fn split_top_commas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => {
                out.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

/// Вырезает из источника блок вставки функций (SG19): `// Функция «…»`
/// + `fn sg_fn_*` (и их return-структуры) — один непрерывный спан после
/// последнего #import. Вырезается байт-в-байт, чтобы суффикс/префикс
/// шаблона сошлись; определения разбираются из того же спана.
fn extract_fn_defs(src: &str) -> (String, Vec<FnDef>) {
    let Some(defs_start) = src.find("// Функция «") else {
        return (src.to_string(), Vec::new());
    };
    let lines: Vec<&str> = src.lines().collect();
    let mut structs: BTreeMap<String, Vec<(String, String)>> = BTreeMap::new();
    let mut defs: Vec<FnDef> = Vec::new();
    let mut defs_end = None;
    let mut i = 0usize;
    // Смещение начала каждой строки в байтах.
    let mut off = 0usize;
    let mut offs = Vec::with_capacity(lines.len() + 1);
    for l in &lines {
        offs.push(off);
        off += l.len() + 1;
    }
    offs.push(off);
    while i < lines.len() {
        let tt = lines[i].trim_start();
        if let Some(rest) = tt.strip_prefix("struct SgFnOut_") {
            if let Some(name) = rest.strip_suffix(" {") {
                let mut fields = Vec::new();
                i += 1;
                while i < lines.len() {
                    let f = lines[i].trim();
                    if f == "}" {
                        break;
                    }
                    if let Some((n, ty)) = f.strip_suffix(',').and_then(|f| f.split_once(": ")) {
                        fields.push((n.trim().to_string(), ty.trim().to_string()));
                    }
                    i += 1;
                }
                structs.insert(name.to_string(), fields);
                i += 1;
                continue;
            }
        }
        if let Some(rest) = tt.strip_prefix("fn sg_fn_") {
            let Some(paren) = rest.find('(') else {
                i += 1;
                continue;
            };
            let name = rest[..paren].to_string();
            let Some(arrow) = rest.find(") -> ") else {
                i += 1;
                continue;
            };
            let args: Vec<(String, String)> = split_top_commas(&rest[paren + 1..arrow])
                .into_iter()
                .filter_map(|a| {
                    a.split_once(": ")
                        .map(|(n, ty)| (n.trim().to_string(), ty.trim().to_string()))
                })
                .collect();
            let Some(ret) = rest[arrow + 5..].strip_suffix(" {") else {
                i += 1;
                continue;
            };
            let ret = ret.trim();
            let mut body_lines: Vec<String> = Vec::new();
            let mut rets_expr: Vec<String> = Vec::new();
            let mut sidecar: Vec<String> = Vec::new();
            i += 1;
            // Глубина скобок: тело fn заканчивается на «}» нулевой глубины.
            // Вложенные блоки (for/if кодогена) пишутся в тело целиком —
            // в т.ч. их «}», parse_loop ждёт строку закрытия (SG12×SG19:
            // цикл внутри fn раньше обрезался по скобке for-блока).
            let mut depth = 1usize;
            while i < lines.len() {
                let l = lines[i];
                let lt = l.trim();
                let opens = l.matches('{').count();
                let closes = l.matches('}').count();
                if depth + opens == closes {
                    break;
                }
                if opens == 0 && closes == 0 {
                    if let Some(expr) = lt.strip_prefix("return ").and_then(|e| e.strip_suffix(';')) {
                        rets_expr.push(expr.trim().to_string());
                    } else if lt.starts_with("// graphon-default:") {
                        sidecar.push(l.to_string());
                    } else if !lt.is_empty() && !lt.starts_with("//") {
                        body_lines.push(l.to_string());
                    }
                } else {
                    body_lines.push(l.to_string());
                }
                depth += opens;
                depth -= closes;
                i += 1;
            }
            // Конец спана: после фигурной скобки последней функции и её пустых строк.
            i += 1;
            while lines.get(i).is_some_and(|l| l.trim().is_empty()) {
                i += 1;
            }
            defs_end = offs.get(i).copied();
            let rets = match structs.get(ret) {
                Some(fields) => fields.iter().map(|(n, ty)| fn_pin(n, ty)).collect(),
                None => vec![fn_pin("out", ret)],
            };
            let mut body = sidecar.join("\n");
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(&body_lines.join("\n"));
            defs.push(FnDef {
                name,
                params: args,
                rets,
                body,
                rets_expr,
            });
            continue;
        }
        i += 1;
    }
    let Some(defs_end) = defs_end else {
        return (src.to_string(), defs);
    };
    let out = format!("{}{}", &src[..defs_start], &src[defs_end..]);
    (out, defs)
}

/// Тело функции → граф .gsf: FunctionInput на параметр (id 1..=N), тело
/// тем же словарём нод, FunctionOutput с рёбрами из return'ов. `consts` —
/// константы рукописного исходника (SG19c), видимые телу.
fn fn_body_to_graph(
    def: &FnDef,
    consts: &BTreeMap<String, f32>,
    all_defs: &BTreeMap<String, FnDef>,
) -> Result<ShaderGraph, SgImportError> {
    let mut bp = BlockParse::new();
    bp.consts = consts.clone();
    for (n, d) in all_defs {
        bp.fn_defs.insert(n.clone(), d.clone());
    }
    for (i, (aname, aty)) in def.params.iter().enumerate() {
        let id = i as u64 + 1;
        bp.nodes.push((
            id,
            SgNodeKind::FunctionInput {
                name: aname.clone(),
                ty: aty.clone(),
                default: String::new(),
            },
            Vec::new(),
        ));
        bp.outs.insert((id, 0), pin_ty(aty));
        bp.fn_args.insert(aname.clone(), (id, aty.clone()));
    }
    bp.parse_fn_body(def)?;
    let mut g = bp.assemble_function(def)?;
    g.name = def.name.clone();
    shader_graph_layout(&mut g);
    Ok(g)
}

/// Публичная точка входа: WGSL, порождённый кодогеном, → граф.
pub fn wgsl_to_graph(src: &str) -> Result<ShaderGraph, SgImportError> {
    wgsl_to_graph_full(src).map(|(g, _)| g)
}

/// То же с телами функций (SG19): (граф, .gsf-графы в порядке определений).
/// Пины FunctionCall при импорте: uid=0, path = «fn:имя» — прикладной слой
/// (крэйт app) резолвит по библиотеке или создаёт .gsf.
pub fn wgsl_to_graph_full(src: &str) -> Result<(ShaderGraph, Vec<ShaderGraph>), SgImportError> {
    let full = src.replace("\r\n", "\n");
    let (cut, defs) = extract_fn_defs(&full);
    let defs_map: BTreeMap<String, FnDef> =
        defs.iter().map(|d| (d.name.clone(), d.clone())).collect();
    let fns = {
        let mut map = std::collections::HashMap::new();
        for d in &defs {
            map.insert(
                (0u64, format!("fn:{}", d.name)),
                fn_body_to_graph(d, &BTreeMap::new(), &defs_map).map_err(|e| {
                    SgImportError::Inconsistent {
                        reason: format!("функция «{}»: {e}", d.name),
                    }
                })?,
            );
        }
        crate::shader_graph::FnMap(map)
    };
    // Vertex-стадия (SG18c): в сгенерированном коде вершинных маркеров уже
    // нет — блок ищется по якорям шаблона (текст до маркера и первые строки
    // после него; блок одинаков в обеих vs-функциях). Для сопоставления
    // обёртки шаблона текст блока вырезается из источника; verify сверяется
    // с ПОЛНЫМ источником.
    let tpl_lf = shader_graph::MESH_WGSL.replace("\r\n", "\n");
    let vblock = extract_vertex_block(&cut, &tpl_lf).filter(|s| !s.trim().is_empty());
    let stripped = match &vblock {
        Some(vb) => cut.replace(vb.as_str(), ""),
        None => cut.clone(),
    };
    let (kind, block) = strip_template(&stripped)?;
    // Шапка констант графа (SG22e/i): strip_template её срезает — парсим из
    // исходника; декларации вернутся в g.consts, имена/типы — в таблицу
    // чтений NamedConst (в т.ч. для «имя.x» — свизл, см. match_let).
    let header_consts = parse_header_consts(&full)?;
    // Эпилог TBN дописывается кодогеном в конец surface-блока — снимаем.
    let block = if kind == SgKind::Surface {
        block
            .strip_suffix(SURFACE_EPILOGUE)
            .ok_or(SgImportError::Inconsistent {
                reason: "нет эпилога TBN в surface-блоке".into(),
            })?
    } else {
        block.as_str()
    };
    let (block, defaults_side) = extract_defaults_sidecar(block);
    let mut bp = BlockParse::new();
    bp.defaults_side = defaults_side;
    for c in &header_consts {
        bp.named_consts.insert(c.name.clone(), c.ty);
    }
    for d in &defs {
        bp.fn_defs.insert(d.name.clone(), d.clone());
    }
    let name = bp.parse_block(kind, &block)?;
    if let Some(vb) = &vblock {
        // Sidecar vertex-блока — в общую карту (пины VertexOutput и общие
        // с фрагментом ноды восстанавливаются дословно).
        let (vb, vside) = extract_defaults_sidecar(vb);
        for (k, v) in vside {
            bp.defaults_side.insert(k, v);
        }
        bp.parse_vertex_block(&vb)?;
    }
    let mut g = bp.assemble(kind)?;
    if !header_consts.is_empty() {
        g.consts = header_consts;
    }
    verify(kind, &g, &full, &fns)?;
    g.name = name;
    let fn_graphs = defs
        .iter()
        .map(|d| fn_body_to_graph(d, &BTreeMap::new(), &defs_map))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((g, fn_graphs))
}

// ─── Определение шаблона и снятие обёртки ────────────────────────────────

/// Тело vertex-блока в СГЕНЕРИРОВАННОМ коде (SG18c): маркеров там уже нет —
/// спан ищется по якорям шаблона: текст до первого маркера и первые ДВЕ
/// строки после него (длинный якорь зацепил бы второй vs-спан, которого в
/// генерате нет). None — якоря не найдены.
fn extract_vertex_block(src: &str, tpl: &str) -> Option<String> {
    // SG27g: якорь «pre» берём с шаблона без строк маркеров интерполяторов —
    // в сгенерированном коде этих строк нет (кодоген заменил содержимым),
    // иначе src.find(pre) не находит якоря и тело блока не вырезается.
    let tpl = &strip_vsout_markers(tpl);
    let bi = tpl.find(shader_graph::SG_VS_BEGIN)?;
    let ei = tpl.find(shader_graph::SG_VS_END)?;
    if bi >= ei {
        return None;
    }
    let pre = &tpl[..bi];
    let after = &tpl[ei + shader_graph::SG_VS_END.len()..];
    let post = match after.find('\n') {
        Some(k) => {
            let rest = &after[k + 1..];
            let k2 = rest.find('\n').unwrap_or(rest.len());
            &after[..k + 1 + k2]
        }
        None => after,
    };
    let i = src.find(pre)? + pre.len();
    let j = src[i..].find(post)? + i;
    Some(src[i..j].to_string())
}

/// Маркеры кастомных интерполяторов (SG27g): в сгенерированном коде строки
/// маркеров удалены кодогеном целиком (содержимое их заменяет), в шаблоне
/// живут — срезаем из обоих текстов, как vertex-спаны. Графы с интерполяторами
/// round-trip через WGSL не проходят: поля/записи остаются в источнике,
/// импорт такой файл честно отвергает как не шаблонный.
fn strip_vsout_markers(src: &str) -> String {
    src.lines()
        .filter(|l| {
            let t = l.trim();
            t != shader_graph::SG_VSOUT_EXTRA && t != shader_graph::SG_VSOUT_INIT
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Срезает vertex-спаны (SG18b): маркеры %SG_VS_BEGIN%/%SG_VS_END% и тело
/// между ними — во всех vs-функциях шаблона или источника. Остаток — валидный
/// код с пустыми строками на месте маркеров, одинаково для шаблона и
/// генерата (см. replace_all_spans в кодогене).
fn strip_vertex_blocks(src: &str) -> String {
    let (b, e) = (shader_graph::SG_VS_BEGIN, shader_graph::SG_VS_END);
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let (Some(i), Some(j)) = (rest.find(b), rest.find(e)) {
        if i >= j {
            break;
        }
        out.push_str(&rest[..i]);
        rest = &rest[j + e.len()..];
    }
    out.push_str(rest);
    out
}

/// Вставка инжектируемых деклараций после последнего #import — та же
/// логика, что в generate_fragment (порядок: SHADOW, затем ENV, затем fn).
fn insert_after_imports(prefix: &str, inject: &str) -> String {
    let at = prefix
        .rfind("\n#import")
        .map(|i| prefix[i..].find('\n').map_or(prefix.len(), |j| i + j + 1))
        .unwrap_or(0);
    format!("{}{}{}", &prefix[..at], inject, &prefix[at..])
}

fn strip_template(src0: &str) -> Result<(SgKind, String), SgImportError> {
    // SG27g: сравнение идёт по копиям без строк маркеров интерполяторов
    // (в генерате их строк нет — кодоген заменил содержимым); блок шаблона
    // возвращается из ИСХОДНИКА — маркеры %SG_BEGIN%/%SG_END% в нём на месте.
    let filtered = strip_vsout_markers(src0);
    // Шапка констант графа (SG22e): `enable f16;` и объявления `const …;`
    // стоят ВЫШЕ любого шаблонного префикса — срезаются до матчинга
    // (источник сюда приходит LF-нормализованным).
    let src = {
        let mut at = 0;
        for line in filtered.lines() {
            if line.is_empty() || line.starts_with("const ") || line.starts_with("enable ") {
                at += line.len() + 1;
            } else {
                break;
            }
        }
        &filtered[at..]
    };
    for kind in [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Sky,
        SgKind::Compute,
    ] {
        let (tpl, _) = shader_graph::template_for(kind).expect("класс из списка шаблонных");
        let tpl = tpl.replace("\r\n", "\n");
        // Vertex-спан шаблона срезается так же, как у источника (SG18b);
        // маркеры интерполяторов (SG27g) — симметрично.
        let tpl = strip_vertex_blocks(&strip_vsout_markers(&tpl));
        let (Some(b), Some(e)) = (tpl.find(SG_BEGIN), tpl.find(SG_END)) else {
            continue;
        };
        let prefix = &tpl[..b];
        let suffix = &tpl[e + SG_END.len()..];
        // Инжекты кодогена (порядок как в generate_fragment: SHADOW, ENV, fn;
        // fn-вставки матчер префикса не покрывает — тот же предел, что и у
        // функций с тенями). Комбинации × необязательная sg_params-шапка.
        let shadowed = insert_after_imports(prefix, SG_SHADOW_DECLS);
        let envd = insert_after_imports(prefix, SG_ENV_DECLS);
        let both = insert_after_imports(prefix, &format!("{SG_SHADOW_DECLS}{SG_ENV_DECLS}"));
        let decls = sg_params_decls(kind);
        for pre in [
            prefix.to_string(),
            shadowed.clone(),
            envd.clone(),
            both.clone(),
            format!("{decls}{prefix}"),
            format!("{decls}{shadowed}"),
            format!("{decls}{envd}"),
            format!("{decls}{both}"),
        ]
        .into_iter()
        {
            if let Some(rest) = src.strip_prefix(pre.as_str()) {
                if rest.ends_with(suffix) {
                    // Блок — середина ОТФИЛЬТРОВАННОГО текста (в сгенерированном
                    // коде маркеров %SG_*% нет — кодоген их заменил блоком).
                    return Ok((
                        kind,
                        src[pre.len()..src.len() - suffix.len()].to_string(),
                    ));
                }
                eprintln!(
                    "strip: prefix OK, суффикс не сошёл; хвост src: {:?}",
                    &src[src.len().saturating_sub(160)..]
                );
            }
        }
    }
    Err(SgImportError::NotTemplate)
}

// ─── Дерево выражения ────────────────────────────────────────────────────

/// Подмножество WGSL, порождаемое expr-ветками.
#[derive(Clone, Debug)]
enum Rhs {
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
    fn render(&self) -> String {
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
fn flatten_raw(r: &Rhs) -> Option<String> {
    match r {
        Rhs::Raw(s) => Some(s.clone()),
        Rhs::Comp(e, c) => flatten_raw(e).map(|s| format!("{s}.{c}")),
        _ => None,
    }
}

fn fmt_call(name: &str, args: &[Rhs]) -> String {
    format!(
        "{name}({})",
        args.iter().map(Rhs::render).collect::<Vec<_>>().join(", ")
    )
}

// ─── Лексер ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Id(String),
    Num(String),
    P(String),
}

fn lex(s: &str) -> Result<Vec<Tok>, String> {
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

struct P<'t> {
    toks: &'t [Tok],
    pos: usize,
}

impl<'t> P<'t> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }
    fn eat(&mut self, p: &str) -> bool {
        if matches!(self.peek(), Some(Tok::P(x)) if x == p) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expect(&mut self, p: &str) -> Result<(), String> {
        if self.eat(p) {
            Ok(())
        } else {
            Err(format!("ожидалось «{p}»"))
        }
    }
    fn expect_id(&mut self, name: &str) -> Result<(), String> {
        if matches!(self.peek(), Some(Tok::Id(x)) if x == name) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("ожидался идентификатор «{name}»"))
        }
    }
    fn expect_num(&mut self, name: &str) -> Result<(), String> {
        if matches!(self.peek(), Some(Tok::Num(x)) if x == name) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("ожидалось число «{name}»"))
        }
    }

    fn expr(&mut self) -> Result<Rhs, String> {
        let mut a = self.and_level()?;
        while self.eat("||") {
            let b = self.and_level()?;
            a = Rhs::Bin("||".into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    fn and_level(&mut self) -> Result<Rhs, String> {
        let mut a = self.cmp_level()?;
        while self.eat("&&") {
            let b = self.cmp_level()?;
            a = Rhs::Bin("&&".into(), Box::new(a), Box::new(b));
        }
        Ok(a)
    }
    fn cmp_level(&mut self) -> Result<Rhs, String> {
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
    fn bit_level(&mut self) -> Result<Rhs, String> {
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
    fn add_level(&mut self) -> Result<Rhs, String> {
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
    fn mul_level(&mut self) -> Result<Rhs, String> {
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
    fn unary(&mut self) -> Result<Rhs, String> {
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
    fn postfix(&mut self) -> Result<Rhs, String> {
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
    fn call_args(&mut self) -> Result<Vec<Rhs>, String> {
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
    fn primary(&mut self) -> Result<Rhs, String> {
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
                    self.expect("]")?;
                    self.expect(".")?;
                    let Some(Tok::Id(c)) = self.peek().cloned() else {
                        return Err("ожидалась компонента sg_params".into());
                    };
                    self.pos += 1;
                    return Ok(match c.as_str() {
                        "x" => Rhs::Call("sg_param_x".into(), vec![Rhs::Lit(n)]),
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

fn parse_rhs(s: &str) -> Result<Rhs, String> {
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
type Ty = (bool, u8);

/// Значение входного порта ноды.
#[derive(Clone, Debug)]
enum PortVal {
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
struct Matched {
    kind: SgNodeKind,
    /// Значения ВСЕХ входов ноды (по порядку портов).
    in_ports: Vec<PortVal>,
    /// Какой выходной порт порождена эта строка.
    out_port: u32,
    /// Тип этого выхода.
    out_ty: Ty,
}

struct BlockParse {
    /// Типы уже разобранных выходов: (узел, порт) → тип.
    outs: BTreeMap<(u64, u32), Ty>,
    /// Алиасы (свёрнутый StaticSwitch): (id, порт) → цель.
    alias: BTreeMap<(u64, u32), (u64, u32)>,
    /// Число каналов разобранных циклов (SG25): id → N (prev-порт = N+1+k).
    loop_shapes: BTreeMap<u64, u32>,
    /// Ноды: id → (вид, входы).
    nodes: Vec<(u64, SgNodeKind, Vec<PortVal>)>,
    /// Слоты uniform-страницы параметров: индекс → нулевое значение.
    param_slots: BTreeMap<usize, SgParamValue>,
    /// Финальные let'ы: rhs по порядку портов выхода.
    finals: Vec<Rhs>,
    /// Финальные apply-операторы vertex-стадии (SG18c): rhs по порядку
    /// пинов VertexOutput (position/normal/tangent).
    vertex_finals: Vec<Rhs>,
    /// Sidecar переопределённых дефолтов пинов: (узел, порт) → выражение.
    /// Применяется после разбора — sidecar авторитетнее словаря (литерал
    /// в коде неотличим от константы-ноды, комментарий однозначен).
    defaults_side: BTreeMap<(u64, String), String>,
    /// Определения функций блока (SG19): санитизированное имя → def.
    fn_defs: BTreeMap<String, FnDef>,
    /// Аргументы текущей функции (парсинг тела .gsf): имя → (узел, тип).
    fn_args: BTreeMap<String, (u64, String)>,
    /// Отложенные вызовы функций: let sg{ID}_c = sg_fn_x(…) — узел строится
    /// по первому чтению поля sg{ID}_c.{pin}.
    pending_calls: BTreeMap<u64, (String, Vec<Rhs>)>,
    /// Константы рукописного шейдера (SG19c): имя → значение (f32).
    consts: BTreeMap<String, f32>,
    /// Именованные константы графа (SG23b): имя → тип (значение — в
    /// ShaderGraph::consts, читается нодой NamedConst).
    named_consts: BTreeMap<String, SgParamType>,
    /// Локальные let-переменные рукописного кода: имя → синтетический id.
    locals: BTreeMap<String, u64>,
    next_local: u64,
    line: usize,
}

impl BlockParse {
    fn new() -> Self {
        BlockParse {
            outs: BTreeMap::new(),
            alias: BTreeMap::new(),
            loop_shapes: BTreeMap::new(),
            nodes: Vec::new(),
            param_slots: BTreeMap::new(),
            finals: Vec::new(),
            vertex_finals: Vec::new(),
            defaults_side: BTreeMap::new(),
            fn_defs: BTreeMap::new(),
            fn_args: BTreeMap::new(),
            pending_calls: BTreeMap::new(),
            consts: BTreeMap::new(),
            named_consts: BTreeMap::new(),
            locals: BTreeMap::new(),
            next_local: 1,
            line: 0,
        }
    }

    fn err<T>(&self, text: impl Into<String>) -> Result<T, SgImportError> {
        Err(SgImportError::UnsupportedConstruct {
            line: self.line,
            text: text.into(),
        })
    }

    fn resolve(&self, n: u64, p: u32) -> (u64, u32) {
        let mut cur = (n, p);
        while let Some(&next) = self.alias.get(&cur) {
            cur = next;
        }
        cur
    }

    fn ty_of(&self, n: u64, p: u32) -> Ty {
        self.outs.get(&(n, p)).copied().unwrap_or((false, 1))
    }

    /// Ширина операнда-слота (сплат-обёртка и литерал → скаляр).
    fn slot_ty(&self, r: &Rhs) -> Ty {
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
    fn bind_slot(&self, r: &Rhs, default: &str, is_bool: bool) -> Result<PortVal, SgImportError> {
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
    fn parse_block(&mut self, kind: SgKind, block: &str) -> Result<String, SgImportError> {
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
                if parse_sg_ref(lhs).is_none() {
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
    fn parse_vertex_block(&mut self, block: &str) -> Result<(), SgImportError> {
        const VARS: [&str; 3] = ["vs_pos", "vs_nrm", "vs_tan"];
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
            let Some(idx) = VARS.iter().position(|v| *v == lhs) else {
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
        if self.vertex_finals.len() != VARS.len() {
            return Err(SgImportError::Inconsistent {
                reason: format!(
                    "vertex-финалов {} из {}",
                    self.vertex_finals.len(),
                    VARS.len()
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
    fn extract_bit_ops(&mut self, r: &mut Rhs) -> Result<(), SgImportError> {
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

    fn extract_calls(&mut self, r: &mut Rhs) -> Result<(), SgImportError> {
        self.extract_calls_inner(r, false, false)
    }

    /// `top` — верхний вызов не трогается (его строит match_let с id lhs);
    /// `wrapper` — мы внутри служебной обёртки кодогена (u32(max(…)),
    /// textureLoad-формы): математику там извлекать нельзя — формы точные.
    fn extract_calls_inner(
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
    fn resolve_locals(&self, r: &Rhs) -> Rhs {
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
    fn parse_let(&mut self, lhs: &str, rhs_src: &str) -> Result<(), SgImportError> {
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
        let rhs_raw = parse_rhs(rhs_src).map_err(|e| SgImportError::UnsupportedConstruct {
            line: self.line,
            text: format!("{rhs_src} — {e}"),
        })?;
        let mut rhs = self.resolve_locals(&rhs_raw);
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
                                        reason: format!("узел {id} уже разобран другим видом"),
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
            SgNodeKind::ParamColor { name } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots.insert(slot, SgParamValue::Color([0.0; 4]));
            }
            SgNodeKind::ParamTexture { name, .. } => {
                let slot = param_slot(name).unwrap_or(0);
                self.param_slots
                    .insert(slot, SgParamValue::Texture(String::new()));
            }
            _ => {}
        }
        if let Some(node) = self.nodes.iter_mut().find(|(nid, _, _)| *nid == id) {
            // Уже есть (второй выход той же ноды): вид обязан совпасть.
            if std::mem::discriminant(&node.1) != std::mem::discriminant(&m.kind) {
                return Err(SgImportError::Inconsistent {
                    reason: format!("узел {id} уже разобран другим видом"),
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
    fn fn_call_matched(
        &self,
        base: &str,
        args: &[Rhs],
        out_port: u32,
        field: Option<&str>,
    ) -> Result<Matched, SgImportError> {
        let def = self.fn_defs.get(base).ok_or(SgImportError::Inconsistent {
            reason: format!("функция «{base}» не найдена среди определений"),
        })?;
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
    fn parse_fn_body(&mut self, def: &FnDef) -> Result<(), SgImportError> {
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
    fn assemble_function(&mut self, def: &FnDef) -> Result<ShaderGraph, SgImportError> {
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
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        layout(&mut g);
        Ok(g)
    }

    /// Блок цикла (SG12; каналы/prev/cont — SG25). Возвращает индекс строки
    /// ПОСЛЕ закрывающих let'ов.
    fn parse_loop(&mut self, lines: &[&str], start: usize) -> Result<usize, SgImportError> {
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
            SgNodeKind::Loop {
                fold,
                accs: n,
                breakable,
            },
            in_ports,
        ));
        Ok(i)
    }

    /// Сборка графа: выход, рёбра, константные ноды, параметры, раскладка.
    fn assemble(&mut self, kind: SgKind) -> Result<ShaderGraph, SgImportError> {
        let out_kind = match kind {
            SgKind::Surface => SgNodeKind::SurfaceOutput,
            SgKind::Glass => SgNodeKind::GlassOutput,
            SgKind::Post => SgNodeKind::PostOutput,
            SgKind::Sky => SgNodeKind::SkyOutput,
            SgKind::Compute => SgNodeKind::ComputeOutput,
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
        if self.finals.len() != out_ports.len() {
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
        for (pi, p) in out_ports.iter().enumerate() {
            if let Some(expr) = self.defaults_side.get(&(output_id, p.name.to_string())) {
                out_vals[pi] = PortVal::Override(expr.clone());
            }
        }
        nodes.push((output_id, out_kind, out_vals));
        // Vertex-стадия (SG18c): apply-финалы — входы ноды VertexOutput
        // (только surface-граф; кодоген такое обещает).
        let mut vertex_out_id: Option<u64> = None;
        if !self.vertex_finals.is_empty() {
            let vout_ports = SgNodeKind::VertexOutput.inputs();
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
            for (rhs, p) in self.vertex_finals.iter().zip(&vout_ports) {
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
        let params: Vec<SgParam> = self
            .param_slots
            .iter()
            .map(|(i, default)| SgParam {
                name: format!("p{i:02}"),
                default: default.clone(),
                is_static: false,
                range: None,
            exposed: true,
                options: None,
                })
            .collect();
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
        render_state: crate::shader_graph::SgRenderState::default(),
            };
        // Имя графа — восстанавливается снаружи (из комментария блока).
        layout(&mut g);
        g.canonicalize();
        Ok(g)
    }
}

/// sg{id}_{порт} → (id, порт).
fn parse_sg_ref(s: &str) -> Option<(u64, u32)> {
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
fn parse_loop_index(s: &str) -> Option<u64> {
    let inner = s.strip_prefix("sg")?;
    let (a, b) = inner.split_once('_')?;
    if b != "i" || a.is_empty() || !a.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    a.parse().ok()
}

/// sg{id}_prev{k} — feedback-выход цикла (SG25) → (id, k).
fn parse_loop_prev(s: &str) -> Option<(u64, u32)> {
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
fn parse_loop_out(s: &str) -> Option<(u64, u32)> {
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

fn param_slot(name: &str) -> Option<usize> {
    name.strip_prefix('p')?.parse().ok()
}

fn param_name(slot: &str) -> String {
    let i: usize = slot.parse().unwrap_or(0);
    format!("p{i:02}")
}

fn raw_width(raw: &str) -> u8 {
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

fn same(a: &Rhs, b: &Rhs) -> bool {
    a.render() == b.render()
}

fn cmp_kind(op: &str) -> Option<SgCmp> {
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
fn is_poly(k: &SgNodeKind) -> bool {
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
fn unwrap_to<'a>(r: &'a Rhs, width: u8, is_bool: bool) -> &'a Rhs {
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

fn dom_of(im: &BlockParse, ops: &[&Rhs]) -> Ty {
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

fn match_let(im: &mut BlockParse, r: &Rhs) -> Result<Matched, SgImportError> {
    // false/true — any/all либо and/or с несвязанными входами: регенерация
    // любого варианта даст тот же литерал.
    if let Rhs::BoolLit(b) = r {
        // true — And/Or с несвязанными входами, false — Any/All: регенерация
        // любого варианта даст тот же литерал.
        let (kind, in_ports) = if *b {
            (SgNodeKind::And, vec![PortVal::Free, PortVal::Free])
        } else {
            (SgNodeKind::Any, vec![PortVal::Free])
        };
        return Ok(Matched {
            kind,
            in_ports,
            out_port: 0,
            out_ty: (true, 1),
        });
    }
    // Голый литерал (SG23: `let h = 0.0;` — десахаринг var/накопителей):
    // узел-константа, финальные значения_read поднимут её в цепочку.
    if let Rhs::Lit(s) = r {
        let v: f32 = s.parse().map_err(|_| SgImportError::UnsupportedConstruct {
            line: im.line,
            text: format!("неканонический литерал «{s}»"),
        })?;
        return Ok(Matched {
            kind: SgNodeKind::ConstantScalar { value: v },
            in_ports: Vec::new(),
            out_port: 0,
            out_ty: (false, 1),
        });
    }
    // Сырые атрибуты (путь парсер собирает через Comp) — входные ноды.
    if let Some(s) = flatten_raw(r) {
        let (kind, w) = match s.as_str() {
            "in.uv" => (SgNodeKind::Uv, 2),
            "in.world" => (SgNodeKind::WorldPos, 3),
            "in.normal" => (SgNodeKind::Normal, 3),
            "in.tangent" => (SgNodeKind::TangentWorld, 3),
            // Vertex-стадия (SG18c): локалы vs-функции.
            "vs_pos" => (SgNodeKind::VertexPosition, 3),
            "vs_nrm" => (SgNodeKind::VertexNormal, 3),
            "vs_tan" => (SgNodeKind::VertexTangent, 3),
            "vs_col" | "vertex_color" | "in.color" => (SgNodeKind::VertexColor, 4),
            "frame.params.x" => (SgNodeKind::Time, 1),
            // Прелюд sky-бейка: направление текселя (класс Sky).
            "sg_sky_dir" => (SgNodeKind::SkyDir, 3),
            "object.albedo.rgb" => (SgNodeKind::ObjectAlbedo, 3),
            "object.params.x" => (SgNodeKind::ObjectRoughness, 1),
            "object.params.y" => (SgNodeKind::ObjectMetalness, 1),
            "object.params.z" => (SgNodeKind::ObjectEmissive, 1),
            "frame.sun_dir.xyz" => (SgNodeKind::SunDirection, 3),
            "frame.ambient_sky.rgb" => (SgNodeKind::AmbientSky, 3),
            "frame.ambient_ground.rgb" => (SgNodeKind::AmbientGround, 3),
            "frame.camera_pos.xyz" => (SgNodeKind::CameraPos, 3),
            "frame.fog.z" => (SgNodeKind::FovTan, 1),
            "frame.misc.z" => (SgNodeKind::CameraAspect, 1),
            "frame.params.w" => (SgNodeKind::NumPointLights, 1),
            _ => {
                // Аргумент функции как источник (SG19, тело .gsf):
                // `let sg{id}_0 = wp;` — нода FunctionInput уже стоит в графе.
                if let Some((_, ty)) = im.fn_args.get(s.as_str()) {
                    let kind = SgNodeKind::FunctionInput {
                        name: s.clone(),
                        ty: ty.clone(),
                        default: String::new(),
                    };
                    return Ok(Matched {
                        kind,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: pin_ty(ty),
                    });
                }
                // Именованная константа с доступом к компоненте (SG22e):
                // «низ.x» — как у Ref-ветки: одиночный компонент → SplitVec
                // ширины типа константы (несколько компонент сливаются в одну
                // ноду по id; лишние выходы регенерации — алиасы, нормализация
                // round-trip их сбрасывает), многосимвольная маска → свизл.
                if let Some((name, mask)) = s.split_once('.') {
                    if let Some(&ty) = im.named_consts.get(name) {
                        if mask.len() == 1 {
                            if "xyzw".contains(mask) {
                                let kind = match ty.width() {
                                    2 => SgNodeKind::SplitVec2,
                                    3 => SgNodeKind::SplitVec3,
                                    _ => SgNodeKind::SplitVec4,
                                };
                                let out_port = "xyzw".find(mask).unwrap_or(0) as u32;
                                return Ok(Matched {
                                    kind,
                                    in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                                    out_port,
                                    out_ty: (false, 1),
                                });
                            }
                        } else if mask.len() <= 4 && mask.chars().all(|c| "xyzw".contains(c)) {
                            return Ok(Matched {
                                kind: SgNodeKind::Swizzle {
                                    mask: mask.to_string(),
                                },
                                in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                                out_port: 0,
                                out_ty: (false, mask.len() as u8),
                            });
                        }
                    }
                }
                return im.err(s.clone());
            }
        };
        return Ok(Matched {
            kind,
            in_ports: Vec::new(),
            out_port: 0,
            out_ty: (false, w),
        });
    }
    // Цвет солнца: (frame.sun_color.rgb * frame.sun_dir.w) — пути парсер
    // собирает как цепочки Comp, сплющиваем.
    if let Rhs::Bin(op, a, b) = r {
        if op == "*" {
            if let (Some(x), Some(y)) = (flatten_raw(a), flatten_raw(b)) {
                if x == "frame.sun_color.rgb" && y == "frame.sun_dir.w" {
                    return Ok(Matched {
                        kind: SgNodeKind::SunColor,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 3),
                    });
                }
            }
        }
    }
    // Equirect-окружение (SG26f): sg_env_sample(dir, LAYER) → запечённая
    // нода (путь в WGSL не живёт — как у BakedTexture: слой 0 даёт
    // сериализуемую SampleCubemap с пустым путём).
    if let Rhs::Call(name, args) = r {
        if name == "sg_env_sample" && args.len() == 2 {
            let dir = im.bind_slot(&args[0], "vec3f(0.0, 1.0, 0.0)", false)?;
            let Rhs::Lit(l) = &args[1] else {
                return im.err(r.render());
            };
            let layer: u32 = l.parse().map_err(|_| SgImportError::UnsupportedConstruct {
                line: 0,
                text: format!("слой окружения не литерал: {l}"),
            })?;
            let kind = if layer == 0 {
                SgNodeKind::SampleCubemap {
                    path: String::new(),
                }
            } else {
                SgNodeKind::BakedCubemap { layer }
            };
            return Ok(Matched {
                kind,
                in_ports: vec![dir],
                out_port: 0,
                out_ty: (false, 3),
            });
        }
    }
    // Голый 4-арг textureSample без свизла (SG23): локал держит rgb-выход
    // (порт 0). Чтение «.a» поверх такого локала даст naga-ошибку — канон
    // (свизл на вызове) остаётся предпочтительным.
    if let Rhs::Call(name, args) = r {
        if name == "textureSample" && args.len() == 4 {
            return texture_family(im, args, 0);
        }
    }
    // Свизлы поверх вызовов/ссылок.
    if let Rhs::Comp(e, mask) = r {
        if let Rhs::Call(name, args) = &**e {
            if name == "textureSample" && args.len() == 4 {
                let out_port = match mask.as_str() {
                    "rgb" => 0u32,
                    "a" => 1,
                    _ => return im.err(format!("свизл «{mask}» у сэмпла")),
                };
                return texture_family(im, args, out_port);
            }
            if name == "textureSampleLevel" && args.len() == 4 && mask == "rgb" {
                let uv = im.bind_slot(&args[2], "in.uv", false)?;
                let (kind, in_ports) = if args[3].render() == "0.0" {
                    (SgNodeKind::SceneColor, vec![uv])
                } else {
                    let lvl = im.bind_slot(&args[3], "0.0", false)?;
                    (SgNodeKind::SampleTextureLevel, vec![uv, lvl])
                };
                return Ok(Matched {
                    kind,
                    in_ports,
                    out_port: 0,
                    out_ty: (false, 3),
                });
            }
            // Compute-ноды (SG15b): textureLoad по пикселю с компонентой.
            if name == "textureLoad" && args.len() == 3 {
                if args[0].render() == "g_normal_rough" {
                    let out_port = match mask.as_str() {
                        "xyz" => 0u32,
                        "w" => 1,
                        _ => return im.err(format!("свизл «{mask}» у GBuffer1")),
                    };
                    let Some(pix) = pixel_arg(args) else {
                        return im.err(r.render());
                    };
                    let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
                    return Ok(Matched {
                        kind: SgNodeKind::Gbuffer1Load,
                        in_ports: vec![pix],
                        out_port,
                        out_ty: if out_port == 0 {
                            (false, 3)
                        } else {
                            (false, 1)
                        },
                    });
                }
                if args[0].render() == "g_depth_pyramid" && mask == "x" {
                    let Some(pix) = pixel_arg(args) else {
                        return im.err(r.render());
                    };
                    let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
                    let Some(level) = pyramid_level(args) else {
                        return im.err(r.render());
                    };
                    let level = im.bind_slot(&level, "0.0", false)?;
                    return Ok(Matched {
                        kind: SgNodeKind::PyramidLoad,
                        in_ports: vec![pix, level],
                        out_port: 0,
                        out_ty: (false, 1),
                    });
                }
            }
        }
        if let Rhs::Ref(n, p) = &**e {
            let (rn, rp) = im.resolve(*n, *p);
            let (_, w) = im.ty_of(rn, rp);
            let in_ports = vec![PortVal::Edge(rn, rp)];
            if mask.len() == 1 {
                let kind = match w {
                    2 => SgNodeKind::SplitVec2,
                    3 => SgNodeKind::SplitVec3,
                    _ => SgNodeKind::SplitVec4,
                };
                let out_port = "xyzw".find(mask).unwrap_or(0) as u32;
                return Ok(Matched {
                    kind,
                    in_ports,
                    out_port,
                    out_ty: (false, 1),
                });
            }
            return Ok(Matched {
                kind: SgNodeKind::Swizzle { mask: mask.clone() },
                in_ports,
                out_port: 0,
                out_ty: (false, mask.len() as u8),
            });
        }
    }
    // Глубина и её сырая загрузка.
    if let Rhs::Call(name, args) = r {
        // Линеаризация готового значения (SG15d) — не загрузка по uv.
        if name == "linear_depth" && args.len() == 1 && depth_load_uv(&args[0]).is_none() {
            let d = im.bind_slot(&args[0], "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::LinearDepth,
                in_ports: vec![d],
                out_port: 0,
                out_ty: (false, 1),
            });
        }
        if name == "linear_depth" && args.len() == 1 {
            if let Some(uv) = depth_load_uv(&args[0]) {
                let uvv = im.bind_slot(&uv, "in.uv", false)?;
                return Ok(Matched {
                    kind: SgNodeKind::SceneDepth,
                    in_ports: vec![uvv],
                    out_port: 0,
                    out_ty: (false, 1),
                });
            }
        }
        if name == "textureLoad" && args.len() == 3 {
            if let Some(uv) = depth_load_uv(r) {
                let uvv = im.bind_slot(&uv, "in.uv", false)?;
                return Ok(Matched {
                    kind: SgNodeKind::TextureLoad,
                    in_ports: vec![uvv],
                    out_port: 0,
                    out_ty: (false, 1),
                });
            }
            // Compute (SG15b): сырая глубина и вход цепочки — по пикселю.
            if args[2].render() == "0" {
                let (kind, w) = match args[0].render().as_str() {
                    "g_depth" => (SgNodeKind::DepthLoad, 1u8),
                    "chain_in" => (SgNodeKind::ChainLoad, 4),
                    _ => return im.err(r.render()),
                };
                let Some(pix) = pixel_arg(args) else {
                    return im.err(r.render());
                };
                let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
                return Ok(Matched {
                    kind,
                    in_ports: vec![pix],
                    out_port: 0,
                    out_ty: (false, w),
                });
            }
        }
        // Число уровней пирамиды (SG15b).
        if name == "f32" && args.len() == 1 {
            if let Rhs::Call(n2, a2) = &args[0] {
                if n2 == "textureNumLevels" && a2.len() == 1 && a2[0].render() == "g_depth_pyramid"
                {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureLevels,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 1),
                    });
                }
            }
        }
    }
    // Размер кадра и сборка векторов.
    if let Rhs::Ctor(name, args) = r {
        if name == "vec2f" && args.len() == 1 {
            if let Rhs::Call(c, ca) = &args[0] {
                if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "scene_color" {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureDimensions,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 2),
                    });
                }
            }
            // Размер кадра в compute (SG15b): размер с текстуры глубины.
            if let Rhs::Call(c, ca) = &args[0] {
                if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "g_depth" {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureDimensions,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 2),
                    });
                }
            }
            // Пиксель вызова (SG15b): vec2f(gid.xy).
            if flatten_raw(&args[0]).as_deref() == Some("gid.xy") {
                return Ok(Matched {
                    kind: SgNodeKind::PixelCoord,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 2),
                });
            }
            return im.err(r.render());
        }
        let (kind, names, w) = match (name.as_str(), args.len()) {
            ("vec2f", 2) => (SgNodeKind::CombineVec2, vec!["x", "y"], 2u8),
            ("vec3f", 3) => (SgNodeKind::CombineVec3, vec!["x", "y", "z"], 3),
            ("vec4f", 4) => (SgNodeKind::CombineVec4, vec!["x", "y", "z", "w"], 4),
            // Целочисленное приведение одноарг-конструктором (SG23c):
            // текст конверсии сохраняет нода Cast. Одноарг vecNf (сплат)
            // сюда не доходит — bind_slot связывает его насквозь.
            ("vec2i" | "vec2u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 2),
            ("vec3i" | "vec3u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 3),
            ("vec4i" | "vec4u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 4),
            _ => return im.err(r.render()),
        };
        let mut in_ports = Vec::new();
        for a in args {
            in_ports.push(im.bind_slot(a, "0.0", false)?);
        }
        let _ = names;
        return Ok(Matched {
            kind,
            in_ports,
            out_port: 0,
            out_ty: (false, w),
        });
    }
    // SampleNormal (точная форма).
    if let Rhs::Call(name, args) = r {
        if name == "normalize" && args.len() == 1 {
            if let Some(m) = match_sample_normal(im, &args[0])? {
                return Ok(m);
            }
        }
        if name == "select" && args.len() == 3 {
            let dom = dom_of(im, &[&args[0], &args[1]]);
            if dom.0 {
                return im.err::<Matched>("select над булевыми");
            }
            let a = im.bind_slot(unwrap_to(&args[0], dom.1, false), "0.0", false)?;
            let b = im.bind_slot(unwrap_to(&args[1], dom.1, false), "1.0", false)?;
            let cond = im.bind_slot(&args[2], "false", true)?;
            return Ok(Matched {
                kind: SgNodeKind::Select,
                in_ports: vec![a, b, cond],
                out_port: 0,
                out_ty: dom,
            });
        }
        if (name == "any" || name == "all") && args.len() == 1 {
            let (b, w) = im.slot_ty(&args[0]);
            if !b || w == 1 {
                return im.err::<Matched>(format!("{name} над скаляром"));
            }
            let x = im.bind_slot(&args[0], "false", true)?;
            return Ok(Matched {
                kind: if name == "any" {
                    SgNodeKind::Any
                } else {
                    SgNodeKind::All
                },
                in_ports: vec![x],
                out_port: 0,
                out_ty: (true, 1),
            });
        }
        // Ноды-параметры (SG8): чтение uniform-страницы. Имена не живут
        // в коде — слот → p00… (сортировка p00…p15 совпадает со слотами).
        if name == "sg_param_x" && args.len() == 1 {
            if let Rhs::Lit(slot) = &args[0] {
                return Ok(Matched {
                    kind: SgNodeKind::ParamScalar {
                        name: param_name(slot),
                    },
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 1),
                });
            }
        }
        if name == "sg_param_rgb" && args.len() == 1 {
            if let Rhs::Lit(slot) = &args[0] {
                return Ok(Matched {
                    kind: SgNodeKind::ParamColor {
                        name: param_name(slot),
                    },
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 3),
                });
            }
        }
        // Унарные полиморфные (доминирующая ширина).
        const UNARY_POLY: &[(&str, SgNodeKind)] = &[
            ("sqrt", SgNodeKind::Sqrt),
            ("exp", SgNodeKind::Exp),
            ("exp2", SgNodeKind::Exp2),
            ("log", SgNodeKind::Log),
            ("log2", SgNodeKind::Log2),
            ("inverseSqrt", SgNodeKind::InverseSqrt),
            ("sign", SgNodeKind::Sign),
            ("ceil", SgNodeKind::Ceil),
            ("round", SgNodeKind::Round),
            ("trunc", SgNodeKind::Trunc),
            ("atan", SgNodeKind::Atan),
            ("asin", SgNodeKind::Asin),
            ("acos", SgNodeKind::Acos),
            ("abs", SgNodeKind::Abs),
            ("fract", SgNodeKind::Fract),
            ("floor", SgNodeKind::Floor),
            ("sin", SgNodeKind::Sin),
            ("cos", SgNodeKind::Cos),
            ("tan", SgNodeKind::Tan),
            ("normalize", SgNodeKind::Normalize),
            ("saturate", SgNodeKind::Saturate),
            ("dpdx", SgNodeKind::Dpdx),
            ("dpdy", SgNodeKind::Dpdy),
            ("fwidth", SgNodeKind::Fwidth),
        ];
        for (n, k) in UNARY_POLY {
            if name == *n && args.len() == 1 {
                let dom = dom_of(im, &[&args[0]]);
                let x = im.bind_slot(unwrap_to(&args[0], dom.1, false), "0.0", false)?;
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports: vec![x],
                    out_port: 0,
                    out_ty: dom,
                });
            }
        }
        // Унарные типизированные.
        const UNARY_TYPED: &[(&str, SgNodeKind, Ty)] = &[
            ("length", SgNodeKind::Length, (false, 1)),
            ("sg_custom_shadow", SgNodeKind::ShadowAtten, (false, 1)),
            ("hash12", SgNodeKind::Hash12, (false, 1)),
            ("oct_decode", SgNodeKind::OctDecode, (false, 3)),
            ("oct_normal_world", SgNodeKind::OctNormalWorld, (false, 3)),
            ("tonemap_aces", SgNodeKind::AcesTonemap, (false, 3)),
            ("apply_grade", SgNodeKind::Grade, (false, 3)),
            ("project_to_uv", SgNodeKind::ProjectToUv, (false, 2)),
        ];
        for (n, k, ty) in UNARY_TYPED {
            if name == *n && args.len() == 1 {
                let port = k.inputs()[0].clone();
                let x = im.bind_slot(
                    unwrap_to(&args[0], port.ty.width() as u8, false),
                    &port.default,
                    false,
                )?;
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports: vec![x],
                    out_port: 0,
                    out_ty: *ty,
                });
            }
        }
        // Бинарные/тернарные — по собственным таблицам портов.
        const NARY: &[(&str, SgNodeKind)] = &[
            ("min", SgNodeKind::Min),
            ("max", SgNodeKind::Max),
            ("pow", SgNodeKind::Power),
            ("step", SgNodeKind::Step),
            ("dot", SgNodeKind::Dot),
            ("distance", SgNodeKind::Distance),
            ("atan2", SgNodeKind::Atan2),
            ("cross", SgNodeKind::Cross),
            ("reflect", SgNodeKind::Reflect),
            ("edge_fade", SgNodeKind::EdgeFade),
            ("point_light_falloff", SgNodeKind::PointLightFalloff),
            ("world_pos", SgNodeKind::WorldFromDepth),
            ("view_pos", SgNodeKind::ViewFromDepth),
            ("sky_radiance", SgNodeKind::SkyRadiance),
            ("fresnel_schlick", SgNodeKind::FresnelSchlickVec),
            ("apply_vignette", SgNodeKind::Vignette),
            ("mix", SgNodeKind::Lerp),
            ("smoothstep", SgNodeKind::SmoothStep),
            ("clamp", SgNodeKind::Clamp),
        ];
        for (n, k) in NARY {
            if name == *n && args.len() == k.inputs().len() {
                let poly = is_poly(k);
                let dom = dom_of(im, &args.iter().collect::<Vec<_>>());
                let mut in_ports = Vec::new();
                for (a, p) in args.iter().zip(k.inputs()) {
                    let bound = if poly && !p.ty.is_bool() {
                        im.bind_slot(unwrap_to(a, dom.1, false), &p.default, false)?
                    } else {
                        im.bind_slot(a, &p.default, p.ty.is_bool())?
                    };
                    in_ports.push(bound);
                }
                let out_ty = if poly {
                    if matches!(
                        k,
                        SgNodeKind::Dot | SgNodeKind::Distance | SgNodeKind::Length
                    ) {
                        (false, 1)
                    } else {
                        dom
                    }
                } else {
                    fixed_out(k)
                };
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports,
                    out_port: 0,
                    out_ty,
                });
            }
        }
        // Точечный огонь — плоское имя из special-case парсера; три строки
        // с одним id мержатся в parse_let.
        if args.len() == 1 {
            if let Some((port, out_ty)) = match name.as_str() {
                "pl_pos" => Some((0u32, (false, 3u8))),
                "pl_radius" => Some((1, (false, 1))),
                "pl_color" => Some((2, (false, 3))),
                _ => None,
            } {
                let idx = im.bind_slot(&args[0], "0.0", false)?;
                return Ok(Matched {
                    kind: SgNodeKind::PointLightByIndex,
                    in_ports: vec![idx],
                    out_port: port,
                    out_ty,
                });
            }
        }
        // Вызов функции (SG19): единственный выход — сразу let sg{id}_0.
        if let Some(base) = name.strip_prefix("sg_fn_") {
            return im.fn_call_matched(base, &args, 0, None);
        }
        // Слой материала (SG19c): let X = i32(object.info.w + 0.5);
        if name == "i32"
            && args.len() == 1
            && args[0].render().replace(' ', "") == "(object.info.w+0.5)"
        {
            return Ok(Matched {
                kind: SgNodeKind::MaterialLayer,
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 1),
            });
        }
        // Вызов функции рукописного шейдера (SG19c): имя без префикса —
        // поиск в определениях исходника (triplanar(…) и т.п.).
        if im.fn_defs.contains_key(name) {
            return im.fn_call_matched(name, &args, 0, None);
        }
        return im.err(r.render());
    }
    // Биномы: 1−x, mod, Френель, Remap, сравнения, логика, арифметика.
    if let Rhs::Bin(op, a, b) = r {
        if op == "-" && a.render() == "1.0" {
            let x = im.bind_slot(b, "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::OneMinus,
                in_ports: vec![x],
                out_port: 0,
                out_ty: im.slot_ty(b),
            });
        }
        if op == "-" {
            if let Rhs::Bin(op2, bb, f) = &**b {
                if op2 == "*" {
                    if let Rhs::Call(fname, fa) = &**f {
                        if fname == "floor" && fa.len() == 1 {
                            if let Rhs::Bin(op3, aa, ab) = &fa[0] {
                                if op3 == "/" && same(a, aa) && same(bb, ab) {
                                    let dom = dom_of(im, &[a, bb]);
                                    let pa =
                                        im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
                                    let pb =
                                        im.bind_slot(unwrap_to(bb, dom.1, false), "1.0", false)?;
                                    return Ok(Matched {
                                        kind: SgNodeKind::Mod,
                                        in_ports: vec![pa, pb],
                                        out_port: 0,
                                        out_ty: dom,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        if op == "+" {
            if let Some(m) = match_fresnel(im, a, b)? {
                return Ok(m);
            }
        }
        if let Some(m) = match_remap(im, r)? {
            return Ok(m);
        }
        if let Some(c) = cmp_kind(op) {
            let dom = dom_of(im, &[a, b]);
            if dom.0 {
                return im.err::<Matched>("сравнение булевых");
            }
            let pa = im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
            let pb = im.bind_slot(unwrap_to(b, dom.1, false), "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::Compare { op: c },
                in_ports: vec![pa, pb],
                out_port: 0,
                out_ty: (true, dom.1),
            });
        }
        if op == "&&" || op == "||" {
            let dom = dom_of(im, &[a, b]);
            if !dom.0 {
                return im.err::<Matched>(format!("«{op}» над не-булевыми"));
            }
            let pa = im.bind_slot(unwrap_to(a, dom.1, true), "true", true)?;
            let pb = im.bind_slot(unwrap_to(b, dom.1, true), "true", true)?;
            return Ok(Matched {
                kind: if op == "&&" {
                    SgNodeKind::And
                } else {
                    SgNodeKind::Or
                },
                in_ports: vec![pa, pb],
                out_port: 0,
                out_ty: dom,
            });
        }
        let kind = match op.as_str() {
            "+" => SgNodeKind::Add,
            "-" => SgNodeKind::Subtract,
            "*" => SgNodeKind::Multiply,
            "/" => SgNodeKind::Divide,
            "%" => SgNodeKind::Rem,
            "&" => SgNodeKind::BitAnd,
            "|" => SgNodeKind::BitOr,
            "^" => SgNodeKind::BitXor,
            "<<" => SgNodeKind::ShiftLeft,
            ">>" => SgNodeKind::ShiftRight,
            _ => return im.err(r.render()),
        };
        let dom = dom_of(im, &[a, b]);
        let pa = im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
        let pb = im.bind_slot(unwrap_to(b, dom.1, false), "0.0", false)?;
        return Ok(Matched {
            kind,
            in_ports: vec![pa, pb],
            out_port: 0,
            out_ty: dom,
        });
    }
    if let Rhs::Not(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "false", true)?;
        return Ok(Matched {
            kind: SgNodeKind::Not,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        });
    }
    // Битовое отрицание (SG23c): ~x — как Not, но с числовым дефолтом.
    if let Rhs::BNot(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "0.0", false)?;
        return Ok(Matched {
            kind: SgNodeKind::BitwiseNot,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        });
    }
    im.err(r.render())
}

/// SampleNormal: normalize(pow(sample.rgb, vec3f(0.4545…)) * 2.0 − vec3f(1.0)).
fn match_sample_normal(im: &mut BlockParse, arg: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op, a, b) = arg else {
        return Ok(None);
    };
    if op != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, c, d) = &**b else {
        return Ok(None);
    };
    if op2 != "-" || c.render() != "2.0" || d.render() != "vec3f(1.0)" {
        return Ok(None);
    }
    let Rhs::Call(p, pa) = &**a else {
        return Ok(None);
    };
    if p != "pow" || pa.len() != 2 || pa[1].render() != "vec3f(0.4545454545454545)" {
        return Ok(None);
    }
    let Rhs::Comp(s, m) = &pa[0] else {
        return Ok(None);
    };
    if m != "rgb" {
        return Ok(None);
    }
    let Rhs::Call(ts, ta) = &**s else {
        return Ok(None);
    };
    if ts != "textureSample" || ta.len() != 4 {
        return Ok(None);
    }
    let uv = im.bind_slot(&ta[2], "in.uv", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::SampleNormal,
        in_ports: vec![uv],
        out_port: 0,
        out_ty: (false, 3),
    }))
}

/// Френель: (f0 + (1.0 − f0) · pow(1.0 − saturate(cos), 5.0|vecNf(5.0)));
/// ширина фиксируется обёрткой пятёрки. None — не френель (обычный Add).
fn match_fresnel(im: &mut BlockParse, a: &Rhs, b: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op, m1, m2) = b else {
        return Ok(None);
    };
    if op != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, one, f0b) = &**m1 else {
        return Ok(None);
    };
    if op2 != "-" || one.render() != "1.0" || !same(a, f0b) {
        return Ok(None);
    }
    let Rhs::Call(pw, pargs) = &**m2 else {
        return Ok(None);
    };
    if pw != "pow" || pargs.len() != 2 {
        return Ok(None);
    }
    let Rhs::Bin(op3, one2, sat) = &pargs[0] else {
        return Ok(None);
    };
    if op3 != "-" || one2.render() != "1.0" {
        return Ok(None);
    }
    if one2.render() != "1.0" {
        return Ok(None);
    }
    let Rhs::Call(sname, sargs) = &**sat else {
        return Ok(None);
    };
    if sname != "saturate" || sargs.len() != 1 {
        return Ok(None);
    }
    let dom_w: u8 = match &pargs[1] {
        Rhs::Lit(s) if s == "5.0" => 1,
        Rhs::Ctor(cname, ca)
            if ca.len() == 1 && ca[0].render() == "5.0" && cname.starts_with("vec") =>
        {
            cname
                .trim_start_matches("vec")
                .trim_end_matches('f')
                .parse()
                .unwrap_or(1)
        }
        _ => return Ok(None),
    };
    let cos = im.bind_slot(unwrap_to(&sargs[0], dom_w, false), "1.0", false)?;
    let f0 = im.bind_slot(unwrap_to(a, dom_w, false), "0.04", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::Fresnel,
        in_ports: vec![cos, f0],
        out_port: 0,
        out_ty: (false, dom_w),
    }))
}

/// Remap: ((x − in_min) / max(in_max − in_min, 1e-5)) · (out_max − out_min) + out_min
fn match_remap(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op0, add_a, add_b) = r else {
        return Ok(None);
    };
    if op0 != "+" {
        return Ok(None);
    }
    let Rhs::Bin(op1, mul_a, mul_b) = &**add_a else {
        return Ok(None);
    };
    if op1 != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, div_a, div_b) = &**mul_a else {
        return Ok(None);
    };
    if op2 != "/" {
        return Ok(None);
    }
    let Rhs::Bin(op3, x, in_min) = &**div_a else {
        return Ok(None);
    };
    if op3 != "-" {
        return Ok(None);
    }
    let Rhs::Call(mx, margs) = &**div_b else {
        return Ok(None);
    };
    if mx != "max" || margs.len() != 2 || margs[1].render() != "1e-5" {
        return Ok(None);
    }
    let Rhs::Bin(op4, in_max, in_min2) = &margs[0] else {
        return Ok(None);
    };
    if op4 != "-" || !same(in_min, in_min2) {
        return Ok(None);
    }
    let Rhs::Bin(op5, out_max, out_min) = &**mul_b else {
        return Ok(None);
    };
    if op5 != "-" {
        return Ok(None);
    }
    if !same(add_b, out_min) {
        return Ok(None);
    }
    let dom = dom_of(im, &[x, in_min, in_max, out_max, out_min]);
    let px = im.bind_slot(unwrap_to(x, dom.1, false), "0.0", false)?;
    let pimin = im.bind_slot(unwrap_to(in_min, dom.1, false), "0.0", false)?;
    let pimax = im.bind_slot(unwrap_to(in_max, dom.1, false), "1.0", false)?;
    let pomax = im.bind_slot(unwrap_to(out_max, dom.1, false), "1.0", false)?;
    let pomin = im.bind_slot(unwrap_to(out_min, dom.1, false), "0.0", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::Remap,
        in_ports: vec![px, pimin, pimax, pomax, pomin],
        out_port: 0,
        out_ty: dom,
    }))
}

/// textureSample(material_tex, {sampler}, U, СЛОЙ) — вид по аргументу слоя.
fn texture_family(
    im: &mut BlockParse,
    args: &[Rhs],
    out_port: u32,
) -> Result<Matched, SgImportError> {
    let uv = im.bind_slot(&args[2], "in.uv", false)?;
    let layer = &args[3];
    let kind = if layer.render() == "i32((object.info.w + 0.5))" {
        SgNodeKind::SampleTexture
    } else if let Rhs::Call(n, a) = layer {
        // i32(sg_params.data[i].x + 0.5) — текстурный параметр.
        if n == "i32" && a.len() == 1 {
            if let Rhs::Bin(op, p, half) = &a[0] {
                if op == "+" && half.render() == "0.5" {
                    if let Rhs::Call(pn, pa) = &**p {
                        if pn == "sg_param_x" && pa.len() == 1 {
                            if let Rhs::Lit(slot) = &pa[0] {
                                let kind = SgNodeKind::ParamTexture {
                                    name: param_name(slot),
                                    // Флаг clamp из сгенерированного WGSL не
                                    // восстанавливается (SG26e) — дефолт.
                                    clamp: false,
                                };
                                return Ok(Matched {
                                    kind,
                                    in_ports: vec![uv],
                                    out_port,
                                    out_ty: if out_port == 0 {
                                        (false, 3)
                                    } else {
                                        (false, 1)
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }
        return im.err(layer.render());
    } else if matches!(layer, Rhs::Raw(_)) || matches!(layer, Rhs::Ref(..)) {
        let bound = im.bind_slot(layer, "0", false)?;
        return Ok(Matched {
            kind: SgNodeKind::SampleTextureLayer,
            in_ports: vec![uv, bound],
            out_port,
            out_ty: if out_port == 0 {
                (false, 3)
            } else {
                (false, 1)
            },
        });
    } else if let Rhs::Lit(l) = layer {
        let layer_num: u32 = l.parse().unwrap_or(0);
        if layer_num == 0 {
            // Незапечённая ConstantTexture (белый слой 0) и BakedTexture{0}
            // дают один и тот же код — восстанавливаем сериализуемую.
            SgNodeKind::ConstantTexture {
                path: String::new(),
                clamp: false,
            }
        } else {
            SgNodeKind::BakedTexture {
                layer: layer_num,
                clamp: false,
            }
        }
    } else {
        return im.err(layer.render());
    };
    Ok(Matched {
        kind,
        in_ports: vec![uv],
        out_port,
        out_ty: if out_port == 0 {
            (false, 3)
        } else {
            (false, 1)
        },
    })
}

/// vec2i(X) внутри compute-textureLoad (SG15b): X или None.
fn pixel_arg(load_args: &[Rhs]) -> Option<&Rhs> {
    let Rhs::Ctor(ct, ca) = &load_args[1] else {
        return None;
    };
    (ct == "vec2i" && ca.len() == 1).then(|| &ca[0])
}

/// Уровень мипа из textureLoad(g_depth_pyramid, vec2i(P), u32(max(L, 0.0))).
fn pyramid_level(load_args: &[Rhs]) -> Option<Rhs> {
    let Rhs::Call(n, a) = &load_args[2] else {
        return None;
    };
    if n != "u32" || a.len() != 1 {
        return None;
    }
    let Rhs::Call(n2, a2) = &a[0] else {
        return None;
    };
    if n2 != "max" || a2.len() != 2 || a2[1].render() != "0.0" {
        return None;
    }
    Some(a2[0].clone())
}

/// textureLoad(g_depth, vec2i(U · vec2f(textureDimensions(g_depth))), 0) → U.
fn depth_load_uv(r: &Rhs) -> Option<Rhs> {
    let Rhs::Call(n, load) = r else { return None };
    let load = match (n.as_str(), load.len()) {
        ("textureLoad", 3) => load,
        ("linear_depth", 1) => match &load[0] {
            Rhs::Call(n2, a2) if n2 == "textureLoad" && a2.len() == 3 => a2,
            _ => return None,
        },
        _ => return None,
    };
    let Rhs::Ctor(ct, ca) = &load[1] else {
        return None;
    };
    if ct != "vec2i" || ca.len() != 1 {
        return None;
    }
    let Rhs::Bin(mop, uv, dims) = &ca[0] else {
        return None;
    };
    if mop != "*" {
        return None;
    }
    let Rhs::Ctor(dt, da) = &**dims else {
        return None;
    };
    if dt != "vec2f" || da.len() != 1 || da[0].render() != "textureDimensions(g_depth)" {
        return None;
    }
    if load[2].render() != "0" {
        return None;
    }
    Some((**uv).clone())
}

fn fixed_out(k: &SgNodeKind) -> Ty {
    match k {
        SgNodeKind::Cross | SgNodeKind::Reflect => (false, 3),
        SgNodeKind::WorldFromDepth
        | SgNodeKind::ViewFromDepth
        | SgNodeKind::SkyRadiance
        | SgNodeKind::FresnelSchlickVec
        | SgNodeKind::Vignette => (false, 3),
        _ => (false, 1),
    }
}

// ─── Верификация ─────────────────────────────────────────────────────────

/// Строка-алиас свёрнутого StaticSwitch: `let sgA_0 = sgB_C;`.
fn is_alias_line(l: &str) -> bool {
    let Some(rest) = l.trim().strip_prefix("let ") else {
        return false;
    };
    let Some((lhs, rhs)) = rest.split_once(" = ") else {
        return false;
    };
    let Some(rhs) = rhs.strip_suffix(';') else {
        return false;
    };
    parse_sg_ref(lhs).is_some() && parse_sg_ref(rhs).is_some()
}

fn normalize(s: &str) -> String {
    s.lines()
        .filter(|l| !is_alias_line(l))
        // Sidecar дефолтов пинов: у экспорта и регенерации он одинаков;
        // протухшие строки (узел удалён руками) не должны ронять импорт.
        .filter(|l| !l.trim_start().starts_with("// graphon-default:"))
        // Шапки графов и функций (SG19): имя/путь не структурны — при
        // импорте путь вызова «fn:имя» отличается от реального .gsf.
        .map(|l| {
            let t = l.trim_start();
            if t.starts_with("// Шейдер-граф")
                || t.starts_with("// Функция ")
                || t.starts_with("// Тело функции")
            {
                "// SG"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn verify(
    kind: SgKind,
    g: &ShaderGraph,
    src: &str,
    fns: &dyn shader_graph::SgFnSource,
) -> Result<(), SgImportError> {
    let (tpl, _) = shader_graph::template_for(kind)
        .map_err(|reason| SgImportError::Inconsistent { reason })?;
    // Регенерация экспортным путём (SG17a): импорт работает с кодом
    // «Экспорт в .wgsl», где константы-слоты инлайнятся литералами.
    let regenerated = shader_graph::fragment_source_export(tpl, g, fns).map_err(|e| {
        SgImportError::Inconsistent {
            reason: format!("регенерация: {e}"),
        }
    })?;
    // Строки сверяются КАК МНОЖЕСТВО: порядок эмиссии задаётся Кана по id,
    // а константные ноды (инлайнятся без let) в коде ids не оставляют —
    // их восстановленные id сдвигают порядок, не содержимое.
    let mut a: Vec<String> = normalize(src).lines().map(str::to_string).collect();
    let mut b: Vec<String> = normalize(&regenerated)
        .lines()
        .map(str::to_string)
        .collect();
    a.sort();
    b.sort();
    if a != b {
        let pairs: Vec<String> = (0..3)
            .filter_map(|i| {
                let (x, y) = (a.get(i), b.get(i));
                match (x, y) {
                    (Some(x), Some(y)) if x != y => Some(format!("«{x}» ↔ «{y}»")),
                    (Some(x), None) => Some(format!("лишняя в src: «{x}»")),
                    (None, Some(y)) => Some(format!("нет в src: «{y}»")),
                    _ => None,
                }
            })
            .collect();
        let diff = if pairs.is_empty() {
            format!("строк: {} ↔ {}", a.len(), b.len())
        } else {
            pairs.join(" | ")
        };
        return Err(SgImportError::Inconsistent { reason: diff });
    }
    Ok(())
}

// ─── Авто-раскладка ──────────────────────────────────────────────────────

/// Слои по длиннейшему пути от источников: x = глубина, y = порядок в слое.
pub fn shader_graph_layout(g: &mut ShaderGraph) {
    layout(g)
}

/// Слои по длиннейшему пути от источников: x = глубина, y = порядок в слое.
fn layout(g: &mut ShaderGraph) {
    let mut incoming: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    for e in &g.edges {
        if e.from_node != e.to_node {
            incoming.entry(e.to_node).or_default().push(e.from_node);
        }
    }
    fn depth_of(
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

// ─── Рукописные .wgsl (SG19c): скелет SG16 → граф ────────────────────────

/// Импорт рукописного шейдера по контракту SG16 (эталон — starter_surface):
/// байнды/структуры каноничны, вершина — тонкая обёртка над хелпером без
/// деформаций, фрагмент — стейтменты в словарь нод, хвост GBufferOut —
/// канонический (меняются только выражения). Тела пользовательских fn
/// → графы .gsf (вызовы ищутся/создаются прикладным слоем).
/// Непредставимое — [`SgImportError::UnsupportedConstruct`] с текстом.
pub fn handwritten_to_graph(
    src: &str,
    name: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), SgImportError> {
    let full = src.replace("\r\n", "\n");
    let lines: Vec<&str> = full.lines().collect();
    let mut consts: BTreeMap<String, f32> = BTreeMap::new();
    // Именованные константы не-f32 (SG23b): vec2f/vec3f/int/bool — едут в
    // ShaderGraph::consts, чтения — нодами NamedConst.
    let mut named_consts: BTreeMap<String, SgConst> = BTreeMap::new();
    let mut defs: Vec<FnDef> = Vec::new();
    let mut fs_body: Option<(usize, Vec<String>)> = None; // (строка 1-based, стейтменты)
    let mut vertex_helper_seen = false;
    let mut i = 0usize;
    while i < lines.len() {
        let t = lines[i].trim_start();
        self_line(&lines, i)?;
        if t.is_empty() || t.starts_with("//") || t.starts_with("#import") {
            i += 1;
            continue;
        }
        // Тело фрагмента — раньше общего «fn » (это тоже fn).
        if t.starts_with("fn fs_gbuffer") || t.starts_with("fn fs_post") {
            let (_, body) = collect_block_body(&lines, i);
            fs_body = Some((i + 1, body));
            i = skip_block(&lines, i, "{", "}");
            continue;
        }
        // Константы: const NAME = float; — инлайн-скаляр (как раньше,
        // SG19c); vec2f/vec3f/int/bool — именованная константа графа (SG23b).
        if let Some(rest) = t.strip_prefix("const ") {
            let Some((n, v)) = rest.strip_suffix(';').and_then(|r| r.split_once(" = ")) else {
                return line_err(&lines, i, t);
            };
            let name = n.trim().to_string();
            if let Ok(val) = v.trim().parse::<f32>() {
                consts.insert(name, val);
                i += 1;
                continue;
            }
            match parse_named_const(&name, v.trim()) {
                Some(c) => {
                    named_consts.insert(name, c);
                    i += 1;
                    continue;
                }
                None => {
                    return Err(SgImportError::UnsupportedConstruct {
                        line: i + 1,
                        text: format!("константа «{t}» — не float/vec2f/vec3f/int/bool-литерал"),
                    });
                }
            }
        }
        // Структуры и байнды — канонический договор, до содержимого не смотрим.
        if t.starts_with("struct ") {
            i = skip_block(&lines, i, "{", "};");
            continue;
        }
        if t.starts_with("@group") {
            i += 1;
            continue;
        }
        // Вершинные входы/выходы функций шаблона.
        if t.starts_with("fn skin_matrix") {
            i = skip_block(&lines, i, "{", "}");
            continue;
        }
        if t.starts_with("@vertex") {
            // @vertex / fn vs_*: тонкая обёртка над хелпером.
            i += 1;
            continue;
        }
        if t.starts_with("fn vs_mesh") {
            check_vs_wrapper(&lines, i)?;
            i = skip_block(&lines, i, "{", "}");
            continue;
        }
        // Вершинный хелпер (принимает VsIn/VsInSkin, возвращает VsOutGBuffer)
        // — каноническое тело без деформаций.
        if t.starts_with("fn ") {
            let paren = t.find('(').unwrap_or(0);
            let arrow = t.find(") -> ");
            let is_vertex_helper = arrow
                .map(|a| t[a + 5..].trim().starts_with("VsOutGBuffer"))
                .unwrap_or(false)
                && t[paren..].contains("in: VsIn");
            if is_vertex_helper {
                // Канон SG18c (смещения вершин нодами) — необязателен
                // (SG23): рукописная вершинная логика (волны, процедурная
                // деформация) остаётся рукописной, импортируется только
                // фрагментный материал. Не-канон — пропуск, не отказ.
                vertex_helper_seen = true;
                i = skip_block(&lines, i, "{", "}");
                continue;
            }
            // Пользовательская функция → FnDef (тело без return'ов).
            let def = parse_handwritten_fn(&lines, i)?;
            i = def.1;
            defs.push(def.0);
            continue;
        }
        if t.starts_with("@fragment") {
            i += 1;
            continue;
        }
        return line_err(&lines, i, t);
    }
    let Some((fs_line, body)) = fs_body else {
        return Err(SgImportError::UnsupportedConstruct {
            line: lines.len(),
            text: "не найден fs_gbuffer — файл не по контракту SG16".into(),
        });
    };
    if !vertex_helper_seen {
        return Err(SgImportError::UnsupportedConstruct {
            line: lines.len(),
            text: "не найден вершинный хелпер (fn …(in: VsIn…) -> VsOutGBuffer)".into(),
        });
    }
    // Определения функций — общий словарь (вложенные вызовы резолвятся).
    let defs_map: BTreeMap<String, FnDef> =
        defs.iter().map(|d| (d.name.clone(), d.clone())).collect();

    // Фрагмент: let'ы → ноды; хвост GBufferOut → финалы выхода.
    let mut bp = BlockParse::new();
    bp.consts = consts.clone();
    bp.named_consts = named_consts
        .iter()
        .map(|(n, c)| (n.clone(), c.value.ty()))
        .collect();
    for (n, d) in &defs_map {
        bp.fn_defs.insert(n.clone(), d.clone());
    }
    let finals = parse_fs_body(&mut bp, fs_line, &body)?;
    let mut g = bp.assemble_handwritten(&finals)?;
    g.name = name.to_string();
    // Именованные константы — в модель (SG23b): кодоген сверяет имена
    // NamedConst с этой таблицей и объявляет их шапкой модуля.
    g.consts = named_consts.into_values().collect();
    layout(&mut g);
    // Тела функций (порядок исходника).
    let fn_graphs = defs
        .iter()
        .map(|d| fn_body_to_graph(d, &consts, &defs_map))
        .collect::<Result<Vec<_>, _>>()?;
    for fg in &fn_graphs {
        // Имя графа-функции = имя fn (санитизация — на кодогене).
        if fg.nodes.is_empty() {
            return Err(SgImportError::Inconsistent {
                reason: format!("функция «{}»: пустое тело", fg.name),
            });
        }
    }
    Ok((g, fn_graphs))
}

fn self_line(_lines: &[&str], _i: usize) -> Result<(), SgImportError> {
    Ok(())
}

/// Идентификатор WGSL (для lhs присваиваний, SG23) — Unicode-буквы.
fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Стейтмент тела функции → let-форма (SG23): `var x = e`, `x = e` и
/// составные `x op= e` → `let x = …`. Циклы/ветвления сюда не доходят
/// (отсеяны выше); неизвестная форма возвращается как есть — её отвергнет
/// парсер тела с внятной ошибкой.
fn desugar_fn_statement(lt: &str) -> String {
    let s = lt.strip_suffix(';').unwrap_or(lt).trim();
    if let Some(rest) = s.strip_prefix("var ") {
        return format!("let {rest};");
    }
    for op in ["+=", "-=", "*=", "/=", "%="] {
        if let Some((lhs, rhs)) = s.split_once(op) {
            let lhs = lhs.trim();
            if is_ident(lhs) {
                return format!("let {lhs} = {lhs} {} ({rhs});", &op[..op.len() - 1]);
            }
        }
    }
    if let Some((lhs, _)) = s.split_once(" = ") {
        if is_ident(lhs.trim()) {
            return format!("let {s};");
        }
    }
    // Неузнанная форма — как есть (с исходным «;»), отвергнет парсер тела.
    lt.to_string()
}

/// Именованная константа не-f32 (SG23b): `vec2f(a, b)`, `vec3f(a, b, c)`,
/// целочисленный или булев литерал → SgConst. None — форма не узнана.
fn parse_named_const(name: &str, v: &str) -> Option<SgConst> {
    let value = if let Some(inner) = v.strip_prefix("vec2f(").and_then(|s| s.strip_suffix(')')) {
        let mut c = [0.0f32; 2];
        for (i, part) in inner.split(',').enumerate() {
            c[i] = part.trim().parse().ok()?;
        }
        SgParamValue::Vec2(c)
    } else if let Some(inner) = v.strip_prefix("vec3f(").and_then(|s| s.strip_suffix(')')) {
        let mut c = [0.0f32; 3];
        for (i, part) in inner.split(',').enumerate() {
            c[i] = part.trim().parse().ok()?;
        }
        SgParamValue::Vec3(c)
    } else if let Ok(b) = v.trim().parse::<bool>() {
        SgParamValue::Bool(b)
    } else if let Ok(x) = v.trim().parse::<i32>() {
        SgParamValue::Int(crate::shader_graph::SgInt(x))
    } else {
        return None;
    };
    Some(SgConst {
        name: name.to_string(),
        ty: value.ty(),
        value,
    })
}

fn line_err(
    lines: &[&str],
    i: usize,
    t: &str,
) -> Result<(ShaderGraph, Vec<ShaderGraph>), SgImportError> {
    let _ = lines;
    Err(SgImportError::UnsupportedConstruct {
        line: i + 1,
        text: format!("рукописный импорт: «{t}»"),
    })
}

/// Шапка констант графа (SG22e/i) в сгенерированном коде: строки
/// `const ИМЯ: ty = литерал;` / `enable f16;` / пустые в самом начале
/// файла. strip_template шапку срезает, но декларации (g.consts) и таблица
/// чтений NamedConst восстанавливаться обязаны. Разбор строго по формату
/// [`SgConst::wgsl_decl`]; первой же строкой не из шапки — конец.
fn parse_header_consts(src: &str) -> Result<Vec<SgConst>, SgImportError> {
    let mut out = Vec::new();
    for (i, line) in src.lines().enumerate() {
        let t = line.trim_start();
        if t.is_empty() || t.starts_with("enable ") {
            continue;
        }
        let Some(rest) = t.strip_prefix("const ") else {
            break;
        };
        let bad = || SgImportError::UnsupportedConstruct {
            line: i + 1,
            text: t.to_string(),
        };
        let rest = rest.strip_suffix(';').ok_or_else(bad)?;
        let (head, expr) = rest.split_once(" = ").ok_or_else(bad)?;
        let (name, ty_s) = head.split_once(':').ok_or_else(bad)?;
        let ty = sg_param_type_of_wgsl(ty_s.trim()).ok_or_else(bad)?;
        let value = parse_const_value(ty, expr.trim()).ok_or_else(bad)?;
        out.push(SgConst {
            name: name.trim().to_string(),
            ty,
            value,
        });
    }
    Ok(out)
}

/// WGSL-имя типа → SgParamType (обратная пара к [`SgConst::wgsl_ty`]).
fn sg_param_type_of_wgsl(s: &str) -> Option<SgParamType> {
    use SgParamType as T;
    Some(match s {
        "f32" => T::Scalar,
        "i32" => T::Int,
        "u32" => T::U32,
        "f16" => T::F16,
        "bool" => T::Bool,
        "vec2f" => T::Vec2,
        "vec3f" => T::Vec3,
        "vec4f" => T::Color,
        "vec2i" => T::IVec2,
        "vec3i" => T::IVec3,
        "vec4i" => T::IVec4,
        "vec2u" => T::UVec2,
        "vec3u" => T::UVec3,
        "vec4u" => T::UVec4,
        "vec2h" => T::HVec2,
        "vec3h" => T::HVec3,
        "vec4h" => T::HVec4,
        "vec2<bool>" => T::BVec2,
        "vec3<bool>" => T::BVec3,
        "vec4<bool>" => T::BVec4,
        _ => return None,
    })
}

/// Литерал-инициализатор по объявленному типу (форматы — fmt_comp): базы с
/// суффиксами (u/h), bool true/false, векторы — ctor имени типа. Значение
/// хранит компоненты в базе старого образца той же ширины (SG22i).
fn parse_const_value(ty: SgParamType, expr: &str) -> Option<SgParamValue> {
    use SgParamType as T;
    let width = ty.width();
    if width == 1 {
        return Some(match ty {
            T::Int => SgParamValue::Int(crate::shader_graph::SgInt(expr.parse().ok()?)),
            T::U32 => SgParamValue::Scalar(
                expr.strip_suffix('u')?.parse::<i32>().ok()?.max(0) as f32,
            ),
            T::F16 => SgParamValue::Scalar(expr.strip_suffix('h')?.parse().ok()?),
            T::Bool => SgParamValue::Bool(expr.parse().ok()?),
            _ => SgParamValue::Scalar(expr.parse().ok()?),
        });
    }
    let inner = expr
        .strip_prefix(ty.wgsl_ty())?
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let parts: Vec<&str> = inner.split(',').collect();
    if parts.len() != width {
        return None;
    }
    let mut c = [0.0f32; 4];
    for (i, p) in parts.iter().enumerate() {
        c[i] = parse_const_comp(ty, p.trim())?;
    }
    Some(match width {
        2 => SgParamValue::Vec2([c[0], c[1]]),
        3 => SgParamValue::Vec3([c[0], c[1], c[2]]),
        _ => SgParamValue::Color(c),
    })
}

fn parse_const_comp(ty: SgParamType, s: &str) -> Option<f32> {
    use SgParamType as T;
    match ty {
        T::IVec2 | T::IVec3 | T::IVec4 => s.parse::<i32>().ok().map(|v| v as f32),
        T::UVec2 | T::UVec3 | T::UVec4 => s
            .strip_suffix('u')?
            .parse::<i32>()
            .ok()
            .map(|v| (v as f32).max(0.0)),
        T::HVec2 | T::HVec3 | T::HVec4 => s.strip_suffix('h')?.parse().ok(),
        T::BVec2 | T::BVec3 | T::BVec4 => match s {
            "true" => Some(1.0),
            "false" => Some(0.0),
            _ => None,
        },
        _ => s.parse().ok(),
    }
}

/// Смещение строки за блок, открывающийся `open` и заканчивающийся `close`
/// (оба — в первых непробельных символах строки).
fn skip_block(lines: &[&str], start: usize, open: &str, close: &str) -> usize {
    let mut depth = 0usize;
    let mut started = false;
    let mut i = start;
    while i < lines.len() {
        let t = lines[i].trim_end();
        if t.contains(open) {
            started = true;
        }
        depth += t.matches(open).count();
        depth = depth.saturating_sub(t.matches(close).count());
        if started && depth == 0 {
            return i + 1;
        }
        i += 1;
    }
    i
}

/// Стейтменты тела блока (без скобок), с номером первой строки.
fn collect_block_body(lines: &[&str], start: usize) -> (usize, Vec<String>) {
    let mut body = Vec::new();
    let mut i = start;
    // до строки с {
    while i < lines.len() && !lines[i].contains('{') {
        i += 1;
    }
    let first = i + 1;
    i += 1;
    let mut depth = 1usize;
    while i < lines.len() && depth > 0 {
        let t = lines[i];
        depth += t.matches('{').count();
        depth = depth.saturating_sub(t.matches('}').count());
        if depth == 0 {
            break;
        }
        body.push(t.to_string());
        i += 1;
    }
    (first, body)
}

/// Сигнатура fn: (имя, [(параметр, тип)], возврат).
fn fn_signature(t: &str) -> Option<(String, Vec<(String, String)>, String)> {
    let rest = t.strip_prefix("fn ")?;
    let paren = rest.find('(')?;
    let name = rest[..paren].trim().to_string();
    let arrow = rest.find(") -> ")?;
    let args = split_top_commas(&rest[paren + 1..arrow])
        .into_iter()
        .filter_map(|a| {
            a.split_once(": ")
                .map(|(n, ty)| (n.trim().to_string(), ty.trim().to_string()))
        })
        .collect();
    let ret = rest[arrow + 5..].split('{').next()?.trim().to_string();
    Some((name, args, ret))
}

/// Пользовательская функция рукописного шейдера → FnDef + индекс за блоком.
fn parse_handwritten_fn(lines: &[&str], start: usize) -> Result<(FnDef, usize), SgImportError> {
    let t = lines[start].trim_start();
    let Some((name, args, ret)) = fn_signature(t) else {
        return Err(SgImportError::UnsupportedConstruct {
            line: start + 1,
            text: format!("функция: «{t}»"),
        });
    };
    let (_, body) = collect_block_body(lines, start);
    let end = skip_block(lines, start, "{", "}");
    let mut body_lines: Vec<String> = Vec::new();
    let mut rets_expr: Vec<String> = Vec::new();
    let mut sidecar: Vec<String> = Vec::new();
    // Склейка продолжений (SG23): стейтмент может занимать несколько строк —
    // накапливаем до «;» (пустые и коммент-строки вне стейтмента пропускаем).
    let mut merged: Vec<String> = Vec::new();
    let mut acc = String::new();
    for l in body {
        let lt = l.trim();
        if (lt.is_empty() || lt.starts_with("//")) && acc.is_empty() {
            continue;
        }
        if acc.is_empty() {
            acc.push_str(lt);
        } else {
            acc.push(' ');
            acc.push_str(lt);
        }
        if lt.ends_with(';') {
            merged.push(std::mem::take(&mut acc));
        }
    }
    if !acc.trim().is_empty() {
        merged.push(acc);
    }
    for l in merged {
        let lt = l.trim();
        if lt.is_empty() || lt.starts_with("//") {
            continue;
        }
        if let Some(e) = lt.strip_prefix("return ").and_then(|e| e.strip_suffix(';')) {
            rets_expr.push(e.trim().to_string());
        } else if lt.starts_with("for ") || lt.starts_with("if ") || lt.starts_with("loop ") {
            return Err(SgImportError::UnsupportedConstruct {
                line: start + 1,
                text: format!("функция «{name}»: {lt} не представим нодами"),
            });
        } else if lt.starts_with("// graphon-default:") {
            sidecar.push(l.to_string());
        } else {
            // Десахаринг до let-цепочки (SG23): `var x = e`, `x = e` и
            // составные `x op= e` становятся let. Переприсваивание локала —
            // новая вершина (SSA), return читает последнюю, мёртвые вершины
            // кодоген не эмиттит.
            body_lines.push(desugar_fn_statement(lt));
        }
    }
    if rets_expr.len() != 1 {
        return Err(SgImportError::UnsupportedConstruct {
            line: start + 1,
            text: format!(
                "функция «{name}»: ждётся один return, найдено {}",
                rets_expr.len()
            ),
        });
    }
    let mut body_text = sidecar.join("\n");
    if !body_text.is_empty() {
        body_text.push('\n');
    }
    body_text.push_str(&body_lines.join("\n"));
    Ok((
        FnDef {
            name,
            params: args,
            rets: vec![fn_pin("out", &ret)],
            body: body_text,
            rets_expr,
        },
        end,
    ))
}

/// Тонкая обёртка vs_mesh/vs_mesh_skinned: только канонические строки и
/// вызов вершинного хелпера.
fn check_vs_wrapper(lines: &[&str], start: usize) -> Result<(), SgImportError> {
    let (_, body) = collect_block_body(lines, start);
    for l in body {
        let t = l.trim();
        if t.is_empty() || t.starts_with("//") {
            continue;
        }
        let canonical = t == "let oi = cull[ii];"
            || t == "let object = instances[oi];"
            || (t.starts_with("return ") && t.contains("(in, ii)"));
        if !canonical {
            return Err(SgImportError::UnsupportedConstruct {
                line: start + 1,
                text: format!(
                    "vs_*: «{t}» — деформация вершины не представима графом \
                     (перемести её в шейдер-граф, vertex-стадию)"
                ),
            });
        }
    }
    Ok(())
}

/// Фрагмент: let'ы → ноды, канонический хвост GBufferOut → финалы
/// (0 albedo, 1 rough, 2 metal, 3 emissive, 4 normal, 5 shading_model,
/// 6 alpha, 7 translucency). Срез альфы/просвечивание — новые члены
/// контракта: рукописный файл старого вида даёт None (дефолты портов).
fn parse_fs_body(
    bp: &mut BlockParse,
    line0: usize,
    body: &[String],
) -> Result<Vec<Option<Rhs>>, SgImportError> {
    let mut finals: Vec<Option<Rhs>> = vec![None; 8];
    // Многострочная форма discard из шаблона (срез альфы): «if (...) {» /
    // «discard;» / «}» — узлов не требует, шаблон переэмитит сам.
    let mut in_discard = false;
    for (k, l) in body.iter().enumerate() {
        let t = l.trim();
        bp.line = line0 + k;
        if in_discard {
            if t == "}" {
                in_discard = false;
            }
            continue;
        }
        if t == "if (object.params3.w > 0.0 && sg_alpha < object.params3.w) {" {
            in_discard = true;
            continue;
        }
        if t == "discard;" || t.starts_with("if (object.params3.w > 0.0") {
            continue;
        }
        if t.is_empty() || t.starts_with("//") || t == "var out: GBufferOut;" || t == "return out;"
        {
            continue;
        }
        // Новые финалы (листва): канонический let внутри тела.
        if let Some(rest) = t
            .strip_prefix("let sg_alpha = ")
            .and_then(|r| r.strip_suffix(';'))
        {
            finals[6] = Some(bp_rhs(bp, rest)?);
            continue;
        }
        if let Some(rest) = t
            .strip_prefix("let sg_translucency = ")
            .and_then(|r| r.strip_suffix(';'))
        {
            finals[7] = Some(bp_rhs(bp, rest)?);
            continue;
        }
        // Канонический velocity — в шаблоне, узлов не требует.
        if t == "let ndc_now = in.clip_now.xy / in.clip_now.w;"
            || t == "let ndc_prev = in.clip_prev.xy / in.clip_prev.w;"
        {
            continue;
        }
        if t == "let object = instances[in.obj];" {
            continue;
        }
        // n_view: единственный источник нормали графа.
        if let Some(inner) = t
            .strip_prefix("let n_view = (frame.view * vec4f(")
            .and_then(|r| {
                r.strip_suffix(")).xyz;")
                    .map(|r| r.strip_suffix(", 0.0"))
                    .flatten()
            })
        {
            finals[4] =
                Some(
                    parse_rhs(inner).map_err(|e| SgImportError::UnsupportedConstruct {
                        line: bp.line,
                        text: format!("{inner} — {e}"),
                    })?,
                );
            continue;
        }
        // Хвост GBufferOut (канонические формы, выражения — любые).
        if let Some(e) = t
            .strip_prefix("out.light = vec4f(")
            .and_then(|r| r.strip_suffix(", 1.0);"))
        {
            finals[3] = Some(bp_rhs(bp, e)?);
            continue;
        }
        if let Some(e) = t
            .strip_prefix("out.gbuffer0 = vec4f(")
            .and_then(|r| r.strip_suffix(", 1.0);"))
        {
            finals[0] = Some(bp_rhs(bp, e)?);
            continue;
        }
        // gbuffer1 = vec4f(oct_encode(NV), ROUGH, 1.0) — канонический вид
        // нормали (view). NV: normalize(n_view) — шапка из let n_view;
        // (frame.view * vec4f(X, 0.0)).xyz (± normalize) — нормаль X.
        if let Some(rest) = t
            .strip_prefix("out.gbuffer1 = vec4f(")
            .and_then(|r| r.strip_suffix(", 1.0);"))
        {
            let parts = split_top_commas(rest);
            if parts.len() != 2 || !parts[0].starts_with("oct_encode(") || !parts[0].ends_with(')')
            {
                return line_err_fs(bp, t);
            }
            let nv = &parts[0]["oct_encode(".len()..parts[0].len() - 1];
            let nv_trim = nv.trim();
            if nv_trim != "normalize(n_view)" {
                // Инлайн-форма: вытащить X из (frame.view * vec4f(X, 0.0)).xyz.
                let inner = nv_trim
                    .strip_prefix("normalize(")
                    .and_then(|r| r.strip_suffix(')'))
                    .unwrap_or(nv_trim);
                let Some(x) = inner
                    .strip_prefix("(frame.view * vec4f(")
                    .and_then(|r| r.strip_suffix(", 0.0)).xyz"))
                else {
                    return line_err_fs(bp, t);
                };
                finals[4] = Some(bp_rhs(bp, x.trim())?);
            }
            finals[1] = Some(bp_rhs(bp, parts[1].trim())?);
            continue;
        }
        // gbuffer2 = vec4f(clamp(M, 0.0, 1.0), 0.04, SHADING, TRANS);
        // SHADING — «SM * 0.5» или «0.0»; TRANS — «1.0» (старый вид) или
        // «clamp(T, 0.0, 1.0)» — финал translucency.
        if let Some(rest) = t
            .strip_prefix("out.gbuffer2 = vec4f(")
            .and_then(|r| r.strip_suffix(");"))
        {
            let parts = split_top_commas(rest);
            if parts.len() != 4 || parts[1].trim() != "0.04" {
                return line_err_fs(bp, t);
            }
            if parts[3].trim() != "1.0" {
                let Some(tr) = parts[3]
                    .trim()
                    .strip_prefix("clamp(")
                    .and_then(|r| r.strip_suffix(", 0.0, 1.0)"))
                else {
                    return line_err_fs(bp, t);
                };
                finals[7] = Some(bp_rhs(bp, tr.trim())?);
            }
            let Some(m) = parts[0]
                .trim()
                .strip_prefix("clamp(")
                .and_then(|r| r.strip_suffix(", 0.0, 1.0)"))
            else {
                return line_err_fs(bp, t);
            };
            finals[2] = Some(bp_rhs(bp, m.trim())?);
            let sm = parts[2].trim();
            let sm = sm.strip_suffix(" * 0.5").unwrap_or(sm).trim();
            if sm != "0.0" {
                finals[5] = Some(bp_rhs(bp, sm)?);
            }
            continue;
        }
        if t == "out.velocity = vec4f(ndc_now - ndc_prev, 0.0, 1.0);"
            || t == "out.mask = vec4u(0u);"
        {
            continue;
        }
        // Обычный let/var — нода (var без последующих +=; присваивание
        // создало бы второй узел того же имени — не представимо).
        if let Some(rest) = t.strip_prefix("let ").or_else(|| t.strip_prefix("var ")) {
            let Some((lhs, rhs_src)) = rest.split_once(" = ") else {
                return line_err_fs(bp, t);
            };
            let Some(rhs_src) = rhs_src.strip_suffix(';') else {
                return line_err_fs(bp, t);
            };
            if t.starts_with("var ") && bp.locals.contains_key(lhs.trim()) {
                return line_err_fs(bp, t);
            }
            bp.parse_let(lhs.trim(), rhs_src)
                .map_err(|e| SgImportError::UnsupportedConstruct {
                    line: bp.line,
                    text: format!("«{t}» — {}", e_text(&e)),
                })?;
            continue;
        }
        // Голое переприсваивание `x = e;` (SG23): как let — RHS читает
        // СТАРУЮ привязку (SSA-цепочка), финалы берут последнюю, мёртвые
        // вершины кодоген не эмиттит.
        if let Some((lhs, rhs_src)) = t.strip_suffix(';').and_then(|s| s.split_once(" = ")) {
            if is_ident(lhs.trim()) {
                bp.parse_let(lhs.trim(), rhs_src).map_err(|e| {
                    SgImportError::UnsupportedConstruct {
                        line: bp.line,
                        text: format!("«{t}» — {}", e_text(&e)),
                    }
                })?;
                continue;
            }
        }
        return line_err_fs(bp, t);
    }
    Ok(finals)
}

fn bp_rhs(bp: &mut BlockParse, e: &str) -> Result<Rhs, SgImportError> {
    parse_rhs(e).map_err(|err| SgImportError::UnsupportedConstruct {
        line: bp.line,
        text: format!("{e} — {err}"),
    })
}

fn line_err_fs(bp: &BlockParse, t: &str) -> Result<Vec<Option<Rhs>>, SgImportError> {
    Err(SgImportError::UnsupportedConstruct {
        line: bp.line,
        text: format!("fs_gbuffer: «{t}» — не канонический стейтмент"),
    })
}

fn e_text(e: &SgImportError) -> String {
    e.to_string()
}

impl BlockParse {
    /// Сборка рукописного графа: ноды + SurfaceOutput из финалов
    /// (None — дефолт порта). Константы-ноды и рёбра — общий хвост.
    fn assemble_handwritten(
        &mut self,
        finals: &[Option<Rhs>],
    ) -> Result<ShaderGraph, SgImportError> {
        let mut nodes = std::mem::take(&mut self.nodes);
        let output_id = nodes.iter().map(|(id, _, _)| *id).max().unwrap_or(0) + 1;
        for (id, kind, ports) in nodes.iter_mut() {
            for (pi, port) in kind.inputs().iter().enumerate() {
                if let Some(expr) = self.defaults_side.get(&(*id, port.name.to_string())) {
                    ports[pi] = PortVal::Override(expr.clone());
                }
            }
        }
        let out_ports = SgNodeKind::SurfaceOutput.inputs();
        let mut out_vals: Vec<PortVal> = Vec::new();
        for (i, p) in out_ports.iter().enumerate() {
            match finals.get(i).and_then(|f| f.as_ref()) {
                Some(rhs) => {
                    let mut r = self.resolve_locals(rhs);
                    self.extract_calls(&mut r)?;
                    out_vals.push(self.bind_slot(&r, &p.default, p.ty.is_bool())?)
                }
                None => out_vals.push(PortVal::Free),
            }
        }
        nodes.push((output_id, SgNodeKind::SurfaceOutput, out_vals));
        let mut edges: Vec<SgEdge> = Vec::new();
        let mut next_id = output_id + 1;
        let mut consts_nodes: Vec<(u64, SgNodeKind, Vec<PortVal>)> = Vec::new();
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
                consts_nodes.push((cid, ckind, Vec::new()));
                edges.push(SgEdge {
                    from_node: cid,
                    from_port: val,
                    to_node: *id,
                    to_port: pi as u32,
                });
                *pv = PortVal::Edge(cid, 0);
            }
        }
        nodes.extend(consts_nodes);
        Ok(ShaderGraph {
            version: crate::shader_graph::SG_VERSION,
            kind: SgKind::Surface,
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
        render_state: crate::shader_graph::SgRenderState::default(),
            })
    }
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::fragment_source_export;

    /// Приёмка SG23: рукописный «вода» (пример SG16 с vec3f-константами и
    /// битовым хэшем) импортируется целиком; кодоген поверхности с его
    /// функциями проходит naga-валидацию.
    #[test]
    fn sg23_handwritten_water_surface_imports() {
        let src = include_str!("../../../assets/shader_graphs/examples/example_water_surface.wgsl");
        let (g, fns) = handwritten_to_graph(src, "water")
            .expect("пример «вода» обязан импортироваться (SG23b/c)");
        // SG23b: vec3f-константы — именованные, не инлайн.
        for expect in ["WATER_DEEP", "WATER_SHALLOW"] {
            assert!(
                g.consts.iter().any(|c| c.name == expect),
                "нет именованной константы {expect}: {:?}",
                g.consts
            );
        }
        // SG23c: битовый хэш выразился нодами.
        let bit_nodes = fns
            .iter()
            .flat_map(|f| f.nodes.iter())
            .filter(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::BitXor
                        | SgNodeKind::ShiftRight
                        | SgNodeKind::BitAnd
                        | SgNodeKind::Cast { .. }
                )
            })
            .count();
        assert!(bit_nodes >= 5, "битовые операции hash21 не выразились");
        // Функции: hash21, value_noise, wave_height, wave_normal.
        assert_eq!(fns.len(), 4, "не все модульные fn стали графами");
        // Кодоген поверхности (с FunctionCall на .gsf-тела) валиден.
        let mut map = std::collections::HashMap::new();
        for fg in &fns {
            map.insert((0u64, format!("fn:{}", fg.name)), fg.clone());
        }
        let (tpl, _) = crate::shader_graph::template_for(g.kind).unwrap();
        let src_out = crate::shader_graph::fragment_source_with(
            tpl,
            &g,
            &std::collections::BTreeMap::new(),
            &crate::shader_graph::FnMap(map),
            &crate::shader_graph::SgCustomParams::default(),
        )
        .expect("кодоген «воды»");
        crate::shader_graph::validate_wgsl(&src_out)
            .expect("WGSL «воды» не проходит naga-валидацию");
    }

    /// Та же нормализация, что в verify (множество строк).
    fn sorted_norm(s: &str) -> Vec<String> {
        let mut v: Vec<String> = normalize(s).lines().map(str::to_string).collect();
        v.sort();
        v
    }

    /// Vertex-стадия (SG18c): цикл граф ↔ код сохраняет вершинную цепочку.
    /// Волна (позиция+время) + общая нода Time, кормящая ОБЕ стадии, —
    /// импорт восстанавливает VertexOutput с рёбрами, регенерация совпадает.
    #[test]
    fn vertex_stage_roundtrip() {
        let n = |id: u64, kind: SgNodeKind| crate::shader_graph::SgNode {
            id,
            pos: [0.0, 0.0],
            kind,
            defaults: Default::default(),
            collapsed: false,
            preview_hidden: None,
        };
        let e = |from_node: u64, from_port: u32, to_node: u64, to_port: u32| {
            crate::shader_graph::SgEdge {
                from_node,
                from_port,
                to_node,
                to_port,
            }
        };
        let g = crate::shader_graph::ShaderGraph {
            version: crate::shader_graph::SG_VERSION,
            kind: SgKind::Surface,
            name: "волна".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, SgNodeKind::VertexPosition),
                n(2, SgNodeKind::Time),
                n(3, SgNodeKind::Add),
                n(4, SgNodeKind::Sin),
                n(5, SgNodeKind::VertexOutput),
                n(6, SgNodeKind::SurfaceOutput),
                n(7, SgNodeKind::ObjectAlbedo),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1), // Time кормит и вершину...
                e(3, 0, 4, 0),
                e(4, 0, 5, 0),
                e(7, 0, 6, 0), // ...и фрагмент
                e(2, 0, 6, 1),
            ],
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
        let src = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &g,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        let back = wgsl_to_graph(&src).unwrap();
        let vout = back
            .nodes
            .iter()
            .find(|x| matches!(x.kind, SgNodeKind::VertexOutput))
            .expect("VertexOutput восстановлен");
        // Волна приехала в пин position, остальные пины свободны.
        assert!(back
            .edges
            .iter()
            .any(|x| x.to_node == vout.id && x.to_port == 0));
        assert!(!back
            .edges
            .iter()
            .any(|x| x.to_node == vout.id && x.to_port != 0));
        // Полная регенерация — то же множество строк, что у исходника.
        let regenerated = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &back,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        assert_eq!(
            sorted_norm(&src),
            sorted_norm(&regenerated),
            "регенерация импортированного разошлась"
        );
    }

    /// Граф без vertex-стадии: импортёр не создаёт VertexOutput из пустых
    /// маркеров (главный round-trip репозитория это уже накрывает, здесь —
    /// явный минимальный случай).
    #[test]
    fn no_vertex_markers_no_vertex_output() {
        let g = crate::shader_graph::ShaderGraph::new_surface("без вершины");
        let src = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &g,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        let back = wgsl_to_graph(&src).unwrap();
        assert!(!back
            .nodes
            .iter()
            .any(|x| matches!(x.kind, SgNodeKind::VertexOutput)));
    }

    /// SG26f: equirect-окружение проходит обратный импортёр — вызов
    /// sg_env_sample(dir, СЛОЙ) восстанавливается в запечённую ноду (путь в
    /// WGSL не живёт), слой 0 — в сериализуемую SampleCubemap с пустым
    /// путём; декларации SG_ENV_DECLS (в т.ч. вместе с SHADOW) срезаются
    /// префикс-матчем; регенерация сходится с исходником.
    /// Шапка констант графа (SG22e/i) парсится по формату wgsl_decl:
    /// векторная база (vec4f — как «низ» из sky_demo) и целая/половинная/
    /// булева (суффиксы u/h, true/false). Первой строкой не из шапки —
    /// конец разбора.
    #[test]
    fn header_consts_parse_back() {
        let src = "enable f16;\n\nconst низ: vec4f = vec4f(0.66611695, 0.32972905, 0.09626612, 1.0);\nconst шаг: u32 = 4u;\nconst флаг: bool = true;\nstruct SgParams { data: array<vec4f, 32>, }\n";
        let consts = parse_header_consts(src).unwrap();
        assert_eq!(consts.len(), 3);
        assert_eq!(consts[0].name, "низ");
        assert_eq!(consts[0].ty, SgParamType::Color);
        assert!(matches!(consts[0].value, SgParamValue::Color(c) if c == [0.66611695, 0.32972905, 0.09626612, 1.0]));
        assert_eq!(consts[1].ty, SgParamType::U32);
        assert!(matches!(consts[1].value, SgParamValue::Scalar(v) if v == 4.0));
        assert_eq!(consts[2].ty, SgParamType::Bool);
        assert!(matches!(consts[2].value, SgParamValue::Bool(true)));
    }

    #[test]
    fn sg26f_env_roundtrip() {
        let mk = |layer| {
            let kind = if layer == 0 {
                SgNodeKind::SampleCubemap {
                    path: String::new(),
                }
            } else {
                SgNodeKind::BakedCubemap { layer }
            };
            ShaderGraph {
                version: SG_VERSION,
                kind: SgKind::Surface,
                name: "sg26f roundtrip".into(),
                params: Vec::new(),
                consts: Vec::new(),
                nodes: vec![
                    n(1, 0.0, 0.0, SgNodeKind::Normal),
                    n(2, 0.0, 0.0, kind),
                    n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                ],
                edges: vec![e(1, 0, 2, 0), e(2, 0, 3, 0)],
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
                }
        };
        for layer in [2u32, 0] {
            let g = mk(layer);
            let src = fragment_source_export(
                crate::shader_graph::MESH_WGSL,
                &g,
                &shader_graph::NoFnSource,
            )
            .unwrap();
            let back = wgsl_to_graph(&src).unwrap();
            // Нода восстановилась в ту же форму (слой 0 → SampleCubemap).
            let expect_sample = layer == 0;
            assert!(
                back.nodes.iter().any(|x| {
                    if expect_sample {
                        matches!(&x.kind, SgNodeKind::SampleCubemap { path } if path.is_empty())
                    } else {
                        matches!(x.kind, SgNodeKind::BakedCubemap { layer: l } if l == layer)
                    }
                }),
                "слой {layer}: нода не восстановилась: {:?}",
                back.nodes.iter().map(|x| &x.kind).collect::<Vec<_>>()
            );
            let regenerated = fragment_source_export(
                crate::shader_graph::MESH_WGSL,
                &back,
                &shader_graph::NoFnSource,
            )
            .unwrap();
            assert_eq!(
                sorted_norm(&src),
                sorted_norm(&regenerated),
                "регенерация импортированного разошлась (слой {layer})"
            );
        }
    }

    /// SG25: shift-регистры проходят обратный импортёр — форма цикла
    /// (2 канала, Set), prev-рёбра и финалы out_k восстанавливаются;
    /// регенерация сходится с исходником.
    #[test]
    fn sg25_shift_register_roundtrip() {
        use crate::shader_graph::{SgFold, SG_VERSION};
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg25 roundtrip".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::Loop {
                        fold: SgFold::Set,
                        accs: 2,
                        breakable: false,
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(6, 0.0, 0.0, SgNodeKind::Add),
                n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.25 }),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // count
                e(3, 0, 2, 1), // init_0
                e(3, 0, 2, 3), // init_1
                e(2, 3, 6, 0), // prev_0 → тело
                e(8, 0, 6, 1),
                e(6, 0, 2, 2), // body_0
                e(2, 4, 2, 4), // body_1 = prev_1 (само-ребро, Set)
                e(2, 0, 5, 1), // out_0 → roughness
                e(2, 1, 5, 3), // out_1 → emissive
            ],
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
        let src = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &g,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        let back = wgsl_to_graph(&src).unwrap();
        let loops: Vec<_> = back
            .nodes
            .iter()
            .filter(|x| {
                matches!(
                    x.kind,
                    SgNodeKind::Loop {
                        fold: SgFold::Set,
                        accs: 2,
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(loops.len(), 1, "форма цикла восстановлена: {src}");
        // prev-ребро: prev_0 (порт 3) → Add.
        assert!(back.edges.iter().any(|x| x.from_port == 3
            && back
                .nodes
                .iter()
                .any(|nd| nd.id == x.from_node && matches!(nd.kind, SgNodeKind::Loop { .. }))
            && back
                .nodes
                .iter()
                .any(|nd| nd.id == x.to_node && matches!(nd.kind, SgNodeKind::Add))));
        // Регенерация — тот же текст (нормированно).
        let regenerated = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &back,
            &shader_graph::NoFnSource,
        )
        .unwrap();
        assert_eq!(
            sorted_norm(&src),
            sorted_norm(&regenerated),
            "регенерация импортированного разошлась"
        );
    }

    /// ГЛАВНЫЙ: round-trip всех ассетов репозитория — generate → import →
    /// regenerate → байт-в-байт после нормализации (алиасы StaticSwitch и
    /// комментарий-счётчик).
    #[test]
    fn round_trip_all_repo_gsg_assets() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs");
        let _fn_map = repo_fn_map();
        let Ok(read) = std::fs::read_dir(&root) else {
            panic!("нет {} — прогони: cargo run --bin gsgdump", root.display());
        };
        let mut checked = 0;
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("gsg") {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let g = ShaderGraph::from_gsg_str(&text).unwrap();
            // 42a/42b: чтения буферов кастомных параметров — не грамматика
            // обратного импортера (SG14), demo_params*.gsg пропускаются.
            if g.nodes.iter().any(|n| {
                matches!(
                    n.kind,
                    shader_graph::SgNodeKind::SurfaceParameters { .. }
                        | shader_graph::SgNodeKind::MaterialParameters { .. }
                )
            }) {
                continue;
            }
            let (tpl, _) = shader_graph::template_for(g.kind).unwrap();
            let src = fragment_source_export(tpl, &g, &repo_fn_map()).unwrap();
            let imported = match wgsl_to_graph(&src) {
                Ok(g) => g,
                Err(e) => panic!(
                    "{}: {e}
--- wgsl ---
{src}",
                    path.display()
                ),
            };
            let back = fragment_source_export(tpl, &imported, &repo_fn_map()).unwrap();
            assert_eq!(
                sorted_norm(&src),
                sorted_norm(&back),
                "{}: регенерация импортированного разошлась",
                path.display()
            );
            checked += 1;
        }
        assert!(checked >= 5, "ожидались демо-ассеты, найдено {checked}");
    }

    /// Синтетический пост-граф с узлами SG13b/c (логика, свизлы, параметры)
    /// — то, чего нет в демо-ассетах.
    #[test]
    fn round_trip_synthetic_post_with_logic_and_vectors() {
        use crate::shader_graph::SgType;
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "синтетика".into(),
            params: vec![SgParam {
                name: "amt".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
            exposed: true,
                options: None,
                }],
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Uv),
                n(2, 0.0, 0.0, SgNodeKind::SceneColor),
                n(3, 0.0, 0.0, SgNodeKind::Swizzle { mask: "zyx".into() }),
                n(4, 0.0, 0.0, SgNodeKind::ParamScalar { name: "amt".into() }),
                n(5, 0.0, 0.0, SgNodeKind::Multiply),
                n(6, 0.0, 0.0, SgNodeKind::Saturate),
                n(7, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
                n(8, 0.0, 0.0, SgNodeKind::Select),
                n(9, 0.0, 0.0, SgNodeKind::AcesTonemap),
                n(10, 0.0, 0.0, SgNodeKind::PostOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 0),
                e(4, 0, 5, 0),
                e(2, 0, 5, 1),
                e(5, 0, 6, 0),
                e(6, 0, 7, 0),
                e(2, 0, 8, 0),
                e(3, 0, 8, 1),
                e(7, 0, 8, 2),
                e(8, 0, 9, 0),
                e(9, 0, 10, 0),
            ],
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
        let (tpl, _) = shader_graph::template_for(SgKind::Post).unwrap();
        let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
        let imported = match wgsl_to_graph(&src) {
            Ok(g) => g,
            Err(e) => panic!(
                "{e}
--- wgsl ---
{src}"
            ),
        };
        let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
        assert_eq!(sorted_norm(&src), sorted_norm(&back));
        let _ = SgType::Scalar;
    }

    /// SG15b: compute-граф со всеми compute-нодами — generate → import →
    /// regenerate (внутри wgsl_to_graph идёт самопроверка verify).
    #[test]
    fn round_trip_synthetic_compute_nodes() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: "compute-синтетика".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::PixelCoord),
                n(2, 0.0, 0.0, SgNodeKind::DepthLoad),
                n(3, 0.0, 0.0, SgNodeKind::Gbuffer1Load),
                n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(5, 0.0, 0.0, SgNodeKind::PyramidLoad),
                n(6, 0.0, 0.0, SgNodeKind::TextureLevels),
                n(7, 0.0, 0.0, SgNodeKind::ChainLoad),
                n(8, 0.0, 0.0, SgNodeKind::SplitVec3),
                n(9, 0.0, 0.0, SgNodeKind::SplitVec4),
                n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
                n(12, 0.0, 0.0, SgNodeKind::Multiply),
                n(13, 0.0, 0.0, SgNodeKind::Multiply),
                n(11, 0.0, 0.0, SgNodeKind::ComputeOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(1, 0, 3, 0),
                e(1, 0, 5, 0),
                e(4, 0, 5, 1),
                e(1, 0, 7, 0),
                e(3, 0, 8, 0),
                e(8, 0, 10, 0),
                e(8, 1, 10, 1),
                e(2, 0, 12, 0),
                e(5, 0, 12, 1),
                e(12, 0, 13, 0),
                e(6, 0, 13, 1),
                e(13, 0, 10, 2),
                e(9, 3, 10, 3),
                e(7, 0, 9, 0),
                e(10, 0, 11, 0),
            ],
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
        let (tpl, _) = shader_graph::template_for(SgKind::Compute).unwrap();
        let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
        let imported = match wgsl_to_graph(&src) {
            Ok(g) => g,
            Err(e) => panic!(
                "{e}
--- wgsl ---
{src}"
            ),
        };
        assert_eq!(imported.kind, SgKind::Compute);
        let kinds: Vec<String> = imported
            .nodes
            .iter()
            .map(|nd| format!("{:?}", nd.kind))
            .collect();
        for want in [
            "PixelCoord",
            "DepthLoad",
            "Gbuffer1Load",
            "PyramidLoad",
            "TextureLevels",
            "ChainLoad",
        ] {
            assert!(
                kinds.iter().any(|k| k.contains(want)),
                "нет {want} в импорте: {kinds:?}"
            );
        }
        let back = fragment_source_export(tpl, &imported, &shader_graph::NoFnSource).unwrap();
        assert_eq!(sorted_norm(&src), sorted_norm(&back));
    }

    /// Рукописный композит — не шаблон: NotTemplate.
    #[test]
    fn handwritten_composite_is_not_template() {
        let src = include_str!("../../../shaders/composite.wgsl");
        assert_eq!(wgsl_to_graph(src).unwrap_err(), SgImportError::NotTemplate);
    }

    /// Шаблонная обёртка с чужой строкой внутри — UnsupportedConstruct
    /// с номером строки блока.
    #[test]
    fn alien_line_is_unsupported_with_line_number() {
        let (tpl, _) = shader_graph::template_for(SgKind::Post).unwrap();
        let block = "    // Шейдер-граф «x»: 1 нод, 0 связей (сгенерировано).
    let sg_color = if (x > 0.5) { a } else { b };
";
        let src = tpl.replacen(
            crate::shader_graph::SG_BEGIN,
            &format!(
                "{}
{}",
                crate::shader_graph::SG_BEGIN,
                block
            ),
            1,
        );
        let err = wgsl_to_graph(&src).unwrap_err();
        assert!(matches!(
            err,
            SgImportError::UnsupportedConstruct { line: 2, .. }
        ));
    }

    fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
        SgNode::new(id, [x, y], kind)
    }
    fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
        SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        }
    }

    /// Цикл граф↔код сохраняет переопределения дефолтов пинов («Детали»):
    /// sidecar-комментарии восстанавливают их дословно — литералы, векторы
    /// и семантику; регенерация байт-в-байт равна первому экспорту.
    #[test]
    fn defaults_survive_wgsl_roundtrip() {
        let mut g = crate::shader_graph::ShaderGraph::new_surface("цикл дефолтов");
        let mut out = g.nodes.remove(0);
        out.defaults.insert("roughness".into(), "0.75".into());
        out.defaults
            .insert("normal".into(), "vec3f(0.0, 1.0, 0.0)".into());
        out.defaults.insert("custom_lighting".into(), "2.0".into());
        g.nodes.push(out);

        let (tpl, _) = crate::shader_graph::template_for(g.kind).unwrap();
        let src = fragment_source_export(tpl, &g, &shader_graph::NoFnSource).unwrap();
        assert!(src.contains("// graphon-default: 1 roughness = 0.75"));

        let back = wgsl_to_graph(&src).unwrap();
        let out2 = back
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
            .expect("выход восстановлен");
        assert_eq!(
            out2.defaults.get("roughness").map(String::as_str),
            Some("0.75")
        );
        assert_eq!(
            out2.defaults.get("normal").map(String::as_str),
            Some("vec3f(0.0, 1.0, 0.0)")
        );
        assert_eq!(
            out2.defaults.get("custom_lighting").map(String::as_str),
            Some("2.0")
        );
        assert_eq!(out2.defaults.len(), 3);

        // Регенерация из восстановленного графа — байт-в-байт.
        let src2 = fragment_source_export(tpl, &back, &shader_graph::NoFnSource).unwrap();
        assert_eq!(src2, src);
    }
    // ── SG19: round-trip функций ─────────────────────────────────────────

    /// .gsf «tint»: вход c (vec3f) × 2.0 → col (vec3f).
    fn tint_fn() -> ShaderGraph {
        let n = |id: u64, kind: SgNodeKind| crate::shader_graph::SgNode {
            id,
            pos: [0.0, 0.0],
            kind,
            defaults: Default::default(),
            collapsed: false,
            preview_hidden: None,
        };
        let e = |from_node: u64, from_port: u32, to_node: u64, to_port: u32| {
            crate::shader_graph::SgEdge {
                from_node,
                from_port,
                to_node,
                to_port,
            }
        };
        let pin = |name: &str, ty: &str| crate::shader_graph::SgFnPin {
            name: name.into(),
            ty: ty.into(),
            default: String::new(),
        };
        ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Function,
            name: "tint".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    SgNodeKind::FunctionInput {
                        name: "c".into(),
                        ty: "vec3f".into(),
                        default: "vec3f(1.0)".into(),
                    },
                ),
                n(2, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(3, SgNodeKind::Multiply),
                n(
                    4,
                    SgNodeKind::FunctionOutput {
                        outputs: vec![pin("col", "vec3f")],
                    },
                ),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)],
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
        }
    }

    #[test]
    fn sg19_handwritten_triplanar_import() {
        use crate::shader_graph::{validate_wgsl, FnMap};
        let src =
            include_str!("../../../assets/shader_graphs/examples/example_triplanar_surface.wgsl");
        let (g, fns) = handwritten_to_graph(src, "triplanar_demo").unwrap();
        // Трипланар: grid_factor + triplanar, вызов в fs.
        assert_eq!(
            fns.len(),
            2,
            "тела функций: {}",
            fns.iter()
                .map(|f| f.name.clone())
                .collect::<Vec<_>>()
                .join(", ")
        );
        assert!(fns.iter().any(|f| f.name == "grid_factor"));
        assert!(fns.iter().any(|f| f.name == "triplanar"));
        let call = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
            .expect("вызов triplanar восстановлен");
        match &call.kind {
            SgNodeKind::FunctionCall {
                name, args, rets, ..
            } => {
                assert_eq!(name, "triplanar");
                assert_eq!(args.len(), 3);
                assert_eq!(args[2].ty, "i32");
                assert_eq!(rets[0].ty, "vec3f");
            }
            _ => unreachable!(),
        }
        // Вложенный вызов: тело triplanar зовёт grid_factor.
        let tri = fns.iter().find(|f| f.name == "triplanar").unwrap();
        assert!(tri.nodes.iter().any(
            |n| matches!(&n.kind, SgNodeKind::FunctionCall { name, .. } if name == "grid_factor")
        ));
        // Сэмплы с явным слоем (аргумент функции).
        assert!(tri
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::SampleTextureLayer)));
        // Генерация с телами валидна (naga).
        let mut map = FnMap(std::collections::HashMap::new());
        for f in &fns {
            map.0.insert((0, format!("fn:{}", f.name)), f.clone());
        }
        let src2 = fragment_source_export(crate::shader_graph::MESH_WGSL, &g, &map).unwrap();
        validate_wgsl(&src2).unwrap_or_else(|e| panic!("regen: {e}"));
    }

    #[test]
    fn sg19_function_roundtrip() {
        use crate::shader_graph::{FnMap, SgFnPin};
        let g_src = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Surface,
            name: "потребитель".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                crate::shader_graph::SgNode::new(10, [0.0, 0.0], SgNodeKind::WorldPos),
                crate::shader_graph::SgNode::new(
                    11,
                    [0.0, 0.0],
                    SgNodeKind::FunctionCall {
                        name: "tint".into(),
                        uid: 77,
                        path: "shader_graphs/functions/tint.gsf".into(),
                        args: vec![SgFnPin {
                            name: "c".into(),
                            ty: "vec3f".into(),
                            default: "vec3f(1.0)".into(),
                        }],
                        rets: vec![SgFnPin {
                            name: "col".into(),
                            ty: "vec3f".into(),
                            default: String::new(),
                        }],
                    },
                ),
                crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                crate::shader_graph::SgEdge {
                    from_node: 10,
                    from_port: 0,
                    to_node: 11,
                    to_port: 0,
                },
                crate::shader_graph::SgEdge {
                    from_node: 11,
                    from_port: 0,
                    to_node: 1,
                    to_port: 0,
                },
            ],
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
        let mut map = FnMap(std::collections::HashMap::new());
        map.0.insert(
            (77, "shader_graphs/functions/tint.gsf".to_string()),
            tint_fn(),
        );
        let src = fragment_source_export(crate::shader_graph::MESH_WGSL, &g_src, &map).unwrap();
        assert!(src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"));

        // Импорт: вызов и тело функции восстанавливаются.
        let (back, fns) = wgsl_to_graph_full(&src).unwrap();
        assert_eq!(fns.len(), 1, "одно тело функции");
        assert_eq!(fns[0].kind, SgKind::Function);
        assert_eq!(fns[0].name, "tint");
        assert!(fns[0].nodes.iter().any(|n| matches!(
            n.kind,
            SgNodeKind::FunctionInput { ref name, .. } if name == "c"
        )));
        let call = back
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
            .expect("вызов функции восстановлен");
        match &call.kind {
            SgNodeKind::FunctionCall {
                name,
                uid,
                path,
                args,
                rets,
            } => {
                assert_eq!(name, "tint");
                assert_eq!(*uid, 0, "uid ставит прикладной слой");
                assert_eq!(path, "fn:tint");
                assert_eq!(args[0].name, "c");
                assert_eq!(args[0].ty, "vec3f");
                // Имя одиночного выхода в коде не живёт — при импорте «out».
                assert_eq!(rets[0].name, "out");
                assert_eq!(rets[0].ty, "vec3f");
            }
            _ => unreachable!(),
        }
        // Рёбра: WorldPos → вызов → альбедо выхода.
        assert!(back
            .edges
            .iter()
            .any(|e| e.from_node == 10 && e.to_node == call.id));
        let out = back
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
            .unwrap();
        assert!(back
            .edges
            .iter()
            .any(|e| e.from_node == call.id && e.to_node == out.id));
    }

    /// Экспорт .wgsl (SG14c) с вызовами функций: тела fn едут в экспорт
    /// любого класса (post/compute), а не только surface; константы
    /// инлайнятся литералами (сырой шейдер живёт без страницы sg_params);
    /// модули валидны.
    #[test]
    fn sg19_export_post_compute_includes_fn_defs() {
        use crate::shader_graph::{FnMap, SgFnPin};
        let mut m = FnMap(std::collections::HashMap::new());
        m.0.insert(
            (77, "shader_graphs/functions/tint.gsf".to_string()),
            tint_fn(),
        );
        let call = crate::shader_graph::SgNode::new(
            12,
            [0.0, 0.0],
            SgNodeKind::FunctionCall {
                name: "tint".into(),
                uid: 77,
                path: "shader_graphs/functions/tint.gsf".into(),
                args: vec![SgFnPin {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: "vec3f(1.0)".into(),
                }],
                rets: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        );
        // Post: const → tint → PostOutput.
        let post = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Post,
            name: "пост-экспорт".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::PostOutput),
                crate::shader_graph::SgNode::new(
                    11,
                    [0.0, 0.0],
                    SgNodeKind::ConstantColor {
                        value: [0.4, 0.5, 0.6],
                    },
                ),
                call,
            ],
            edges: vec![
                crate::shader_graph::SgEdge {
                    from_node: 11,
                    from_port: 0,
                    to_node: 12,
                    to_port: 0,
                },
                crate::shader_graph::SgEdge {
                    from_node: 12,
                    from_port: 0,
                    to_node: 1,
                    to_port: 0,
                },
            ],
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
        let src = fragment_source_export(crate::shader_graph::POST_WGSL, &post, &m).unwrap();
        assert!(
            src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
            "тело fn в пост-экспорте: {src}"
        );
        assert!(
            src.contains("sg_fn_tint(vec3f("),
            "константа инлайнится в аргумент вызова: {src}"
        );
        crate::shader_graph::validate_wgsl(&src).unwrap();

        // Compute: const → tint → (xyz, 1) → ComputeOutput.
        let mut comp = post.clone();
        comp.kind = SgKind::Compute;
        comp.name = "compute-экспорт".into();
        comp.nodes[0].kind = SgNodeKind::ComputeOutput;
        comp.nodes.push(crate::shader_graph::SgNode::new(
            13,
            [0.0, 0.0],
            SgNodeKind::SplitVec3,
        ));
        comp.nodes.push(crate::shader_graph::SgNode::new(
            14,
            [0.0, 0.0],
            SgNodeKind::CombineVec4,
        ));
        comp.nodes.push(crate::shader_graph::SgNode::new(
            15,
            [0.0, 0.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ));
        comp.edges = vec![
            crate::shader_graph::SgEdge { from_node: 11, from_port: 0, to_node: 12, to_port: 0 },
            crate::shader_graph::SgEdge { from_node: 12, from_port: 0, to_node: 13, to_port: 0 },
            crate::shader_graph::SgEdge { from_node: 13, from_port: 0, to_node: 14, to_port: 0 },
            crate::shader_graph::SgEdge { from_node: 13, from_port: 1, to_node: 14, to_port: 1 },
            crate::shader_graph::SgEdge { from_node: 13, from_port: 2, to_node: 14, to_port: 2 },
            crate::shader_graph::SgEdge { from_node: 15, from_port: 0, to_node: 14, to_port: 3 },
            crate::shader_graph::SgEdge { from_node: 14, from_port: 0, to_node: 1, to_port: 0 },
        ];
        let src = fragment_source_export(crate::shader_graph::COMPUTE_WGSL, &comp, &m).unwrap();
        assert!(
            src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
            "тело fn в compute-экспорте: {src}"
        );
        crate::shader_graph::validate_wgsl(&src).unwrap();
    }

    /// Roundtrip вложенности: цикл внутри тела .gsf экспортируется и
    /// импортируется обратно Loop-нодой функции — паттерн «внутренний
    /// цикл через функцию» восстанавливается, а не только эмитится.
    #[test]
    fn sg19_function_with_loop_roundtrip() {
        use crate::shader_graph::{FnMap, SgFnPin};
        // sum_to(n) = Σ index — внутренний цикл, count = аргумент fn.
        let f = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Function,
            name: "sum_to".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                crate::shader_graph::SgNode::new(
                    1,
                    [0.0, 0.0],
                    SgNodeKind::FunctionInput {
                        name: "n".into(),
                        ty: "f32".into(),
                        default: "0.0".into(),
                    },
                ),
                crate::shader_graph::SgNode::new(
                    2,
                    [0.0, 0.0],
                    SgNodeKind::Loop {
                        fold: crate::shader_graph::SgFold::Add,
                        accs: 1,
                        breakable: false,
                    },
                ),
                crate::shader_graph::SgNode::new(
                    3,
                    [0.0, 0.0],
                    SgNodeKind::ConstantScalar { value: 0.0 },
                ),
                crate::shader_graph::SgNode::new(
                    4,
                    [0.0, 0.0],
                    SgNodeKind::FunctionOutput {
                        outputs: vec![SgFnPin {
                            name: "s".into(),
                            ty: "f32".into(),
                            default: String::new(),
                        }],
                    },
                ),
            ],
            edges: vec![
                crate::shader_graph::SgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
                crate::shader_graph::SgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 1 },
                crate::shader_graph::SgEdge { from_node: 2, from_port: 1, to_node: 2, to_port: 2 },
                crate::shader_graph::SgEdge { from_node: 2, from_port: 0, to_node: 4, to_port: 0 },
            ],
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
        // Потребитель: const → sum_to → emissive.
        let g = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Surface,
            name: "потребитель".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                crate::shader_graph::SgNode::new(1, [0.0, 0.0], SgNodeKind::SurfaceOutput),
                crate::shader_graph::SgNode::new(
                    11,
                    [0.0, 0.0],
                    SgNodeKind::ConstantScalar { value: 4.0 },
                ),
                crate::shader_graph::SgNode::new(
                    12,
                    [0.0, 0.0],
                    SgNodeKind::FunctionCall {
                        name: "sum_to".into(),
                        uid: 90,
                        path: "shader_graphs/functions/sum_to.gsf".into(),
                        args: vec![SgFnPin {
                            name: "n".into(),
                            ty: "f32".into(),
                            default: "0.0".into(),
                        }],
                        rets: vec![SgFnPin {
                            name: "s".into(),
                            ty: "f32".into(),
                            default: String::new(),
                        }],
                    },
                ),
            ],
            edges: vec![
                crate::shader_graph::SgEdge { from_node: 11, from_port: 0, to_node: 12, to_port: 0 },
                crate::shader_graph::SgEdge { from_node: 12, from_port: 0, to_node: 1, to_port: 3 },
            ],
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
        let mut m = FnMap(std::collections::HashMap::new());
        m.0.insert(
            (90, "shader_graphs/functions/sum_to.gsf".to_string()),
            f,
        );
        let src = fragment_source_export(crate::shader_graph::MESH_WGSL, &g, &m).unwrap();
        assert_eq!(
            src.matches("for (var sg").count(),
            1,
            "внутренний for в теле fn: {src}"
        );
        // Импорт: тело fn восстанавливается с Loop-нодой.
        let (back, fns) = wgsl_to_graph_full(&src).unwrap();
        let rf = fns
            .iter()
            .find(|f| f.name == "sum_to")
            .expect("fn восстановлена");
        assert!(
            rf.nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::Loop { .. })),
            "цикл в теле восстановленной fn: {rf:?}"
        );
        assert!(
            rf.nodes
                .iter()
                .any(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. })),
            "аргумент fn восстановлен: {rf:?}"
        );
        // Regen: повторный экспорт восстановленного графа валиден
        // (вызов импортёра ставит путь-заглушку «fn:sum_to», uid 0).
        let mut m2 = FnMap(std::collections::HashMap::new());
        m2.0.insert((0u64, "fn:sum_to".to_string()), rf.clone());
        let regen = fragment_source_export(crate::shader_graph::MESH_WGSL, &back, &m2).unwrap();
        crate::shader_graph::validate_wgsl(&regen).unwrap();
    }

    /// SG12-v2: прямая вложенность loop-in-loop в одном графе переживает
    /// roundtrip экспорт→импорт: две Loop-ноды, out внутреннего — телом
    /// внешнего (парсер тела цикла рекурсивен).
    #[test]
    fn sg12_v2_nested_loop_roundtrip() {
        let g = ShaderGraph {
            version: shader_graph::SG_VERSION,
            kind: SgKind::Surface,
            name: "вложенный roundtrip".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                crate::shader_graph::SgNode::new(
                    1,
                    [0.0, 0.0],
                    SgNodeKind::ConstantScalar { value: 2.0 },
                ),
                crate::shader_graph::SgNode::new(
                    2,
                    [0.0, 0.0],
                    SgNodeKind::Loop {
                        fold: crate::shader_graph::SgFold::Add,
                        accs: 1,
                        breakable: false,
                    },
                ),
                crate::shader_graph::SgNode::new(
                    3,
                    [0.0, 0.0],
                    SgNodeKind::Loop {
                        fold: crate::shader_graph::SgFold::Add,
                        accs: 1,
                        breakable: false,
                    },
                ),
                crate::shader_graph::SgNode::new(
                    4,
                    [0.0, 0.0],
                    SgNodeKind::ConstantColor {
                        value: [0.0, 0.0, 0.0],
                    },
                ),
                crate::shader_graph::SgNode::new(5, [0.0, 0.0], SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                crate::shader_graph::SgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
                crate::shader_graph::SgEdge { from_node: 4, from_port: 0, to_node: 2, to_port: 1 },
                crate::shader_graph::SgEdge { from_node: 1, from_port: 0, to_node: 3, to_port: 0 },
                crate::shader_graph::SgEdge { from_node: 4, from_port: 0, to_node: 3, to_port: 1 },
                crate::shader_graph::SgEdge { from_node: 4, from_port: 0, to_node: 3, to_port: 2 },
                crate::shader_graph::SgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 2 },
                crate::shader_graph::SgEdge { from_node: 2, from_port: 0, to_node: 5, to_port: 3 },
            ],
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
        let src = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &g,
            &crate::shader_graph::FnMap(std::collections::HashMap::new()),
        )
        .unwrap();
        assert_eq!(
            src.matches("for (var sg").count(),
            2,
            "два for в экспорте: {src}"
        );
        crate::shader_graph::validate_wgsl(&src).unwrap();
        let (back, fns) = wgsl_to_graph_full(&src).unwrap();
        assert!(fns.is_empty(), "функций нет: {fns:?}");
        let loops: Vec<u64> = back
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, SgNodeKind::Loop { .. }))
            .map(|n| n.id)
            .collect();
        assert_eq!(loops.len(), 2, "две Loop-ноды восстановлены: {back:?}");
        assert!(
            back.edges.iter().any(|e| e.from_node == 3
                && e.from_port == 0
                && e.to_node == 2
                && e.to_port == 2),
            "out внутреннего → body внешнего: {back:?}"
        );
        // Regen: повторный экспорт восстановленного графа валиден.
        let regen = fragment_source_export(
            crate::shader_graph::MESH_WGSL,
            &back,
            &crate::shader_graph::FnMap(std::collections::HashMap::new()),
        )
        .unwrap();
        assert_eq!(regen.matches("for (var sg").count(), 2, "regen: {regen}");
        crate::shader_graph::validate_wgsl(&regen).unwrap();
    }

    /// Резолвер функций из библиотеки репозитория (SG19, дублирует хелпер
    /// shader_graph::tests — модули тестов изолированы).
    fn repo_fn_map() -> crate::shader_graph::FnMap {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs/functions");
        let mut map = std::collections::HashMap::new();
        if let Ok(read) = std::fs::read_dir(&root) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("gsf") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(g) = ShaderGraph::from_gsg_str(&text) else {
                    continue;
                };
                let rel = path
                    .strip_prefix(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .ancestors()
                            .nth(2)
                            .unwrap()
                            .join("assets/"),
                    )
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                map.insert((0u64, rel), g.clone());
                map.insert((0u64, format!("fn:{}", g.name)), g);
            }
        }
        crate::shader_graph::FnMap(map)
    }
}

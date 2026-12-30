//! Шаблоны и фн-дефы: FnDef, пин-хелперы, extract_fn_defs, очистка вершинных/шаблонных блоков (этап R4: механический вынос из shader_graph_import.rs без изменения логики).
use super::*;

pub(crate) fn extract_defaults_sidecar(block: &str) -> (String, BTreeMap<(u64, String), String>) {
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
pub(crate) fn pin_ty(ty: &str) -> Ty {
    let t = crate::shader_graph::sg_type_of_wgsl_public(ty);
    (t.is_bool(), t.width() as u8)
}

pub(crate) fn fn_pin(name: &str, ty: &str) -> crate::shader_graph::SgFnPin {
    crate::shader_graph::SgFnPin {
        name: name.to_string(),
        ty: ty.to_string(),
        default: String::new(),
    }
}

/// Число аргументов «математической» ноды кодогена (SG19c): вызовы с такими
/// именами извлекаются из выражений в узлы (а не в override-строки) — типы
/// текут через рёбра, полиморфный сплат работает.
pub(crate) fn codegen_fn_arity(name: &str) -> Option<usize> {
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
pub(crate) fn split_top_commas(s: &str) -> Vec<String> {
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
pub(crate) fn extract_fn_defs(src: &str) -> (String, Vec<FnDef>) {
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
                    a.split_once(": ").and_then(|(n, ty)| {
                        let n = n.trim();
                        (n != crate::shader_graph::SG_FN_OBJECT_PARAMS6W)
                            .then(|| (n.to_string(), ty.trim().to_string()))
                    })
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
                    if let Some(expr) = lt.strip_prefix("return ").and_then(|e| e.strip_suffix(';'))
                    {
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
pub(crate) fn fn_body_to_graph(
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

// ─── Определение шаблона и снятие обёртки ────────────────────────────────

/// Тело vertex-блока в СГЕНЕРИРОВАННОМ коде (SG18c): маркеров там уже нет —
/// спан ищется по якорям шаблона: текст до первого маркера и первые ДВЕ
/// строки после него (длинный якорь зацепил бы второй vs-спан, которого в
/// генерате нет). None — якоря не найдены.
pub(crate) fn extract_vertex_block(src: &str, tpl: &str) -> Option<String> {
    // SG27g: якорь «pre» берём с шаблона без строк маркеров интерполяторов —
    // в сгенерированном коде этих строк нет (кодоген заменил содержимым),
    // иначе src.find(pre) не находит якоря и тело блока не вырезается.
    let tpl = &strip_vsout_markers(tpl);
    let bi = tpl.find(shader_graph::SG_VS_BEGIN)?;
    let ei = tpl.find(shader_graph::SG_VS_END)?;
    if bi >= ei {
        return None;
    }
    // Якорь — КОРОТКИЙ хвост перед маркером (последние две строки пролога
    // vs-функции), а не вся голова шаблона: между импортами и vs голова
    // генерата получает инжекты кодогена (PLANAR/ENV-декларации, sg_params —
    // см. generate_fragment), длинный pre их не переживает, и блок не
    // вырезается (Этап 9 доработки отражений: planar-декларации сломали
    // round-trip water.gsg именно так). Две строки пролога уникальны
    // в пределах шаблона; повторы у surface (vs_mesh/vs_mesh_skinned)
    // идентичны — первое вхождение даёт тот же блок.
    let pre_full = &tpl[..bi];
    let pre_tail: Vec<&str> = pre_full.lines().rev().take(2).collect();
    let pre: String = pre_tail.into_iter().rev().collect::<Vec<_>>().join("\n");
    let after = &tpl[ei + shader_graph::SG_VS_END.len()..];
    let post = match after.find('\n') {
        Some(k) => {
            let rest = &after[k + 1..];
            let k2 = rest.find('\n').unwrap_or(rest.len());
            &after[..k + 1 + k2]
        }
        None => after,
    };
    let i = src.find(&pre)? + pre.len();
    let j = src[i..].find(post)? + i;
    Some(src[i..j].to_string())
}

/// Маркеры кастомных интерполяторов (SG27g): в сгенерированном коде строки
/// маркеров удалены кодогеном целиком (содержимое их заменяет), в шаблоне
/// живут — срезаем из обоих текстов, как vertex-спаны. Графы с интерполяторами
/// round-trip через WGSL не проходят: поля/записи остаются в источнике,
/// импорт такой файл честно отвергает как не шаблонный.
pub(crate) fn strip_vsout_markers(src: &str) -> String {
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
pub(crate) fn strip_vertex_blocks(src: &str) -> String {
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

/// Срезает спан констант пробы экрана (SG50): в шаблоне это дефолт между
/// маркерами %SG_PROBE_*%, в генерате — подменённые кодогеном декларации
/// (свой комментарий и значения графа). Обе формы вырезаются целиком —
/// остаток совпадает при любой настройке пробы (вернуть её должен разбор
/// графа: поле probe пишется прикладным слоем, WGSL-значения не парсятся).
pub(crate) fn strip_probe_span(src: &str) -> String {
    let (b, e) = (
        src.find(shader_graph::SG_PROBE_BEGIN),
        src.find(shader_graph::SG_PROBE_END),
    );
    if let (Some(i), Some(j)) = (b, e) {
        if i < j {
            return format!(
                "{}{}",
                &src[..i],
                &src[j + shader_graph::SG_PROBE_END.len()..]
            );
        }
    }
    // Форма генерата: комментарий кодогена … строка const SG_PROBE_MAX_T.
    if let Some(i) = src.find("// Константы пробы экрана (SG50)") {
        if let Some(j) = src[i..]
            .find("const SG_PROBE_DEBUG")
            .or_else(|| src[i..].find("const SG_PROBE_REFRACTION_SKY"))
            .or_else(|| src[i..].find("const SG_PROBE_MAX_T"))
        {
            let line_end = src[i + j..].find('\n').map_or(src.len(), |k| i + j + k + 1);
            return format!("{}{}", &src[..i], &src[line_end..]);
        }
    }
    src.to_string()
}

/// Срез спана фиксированных проб стекла (SG52-follow-up): шаблон теряет
/// маркерные строки вместе со спаном (cut_span_lines в кодогене), источник —
/// точное тело спана из шаблона (в генерате маркеров нет: дефолтный блок —
/// тело на месте, граф со своими пробами/цветом — кодоген вырезал спан
/// целиком). После среза обе формы генерата совпадают с шаблоном.
fn strip_fixed_probe_span(src: &str, tpl: &str) -> String {
    let (Some(b), Some(e)) = (
        tpl.find(shader_graph::SG_FIXED_PROBE_BEGIN),
        tpl.find(shader_graph::SG_FIXED_PROBE_END),
    ) else {
        return src.to_string();
    };
    let body_start = tpl[b..].find('\n').map_or(tpl.len(), |i| b + i + 1);
    let body_end = tpl[..e].rfind('\n').map_or(0, |i| i + 1);
    src.replacen(&tpl[body_start..body_end], "", 1)
}

/// Вставка инжектируемых деклараций после последнего #import — та же
/// логика, что в generate_fragment (порядок: SHADOW, затем ENV, затем fn).
pub(crate) fn insert_after_imports(prefix: &str, inject: &str) -> String {
    let at = prefix
        .rfind("\n#import")
        .map(|i| prefix[i..].find('\n').map_or(prefix.len(), |j| i + j + 1))
        .unwrap_or(0);
    format!("{}{}{}", &prefix[..at], inject, &prefix[at..])
}

pub(crate) fn strip_template(src0: &str) -> Result<(SgKind, String), SgImportError> {
    // SG27g: сравнение идёт по копиям без строк маркеров интерполяторов
    // (в генерате их строк нет — кодоген заменил содержимым); блок шаблона
    // возвращается из ИСХОДНИКА — маркеры %SG_BEGIN%/%SG_END% в нём на месте.
    // SG50: спан констант пробы экрана вырезается симметрично (шаблон и
    // генерат различаются значениями/комментарием).
    let filtered = strip_probe_span(&strip_vsout_markers(src0));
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
    // Пресеты сэмплеров (SG28): декларации задействованных пресетов
    // вклиниваются кодогеном после импортов. Для матчинга префикса
    // вынимаются — регенерация вернёт их по хинтам (sampler_of_name),
    // потерь нет.
    let src: String = if src.contains(" var sg_smp_") {
        let mut out = String::with_capacity(src.len());
        for line in src.split_inclusive('\n') {
            if line.starts_with("@group(1) @binding(")
                && line.contains(" var sg_smp_")
                && line.ends_with(": sampler;\n")
            {
                continue;
            }
            out.push_str(line);
        }
        out
    } else {
        src.to_string()
    };
    let src = src.as_str();
    for kind in [
        SgKind::Surface,
        SgKind::Glass,
        SgKind::Post,
        SgKind::Particle,
        SgKind::Volume,
        SgKind::Sky,
        SgKind::Compute,
    ] {
        let (tpl, _) = shader_graph::template_for(kind).expect("класс из списка шаблонных");
        let tpl = tpl.replace("\r\n", "\n");
        // Vertex-спан шаблона срезается так же, как у источника (SG18b);
        // маркеры интерполяторов (SG27g) и констант пробы (SG50) — симметрично.
        let tpl = strip_probe_span(&strip_vertex_blocks(&strip_vsout_markers(&tpl)));
        // SG52-follow-up: спан фиксированных проб glass нормализуется в обеих
        // формах генерата (тело на месте / вырезан кодогеном) — тело вырезается
        // из источника, маркерные строки вместе со спаном — из шаблона.
        let src_norm;
        let (tpl, src) = if tpl.contains(shader_graph::SG_FIXED_PROBE_BEGIN) {
            src_norm = strip_fixed_probe_span(src, &tpl);
            (
                shader_graph::cut_span_lines(
                    &tpl,
                    shader_graph::SG_FIXED_PROBE_BEGIN,
                    shader_graph::SG_FIXED_PROBE_END,
                ),
                src_norm.as_str(),
            )
        } else {
            (tpl, src)
        };
        let (Some(b), Some(e)) = (tpl.find(SG_BEGIN), tpl.find(SG_END)) else {
            continue;
        };
        let prefix = &tpl[..b];
        let suffix = &tpl[e + SG_END.len()..];
        // Инжекты кодогена (порядок как в generate_fragment: SHADOW,
        // POINT_SHADOW, APV, REFLECTION_PROBE, ENV, PLANAR, fn; fn-вставки
        // матчер префикса не покрывает — тот же предел, что и у функций с
        // тенями).
        // Planar-декларации зависят от класса: glass-группы держат слоты на
        // b7/b8 (Этап 9 доработки отражений), surface — на b4/b5. Все
        // подмножества в каноничном порядке × необязательная sg_params-шапка.
        let planar_decls = if kind == SgKind::Glass {
            shader_graph::SG_PLANAR_DECLS_GLASS
        } else {
            shader_graph::SG_PLANAR_DECLS
        };
        let apv_decls = if src.contains("fn sg_sample_apv_gi(") {
            format!(
                "{}{}",
                shader_graph::SG_APV_DECLS,
                shader_graph::SG_APV_GI_ALIAS
            )
        } else {
            shader_graph::SG_APV_DECLS.to_string()
        };
        let mut screen_decls = if src.contains("fn sg_sample_directional_gi(") {
            format!(
                "{}{}",
                shader_graph::SG_SCREEN_INDIRECT_STUBS,
                shader_graph::SG_DIRECTIONAL_GI_STUBS
            )
        } else {
            shader_graph::SG_SCREEN_INDIRECT_STUBS.to_string()
        };
        if src.contains("fn sg_contact_shadow(") {
            screen_decls.push_str(shader_graph::SG_CONTACT_STUB);
        }
        if src.contains("fn sg_vgsf_raw(") {
            screen_decls.push_str(shader_graph::SG_VGSF_STUBS);
        }
        let blocks = [
            SG_SHADOW_DECLS,
            shader_graph::SG_POINT_SHADOW_DECLS,
            apv_decls.as_str(),
            shader_graph::SG_REFLECTION_PROBE_DECLS,
            SG_ENV_DECLS,
            planar_decls,
            // Экспорт — ранний вариант: экранные GI/SSR идут заглушками
            // (late-вариант в .wgsl не экспортируется).
            screen_decls.as_str(),
        ];
        let decls = sg_params_decls(kind, 1);
        let mut pres: Vec<String> = Vec::with_capacity(256);
        for mask in 0u8..128 {
            let mut combo = String::new();
            for (i, b) in blocks.iter().enumerate() {
                if mask & (1 << i) != 0 {
                    combo.push_str(b);
                }
            }
            // Included WGSL declarations can carry platform line endings.
            // Match the exact declarations in the same LF domain as the source.
            let pre = insert_after_imports(prefix, &combo.replace("\r\n", "\n"));
            pres.push(pre.clone());
            pres.push(format!("{decls}{pre}"));
        }
        for pre in pres {
            if let Some(rest) = src.strip_prefix(pre.as_str()) {
                if rest.ends_with(suffix) {
                    // Блок — середина ОТФИЛЬТРОВАННОГО текста (в сгенерированном
                    // коде маркеров %SG_*% нет — кодоген их заменил блоком).
                    return Ok((kind, src[pre.len()..src.len() - suffix.len()].to_string()));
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

//! Handwritten-импортер (СГ16): handwritten_to_graph, парсеры констант/функций, assemble_handwritten (этап R4: механический вынос из shader_graph_import.rs без изменения логики).
use super::*;

// ─── Рукописные .wgsl (SG19c): скелет SG16 → граф ───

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
        if t.starts_with("fn fs_gbuffer(") || t.starts_with("fn fs_post(") {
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
    let g = crate::shader_graph::expand_repeat_cores(&g);
    let fn_graphs: Vec<ShaderGraph> = fn_graphs
        .iter()
        .map(crate::shader_graph::expand_repeat_cores)
        .collect();
    Ok((g, fn_graphs))
}

pub(crate) fn self_line(_lines: &[&str], _i: usize) -> Result<(), SgImportError> {
    Ok(())
}

/// Идентификатор WGSL (для lhs присваиваний, SG23) — Unicode-буквы.
pub(crate) fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .next()
            .is_some_and(|c| c.is_alphabetic() || c == '_')
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// Стейтмент тела функции → let-форма (SG23): `var x = e`, `x = e` и
/// составные `x op= e` → `let x = …`. Циклы/ветвления сюда не доходят
/// (отсеяны выше); неизвестная форма возвращается как есть — её отвергнет
/// парсер тела с внятной ошибкой.
pub(crate) fn desugar_fn_statement(lt: &str) -> String {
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
pub(crate) fn parse_named_const(name: &str, v: &str) -> Option<SgConst> {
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

pub(crate) fn line_err(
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
pub(crate) fn parse_header_consts(src: &str) -> Result<Vec<SgConst>, SgImportError> {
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
pub(crate) fn sg_param_type_of_wgsl(s: &str) -> Option<SgParamType> {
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
pub(crate) fn parse_const_value(ty: SgParamType, expr: &str) -> Option<SgParamValue> {
    use SgParamType as T;
    let width = ty.width();
    if width == 1 {
        return Some(match ty {
            T::Int => SgParamValue::Int(crate::shader_graph::SgInt(expr.parse().ok()?)),
            T::U32 => {
                SgParamValue::Scalar(expr.strip_suffix('u')?.parse::<i32>().ok()?.max(0) as f32)
            }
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

pub(crate) fn parse_const_comp(ty: SgParamType, s: &str) -> Option<f32> {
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
pub(crate) fn skip_block(lines: &[&str], start: usize, open: &str, close: &str) -> usize {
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
pub(crate) fn collect_block_body(lines: &[&str], start: usize) -> (usize, Vec<String>) {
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
pub(crate) fn fn_signature(t: &str) -> Option<(String, Vec<(String, String)>, String)> {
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
pub(crate) fn parse_handwritten_fn(
    lines: &[&str],
    start: usize,
) -> Result<(FnDef, usize), SgImportError> {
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
pub(crate) fn check_vs_wrapper(lines: &[&str], start: usize) -> Result<(), SgImportError> {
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
pub(crate) fn parse_fs_body(
    bp: &mut BlockParse,
    line0: usize,
    body: &[String],
) -> Result<Vec<Option<Rhs>>, SgImportError> {
    let mut finals: Vec<Option<Rhs>> = vec![None; 13];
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
        if t.starts_with("out.sss_profile = ") {
            continue;
        }
        let mut matched_sss = false;
        for (index, name) in [
            "sg_subsurface_weight",
            "sg_subsurface_color",
            "sg_subsurface_radius",
            "sg_thickness",
            "sg_custom_diffuse",
        ]
        .iter()
        .enumerate()
        {
            if let Some(rest) = t
                .strip_prefix(&format!("let {name} = "))
                .and_then(|r| r.strip_suffix(';'))
            {
                finals[8 + index] = Some(bp_rhs(bp, rest)?);
                matched_sss = true;
                break;
            }
        }
        if matched_sss {
            continue;
        }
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
        // gbuffer0: канонические финалы «vec4f(ALBEDO, 1.0)» (AO-резерв) и
        // режим-осознанная форма «vec4f(ALBEDO, select(1.0, ROUGH, frame.
        // normals.x > 0.5))» — select отбрасывается: общий хвост mesh.wgsl
        // сам кладёт rough в g0.a вне зависимости от вида исходника.
        if let Some(e) = t
            .strip_prefix("out.gbuffer0 = vec4f(")
            .and_then(|r| r.strip_suffix(", 1.0);"))
        {
            finals[0] = Some(bp_rhs(bp, e)?);
            continue;
        }
        if let Some(rest) = t
            .strip_prefix("out.gbuffer0 = vec4f(")
            .and_then(|r| r.strip_suffix("));"))
        {
            let parts = split_top_commas(rest);
            if parts.len() != 2
                || !parts[1].trim().starts_with("select(1.0,")
                || !parts[1].trim().ends_with("frame.normals.x > 0.5)")
            {
                return line_err_fs(bp, t);
            }
            finals[0] = Some(bp_rhs(bp, parts[0].trim())?);
            continue;
        }
        // gbuffer1: «vec4f(oct_encode(NV), ROUGH, 1.0)» или режим-осознанный
        // «pack_gbuffer1(NV, ROUGH, in.pos.xy)» — общий хелпер кодировки+
        // дизера (common.wgsl). NV: normalize(n_view) — шапка из let n_view;
        // (frame.view * vec4f(X, 0.0)).xyz (± normalize) — нормаль X.
        if let Some(rest) = t
            .strip_prefix("out.gbuffer1 = pack_gbuffer1(")
            .and_then(|r| r.strip_suffix(");"))
        {
            let parts = split_top_commas(rest);
            if parts.len() != 3 || parts[2].trim() != "in.pos.xy" {
                return line_err_fs(bp, t);
            }
            let nv_trim = parts[0].trim();
            if nv_trim != "n_view" && nv_trim != "normalize(n_view)" {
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

pub(crate) fn bp_rhs(bp: &mut BlockParse, e: &str) -> Result<Rhs, SgImportError> {
    parse_rhs(e).map_err(|err| SgImportError::UnsupportedConstruct {
        line: bp.line,
        text: format!("{e} — {err}"),
    })
}

pub(crate) fn line_err_fs(bp: &BlockParse, t: &str) -> Result<Vec<Option<Rhs>>, SgImportError> {
    Err(SgImportError::UnsupportedConstruct {
        line: bp.line,
        text: format!("fs_gbuffer: «{t}» — не канонический стейтмент"),
    })
}

pub(crate) fn e_text(e: &SgImportError) -> String {
    e.to_string()
}

impl BlockParse {
    /// Сборка рукописного графа: ноды + SurfaceOutput из финалов
    /// (None — дефолт порта). Константы-ноды и рёбра — общий хвост.
    pub(crate) fn assemble_handwritten(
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
            post_stage: Default::default(),
            render_state: crate::shader_graph::SgRenderState::default(),
            probe: None,
        })
    }
}

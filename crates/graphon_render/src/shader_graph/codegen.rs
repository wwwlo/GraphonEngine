use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// WGSL-имя типа → порт-тип ([`SgType`]). Неизвестное — скаляр.
pub fn sg_type_of_wgsl_public(ty: &str) -> SgType {
    sg_type_of_wgsl(ty)
}
/// WGSL-имя типа → порт-тип ([`SgType`]). Неизвестное — скаляр.
pub(crate) fn sg_type_of_wgsl(ty: &str) -> SgType {
    match ty {
        "f32" | "i32" | "u32" | "abstract-float" => SgType::Scalar,
        "vec2f" | "vec2i" | "vec2u" | "vec2h" => SgType::Vec2,
        "vec3f" | "vec3i" | "vec3u" | "vec3h" => SgType::Vec3,
        "vec4f" | "vec4i" | "vec4u" | "vec4h" => SgType::Vec4,
        "bool" => SgType::Bool,
        "vec2<bool>" => SgType::BoolVec2,
        "vec3<bool>" => SgType::BoolVec3,
        "vec4<bool>" => SgType::BoolVec4,
        _ => SgType::Scalar,
    }
}

/// Нулевое WGSL-выражение типа — дефолт непоключённого пина
/// (импортёр .gsf тоже — SG19).
pub(crate) fn zero_expr(t: SgType) -> String {
    match t {
        SgType::Scalar => "0.0".into(),
        SgType::Vec2 => "vec2f(0.0)".into(),
        SgType::Vec3 => "vec3f(0.0)".into(),
        SgType::Vec4 => "vec4f(0.0)".into(),
        SgType::Bool => "false".into(),
        SgType::BoolVec2 => "vec2<bool>(false)".into(),
        SgType::BoolVec3 => "vec3<bool>(false)".into(),
        SgType::BoolVec4 => "vec4<bool>(false)".into(),
    }
}

/// WGSL-идентификатор функции из имени графа: не-буквоцифры → '_', плюс
/// префикс. Пустое имя → «fn».
pub(crate) fn sanitize_fn_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        s.push_str("fn");
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s
}

/// Публичная обёртка (импортёр рукописных шейдеров, SG19c).
pub fn fmt_f32_public(v: f32) -> String {
    fmt_f32(v)
}

/// Человекочитаемое имя f32 для WGSL-литерала («3» → «3.0»).
pub(crate) fn fmt_f32(v: f32) -> String {
    if !v.is_finite() {
        return format!("{v:?}");
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        s
    } else {
        format!("{s}.0")
    }
}

/// Ссылки sg{id}_{порт} в WGSL-выражении (достижимость переопределений
/// дефолтов пинов, SG19c).
pub(crate) fn scan_sg_refs(expr: &str) -> Vec<u64> {
    let b = expr.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < b.len() {
        if b[i] == b's' && b[i + 1] == b'g' && b.get(i + 2).is_some_and(|c| c.is_ascii_digit()) {
            let mut j = i + 2;
            while b.get(j).is_some_and(|c| c.is_ascii_digit()) {
                j += 1;
            }
            if b.get(j) == Some(&b'_') {
                let id_end = j;
                j += 1;
                while b.get(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                if let Ok(id) = expr[i + 2..id_end].parse::<u64>() {
                    out.push(id);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Слат скаляра к векторному типу: WGSL не плюёт типы в `+`/`-` сам.
pub(super) fn splat(expr: &str, from: SgType, to: SgType) -> String {
    if from == to {
        return expr.to_string();
    }
    format!("{}({})", to.wgsl_name(), expr)
}

/// Неявная конвертация float-векторов разной ширины (панель пускает такие
/// рёбра, как в Blender): сужение срезает хвост (vec4→vec3 = .xyz, альфа
/// теряется), расширение добивает нулями.
fn coerce_vector(expr: &str, from: SgType, to: SgType) -> String {
    let (f, t) = (from.width(), to.width());
    if f > t {
        format!("{expr}.{}", &"xyz"[..t])
    } else {
        format!("{}({}{})", to.wgsl_name(), expr, ", 0.0".repeat(t - f))
    }
}

/// Полный исходник фрагментного модуля: базовый текст mesh.wgsl с заменённым
/// блоком поверхности. `None` — источник без изменений (быстрый путь).
/// Статические параметры — по дефолтам, без кастомных параметров и функций
/// (панель/тесты; рантайм — [`fragment_source_with`]). Графы с FunctionCall
/// дают [`SgError::FnMissing`] (SG19), с нодой «Параметры поверхности» —
/// [`SgError::BadParam`] (42a): layout кадра кодогену не передан.
pub fn fragment_source(base: &str, graph: Option<&ShaderGraph>) -> Result<String, SgError> {
    match graph {
        None => Ok(base.to_string()),
        Some(g) => generate_fragment(
            base,
            g,
            &g.resolve_statics(&BTreeMap::new()),
            false,
            &NoFnSource,
            &SgCustomParams::default(),
        ),
    }
}

/// То же с конкретными значениями статических параметров (SG11b): вариант
/// пайплайна компилируется под свой набор статов. `fns` резолвит тела
/// функций (SG19), `custom` — смещения кастомных параметров (42a).
pub fn fragment_source_with(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(base, graph, statics, false, fns, custom)
}

/// Код для экспорта в .wgsl (SG14c): константы-слоты SG17a инлайнятся
/// литералами — сырой шейдер получает нулевую страницу sg_params, чтения
/// страницы в нём дали бы нули. Кастомных параметров нет (SG42a: экспорт
/// графов с нодой «Параметры поверхности» даст ошибку — layout у экспорта
/// отсутствует).
pub fn fragment_source_export(
    base: &str,
    graph: &ShaderGraph,
    fns: &dyn SgFnSource,
) -> Result<String, SgError> {
    generate_fragment(
        base,
        graph,
        &graph.resolve_statics(&BTreeMap::new()),
        true,
        fns,
        &SgCustomParams::default(),
    )
}

/// План функций графа (SG19): все вызовы (включая вложенные — из тел
/// самих функций) в детерминированном порядке обнаружения, с уникальными
/// WGSL-именами `sg_fn_*`.
struct FnPlan {
    /// (uid, путь) → имя `sg_fn_*` (без префикса «sg_fn_»).
    names: HashMap<(u64, String), String>,
    /// Тела в порядке эмиссии: (имя, uid, путь).
    order: Vec<(String, u64, String)>,
}

fn plan_functions(root: &ShaderGraph, fns: &dyn SgFnSource) -> Result<FnPlan, SgError> {
    let mut names = HashMap::new();
    let mut order = Vec::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = Vec::new(); // пути в текущей цепочке — циклы
    visit_graph(root, fns, &mut names, &mut order, &mut used, &mut stack)?;
    Ok(FnPlan { names, order })
}

/// Рекурсивный обход цепочки вызовов (планирование имён).
fn visit_graph(
    g: &ShaderGraph,
    fns: &dyn SgFnSource,
    names: &mut HashMap<(u64, String), String>,
    order: &mut Vec<(String, u64, String)>,
    used: &mut BTreeSet<String>,
    stack: &mut Vec<String>,
) -> Result<(), SgError> {
    let mut calls: Vec<&SgNode> = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
        .collect();
    calls.sort_by_key(|n| n.id);
    for n in calls {
        let SgNodeKind::FunctionCall {
            name, uid, path, ..
        } = &n.kind
        else {
            continue;
        };
        let key = (*uid, path.clone());
        // Цикл — даже если функция уже запланирована: она в текущей цепочке.
        if stack.iter().any(|p| p == path) {
            return Err(SgError::FnCycle { path: path.clone() });
        }
        if names.contains_key(&key) {
            continue;
        }
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: n.id,
                path: path.clone(),
            });
        };
        // Имя: от имени графа-функции (name ноды — фолбэк), уникальное.
        let base = sanitize_fn_name(if fg.name.is_empty() { name } else { &fg.name });
        let mut candidate = base.clone();
        let mut i = 1u32;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}_{}", i);
            i += 1;
        }
        names.insert(key.clone(), candidate.clone());
        order.push((candidate, *uid, path.clone()));
        stack.push(path.clone());
        visit_graph(fg, fns, names, order, used, stack)?;
        stack.pop();
    }
    Ok(())
}

/// Общий контекст кодогена кадра (R4): значения статических параметров,
/// имена функций плана (SG19) и смещения кастомных параметров (42a).
struct CgEnv<'a> {
    statics: &'a BTreeMap<String, SgParamValue>,
    fn_names: &'a HashMap<(u64, String), String>,
    custom: &'a SgCustomParams,
}

/// Тело одной функции (SG19): `fn sg_fn_<имя>(аргументы) -> тип` либо
/// (несколько выходов) return-структура `SgFnOut_<имя>` + fn. Тело —
/// Кана-эмиссия достижимого множества .gsf-графа, финалы — пины его
/// FunctionOutput.
fn fn_def(fname: &str, path: &str, graph: &ShaderGraph, env: &CgEnv) -> Result<String, SgError> {
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::flatten(graph);
    // Константы функции — ВСЕГДА литералы: страница sg_params принадлежит
    // графу-потребителю (у .gsf её слотов нет; параметры запрещены, SG19).
    let ctx = Codegen::new_with_fns(
        graph,
        env.statics,
        true,
        SgStage::Fragment,
        env.fn_names,
        env.custom,
    )?;
    let out_id = ctx.output_id;
    let SgNodeKind::FunctionOutput { outputs } = &ctx.node(out_id).kind else {
        return Err(SgError::BadFunction {
            node: out_id,
            reason: "выход .gsf — не нода «Функция (выход)»".into(),
        });
    };
    if outputs.is_empty() {
        return Err(SgError::BadFunction {
            node: out_id,
            reason: "у функции нет выходных пинов".into(),
        });
    }
    // Аргументы: все FunctionInput .gsf по возрастанию id (канонический
    // порядок = порядок параметров).
    let args: Vec<&SgNode> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
        .collect();
    // Валидация имён аргументов: идентификатор, не занят глобалами.
    const RESERVED: &[&str] = &[
        "fn",
        "var",
        "let",
        "const",
        "return",
        "struct",
        "if",
        "else",
        "for",
        "while",
        "loop",
        "in",
        "out",
        "frame",
        "object",
        "instance",
        "gid",
        "material_tex",
        "material_sampler",
        "sg_params",
        "scene_color",
        "linear_sampler",
        "true",
        "false",
        "self",
        "type",
        "as",
    ];
    for a in &args {
        let SgNodeKind::FunctionInput { name, .. } = &a.kind else {
            continue;
        };
        if !name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(SgError::BadFunction {
                node: a.id,
                reason: format!("имя аргумента «{name}» — не идентификатор WGSL"),
            });
        }
        if RESERVED.contains(&name.as_str()) {
            return Err(SgError::BadFunction {
                node: a.id,
                reason: format!("имя аргумента «{name}» занято"),
            });
        }
    }
    let mut text = String::new();
    // Return-структура для нескольких выходов.
    let struct_name = format!("SgFnOut_{fname}");
    if outputs.len() > 1 {
        text.push_str(&format!("struct {struct_name} {{\n"));
        for p in outputs {
            text.push_str(&format!("    {}: {},\n", p.name, p.ty));
        }
        text.push_str("}\n\n");
    }
    let sig: Vec<String> = args
        .iter()
        .map(|a| match &a.kind {
            SgNodeKind::FunctionInput { name, ty, .. } => format!("{name}: {ty}"),
            _ => unreachable!(),
        })
        .collect();
    let ret = if outputs.len() == 1 {
        outputs[0].ty.clone()
    } else {
        struct_name.clone()
    };
    text.push_str(&format!(
        "// Функция «{}» (SG19): {} → {} аргументов (сгенерировано, не правится руками).\n",
        if graph.name.is_empty() {
            path
        } else {
            &graph.name
        },
        path,
        args.len()
    ));
    text.push_str(&format!(
        "fn sg_fn_{fname}({}) -> {ret} {{\n",
        sig.join(", ")
    ));
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Тело функции «{}»: {} нод (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len()
        ),
    )?;
    // Финалы: один выход — return выражения; несколько — именованный
    // структурный литерал WGSL `SgFnOut_x { p0: …, p1: … }`.
    let finals: Vec<String> = ctx
        .node(out_id)
        .kind
        .inputs()
        .iter()
        .map(|port| ctx.input_expr(out_id, port))
        .collect::<Result<_, _>>()?;
    if outputs.len() == 1 {
        lines.push(format!("    return {};", finals[0]));
    } else {
        lines.push(format!("    return {struct_name}({});", finals.join(", ")));
    }
    for l in lines {
        text.push_str(&l);
        text.push('\n');
    }
    text.push_str("}\n\n");
    Ok(text)
}

fn generate_fragment(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    if graph.kind == SgKind::Function {
        return Err(SgError::BadFunction {
            node: 0,
            reason: "граф-функция не рендерится сам — вызывай его нодой «Вызов функции»".into(),
        });
    }
    let begin = base
        .find(SG_BEGIN)
        .expect("mesh.wgsl: нет маркера %SG_BEGIN%");
    let end = base.find(SG_END).expect("mesh.wgsl: нет маркера %SG_END%");
    assert!(begin < end, "mesh.wgsl: маркеры %SG_*% перепутаны");

    // Функции (SG19): тела всех вызовов (включая вложенные) до блока.
    let plan = plan_functions(graph, fns)?;
    let env = CgEnv {
        statics,
        fn_names: &plan.names,
        custom,
    };
    let mut fn_defs = String::new();
    for (fname, uid, path) in &plan.order {
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: 0,
                path: path.clone(),
            });
        };
        fn_defs.push_str(&fn_def(fname, path, fg, &env)?);
    }

    // Кастомные интерполяторы (SG27g): реестр и валидация до эмиссии —
    // фрагмент читает in.sg_v_<имя>, вершина пишет. flatten — тот же,
    // что внутри surface/vertex-блоков (детерминирован, id совпадают).
    let flat = crate::shader_graph::flatten(graph);
    let varyings = collect_varyings(&flat)?;
    let block = surface_block(graph, inline_consts, &env)?;
    let mut out = String::with_capacity(base.len() + block.len() + fn_defs.len());
    out.push_str(&base[..begin]);
    out.push_str(&block);
    out.push_str(&base[end + SG_END.len()..]);
    // Vertex-стадия (SG18b): один и тот же блок — в ОБЕИ vs-функции
    // (vs_mesh и vs_mesh_skinned). Нет ноды VertexOutput — маркеры пусты.
    let vblock = vertex_block(graph, statics, inline_consts, custom)?;
    out = replace_all_spans(&out, SG_VS_BEGIN, SG_VS_END, &vblock);
    // Кастомные интерполяторы (SG27g): поля структуры + записи в ОБЕИХ
    // vs-функциях. Маркеры живут только в surface-шаблоне — чужой класс
    // отсечён check_reachable, сюда попадаем только с mesh.wgsl.
    if !varyings.is_empty() {
        if !out.contains(SG_VSOUT_EXTRA) {
            return Err(SgError::NodeKindForbidden {
                node: varyings[0].out_node,
                reason: "кастомные интерполяторы объявляет только surface-шаблон".into(),
            });
        }
        let fields: String = varyings
            .iter()
            .map(|v| format!("    @location({}) sg_v_{}: {},\n", v.loc, v.name, v.ty.wgsl_name()))
            .collect();
        // Строка маркера уходит целиком: пустой набор — бит-в-бит прежний
        // шаблон (золотые сравнения), иначе поля/записи вместо строки.
        let extra_line = format!("    {SG_VSOUT_EXTRA}\n");
        out = out.replace(&extra_line, &fields);
        let init_line = format!("    {SG_VSOUT_INIT}\n");
        match varying_init_block(graph, statics, inline_consts, custom)? {
            Some(init) => {
                out = out.replace(&init_line, &init);
            }
            None => {
                out = out.replace(&init_line, "");
            }
        }
    } else {
        out = out
            .replace(&format!("    {SG_VSOUT_EXTRA}\n"), "")
            .replace(&format!("    {SG_VSOUT_INIT}\n"), "");
    }
    // Параметры (SG8) и константы в странице (SG17a): var<uniform> обязан
    // жить на уровне модуля (блок маркеров — внутри функции), поэтому
    // декларация дописывается сверху. Графы без Param*-нод и констант
    // декларации не получают (биндинг не нужен).
    if graph.params_use() {
        out.insert_str(0, &sg_params_decls(graph.kind));
    }
    // Константы графа (SG22e): объявления уровня модуля — чтения NamedConst
    // в блоке ссылаются на имена. Как sg_params: граф без констант шапки
    // не получает.
    if !graph.consts.is_empty() {
        let mut header = String::new();
        for c in &graph.consts {
            header.push_str(&c.wgsl_decl());
            header.push('\n');
        }
        out.insert_str(0, &header);
    }
    // Кастомные параметры (42a/42b): буферы блоков тоже уровня модуля —
    // графам с соответствующими нодами; остальным биндинг не объявляется.
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SurfaceParameters { .. }))
    {
        out.insert_str(0, &surface_params_decls(custom));
    }
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::MaterialParameters { .. }))
    {
        out.insert_str(0, &material_params_decls(custom));
    }
    // f16-константы (SG22i): директива обязана предшествовать всем
    // объявлениям, поэтому вставляется последней из шапочных (в самое
    // начало — выше uniform-деклараций).
    if graph.consts.iter().any(|c| {
        matches!(
            c.ty,
            SgParamType::F16 | SgParamType::HVec2 | SgParamType::HVec3 | SgParamType::HVec4
        )
    }) {
        out.insert_str(0, "enable f16;\n");
    }
    // Тени (SG12c) + equirect-окружение (SG26f) + тела функций (SG19): все
    // фрагменты встают после раскрытия #import; функции ПОСЛЕ теневых
    // деклараций — тело функции может звать sg_custom_shadow; env-декларации
    // последними — хелпер не звёт ни тени, ни функции.
    let has_shadow = graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
        || plan.order.iter().any(|(_, uid, path)| {
            fns.resolve_fn(*uid, path).is_some_and(|fg| {
                fg.nodes
                    .iter()
                    .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
            })
        });
    let has_env = graph.nodes.iter().any(|n| {
        matches!(
            n.kind,
            SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. }
        )
    }) || plan.order.iter().any(|(_, uid, path)| {
        fns.resolve_fn(*uid, path).is_some_and(|fg| {
            fg.nodes.iter().any(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. }
                )
            })
        })
    });
    if has_shadow || has_env || !fn_defs.is_empty() {
        let at = out
            .rfind("\n#import")
            .map(|i| out[i..].find('\n').map_or(out.len(), |j| i + j + 1))
            .unwrap_or(0);
        let mut insert = String::new();
        if has_shadow {
            insert.push_str(SG_SHADOW_DECLS);
        }
        if has_env {
            insert.push_str(SG_ENV_DECLS);
        }
        insert.push_str(&fn_defs);
        out.insert_str(at, &insert);
    }
    Ok(out)
}

/// Заменяет содержимое ВСЕХ спанов `begin…end` на `block` (сами маркеры
/// вырезаются, как и у фрагментного блока). Vertex-маркеры живут в двух
/// vs-функциях — блок вставляется в обе.
fn replace_all_spans(base: &str, begin: &str, end: &str, block: &str) -> String {
    let mut out = String::with_capacity(base.len() + 2 * block.len());
    let mut rest = base;
    while let (Some(b), Some(e)) = (rest.find(begin), rest.find(end)) {
        if b >= e {
            break;
        }
        out.push_str(&rest[..b]);
        out.push_str(block);
        rest = &rest[e + end.len()..];
    }
    out.push_str(rest);
    out
}

    /// Декларация страницы параметров (SG8). Биндинг зависит от класса графа:
    /// Surface — b3 свободный слот bgl_geometry_sg, Glass — b5 bgl_glass_sg,
    /// Post и Sky — b4 bgl_sg_post (sky-бейк переиспользует пост-лейаут),
    /// Compute — b5 bgl_sg_compute.
    pub(crate) fn sg_params_decls(kind: SgKind) -> String {
        let binding = match kind {
            SgKind::Surface => 3,
            SgKind::Glass => 5,
            SgKind::Post | SgKind::Sky => 4,
        SgKind::Compute => 5,
        // Функция своей страницы не имеет (параметры запрещены, SG19).
        SgKind::Function => 3,
        // Свободный граф (SG20a) тоже — ресурсов страниц не занимает.
        SgKind::Free => 3,
    };
    format!(
        "// Параметры и константы шейдер-графа (SG8/SG17a): страница uniform \
         кадра; строки 0..{MAX_SG_PARAMS} — параметры (позиция в таблице \
         params), {MAX_SG_PARAMS}..{SG_PAGE_ROWS} — константы (позиция по \
         возрастанию id ноды).\n\
         struct SgParams {{\n    data: array<vec4f, {SG_PAGE_ROWS}>,\n}}\n\
         @group(1) @binding({binding}) var<uniform> sg_params: SgParams;\n\n"
    )
}

/// Декларация буфера кастомных параметров поверхностей (42a) — b9.
pub(crate) fn surface_params_decls(custom: &SgCustomParams) -> String {
    custom_params_decls(
        custom.block_rows_of(true),
        9,
        "sg_surface_params",
        "поверхностей (42a)",
    )
}

/// Декларация буфера материальных параметров (42b) — b10, зеркально
/// поверхностному.
pub(crate) fn material_params_decls(custom: &SgCustomParams) -> String {
    custom_params_decls(
        custom.block_rows_of(false),
        10,
        "sg_material_params",
        "материала (42b)",
    )
}

/// Общая форма декларации (42a/42b): плоский array<vec4<u32>> (элемент
/// 16 Б — min_binding_size лейаута не зависит от layout), блоки по строкам
/// на инстанс, индекс — obj (flat-индекс из vs).
fn custom_params_decls(rows: u32, binding: u32, name: &str, what: &str) -> String {
    format!(
        "// Кастомные параметры {what}: блоки по {rows} строк vec4<u32>          на инстанс — built-in (object_id, surface_index, instance,          material_slot) + по слову u32 на параметр layout'а проекта          («Мир → Кастомные параметры»). Индекс блока — obj (flat из vs).
         @group(1) @binding({binding}) var<storage, read> {name}: array<vec4<u32>>;

"
    )
}

/// Sidecar переопределённых дефолтов пинов: (id, порт, выражение) в
/// каноническом порядке — детерминированный экспорт при любом порядке
/// нод в модели.
fn defaults_sidecar(graph: &ShaderGraph) -> Vec<(u64, String, String)> {
    let mut out: Vec<(u64, String, String)> = graph
        .nodes
        .iter()
        .flat_map(|n| {
            n.defaults
                .iter()
                .map(move |(port, expr)| (n.id, port.clone(), expr.clone()))
        })
        .collect();
    out.sort();
    out
}

/// Тело блока поверхности: под ним fs_gbuffer ждёт sg_albedo/sg_rough/
/// sg_metal/sg_emissive. Отступ — как у кода fs_gbuffer (4 пробела).
fn surface_block(graph: &ShaderGraph, inline_consts: bool, env: &CgEnv) -> Result<String, SgError> {
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::flatten(graph);
    let ctx = Codegen::new_with_fns(
        graph,
        env.statics,
        inline_consts,
        SgStage::Fragment,
        env.fn_names,
        env.custom,
    )?;
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}»: {} нод, {} связей (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len(),
            graph.edges.len()
        ),
    )?;
    // Финальные переменные (под маркерами их читает выход шаблона).
    let out_id = ctx.output_id;
    let final_names = template_for(graph.kind)
        .map_err(|reason| SgError::NoTemplate {
            kind: graph.kind,
            reason,
        })?
        .1;
    for (port, name) in ctx.node(out_id).kind.inputs().iter().zip(final_names) {
        let expr = ctx.input_expr(out_id, port)?;
        lines.push(format!("    let {name} = {expr};"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    if graph.kind == SgKind::Surface {
        // Эпилог TBN (SG7b): n_view обязан определить и блок графа, и
        // дефолтное тело шаблона (внутри маркеров).
        s.push_str(SURFACE_EPILOGUE);
    }
    Ok(s)
}

/// Тело vertex-стадии (SG18b): смещения позиции/нормали/тангента. Вставляется
/// в ОБЕ vs-функции mesh.wgsl между %SG_VS_BEGIN%/%SG_VS_END%; финалы —
/// операторы `vs_* = vs_* + …`. Нет ноды VertexOutput — пустая строка
/// (маркеры вырезаются, геометрия бит-в-бит прежняя).
fn vertex_block(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    // Подграфы (SG10c): вершина — та же плоская модель.
    let graph = &crate::shader_graph::flatten(graph);
    let Some(out_node) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::VertexOutput))
    else {
        return Ok(String::new());
    };
    if graph.kind != SgKind::Surface {
        return Err(SgError::NodeKindForbidden {
            node: out_node.id,
            reason: "vertex-стадия доступна только в surface-графах".into(),
        });
    }
    let out_id = out_node.id;
    let ctx = Codegen::new(graph, statics, inline_consts, SgStage::Vertex, custom)?;
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}» — vertex-стадия: {} нод (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len()
        ),
    )?;
    // Финальные операторы: смещение прибавляется к локалу vs-функции.
    const VARS: [&str; 3] = ["vs_pos", "vs_nrm", "vs_tan"];
    for (port, var) in ctx.node(out_id).kind.inputs().iter().zip(VARS) {
        let expr = ctx.input_expr(out_id, port)?;
        lines.push(format!("    {var} = {var} + {expr};"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    Ok(s)
}

/// Общий эмиттер тела блока (фрагмент и vertex, SG18b): шапка с именем
/// графа, sidecar дефолтов пинов и Кана-эмиссия достижимого множества.
fn emit_body<'g>(
    ctx: &Codegen<'g>,
    graph: &ShaderGraph,
    header: String,
) -> Result<Vec<String>, SgError> {
    let mut lines = Vec::new();
    lines.push(header);
    // Sidecar переопределённых дефолтов пинов («Детали»): реверс-парсер
    // восстанавливает по ним точные значения, включая литералы, — в коде
    // литерал неотличим от константы-ноды, а комментарий однозначен.
    for (id, port, expr) in defaults_sidecar(graph) {
        lines.push(format!("    // graphon-default: {id} {port} = {expr}"));
    }
    // Топологический порядок — готовое множество выбирается по минимальному
    // id: генерация детерминирована при любом порядке узлов в файле.
    let mut emitted = BTreeSet::new();
    let mut ready: BTreeSet<u64> = ctx
        .reachable
        .iter()
        .copied()
        // Узлы тела цикла (SG12) эмитятся внутри for-блока своего Loop.
        .filter(|&id| !ctx.is_loop_body_node(&id) && ctx.deps_ready(id, &emitted))
        .collect();
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        let node = ctx.node(id);
        if matches!(node.kind, SgNodeKind::Loop { .. }) {
            // Много-стейтментная эмиссия цикла: var/for/свёртка + тело.
            lines.extend(ctx.loop_lines(id)?);
            for nid in ctx.loops[&id].region.iter() {
                emitted.insert(*nid);
            }
        } else if let SgNodeKind::FunctionCall {
            name,
            uid,
            path,
            args,
            rets,
        } = &node.kind
        {
            // Вызов функции (SG19): один вызов на ноду — `let sg{id}_c =
            // sg_fn_x(args);` + разбор полей по портам (несколько выходов),
            // единственный выход — сразу в let sg{id}_0.
            let _ = name;
            let fname =
                ctx.fn_names
                    .get(&(*uid, path.clone()))
                    .ok_or_else(|| SgError::FnMissing {
                        node: id,
                        path: path.clone(),
                    })?;
            let mut argv = Vec::with_capacity(args.len());
            for p in node.kind.inputs().iter() {
                argv.push(ctx.input_expr(id, p)?);
            }
            let call = format!("sg_fn_{fname}({})", argv.join(", "));
            if rets.len() > 1 {
                lines.push(format!("    let sg{id}_c = {call};"));
                for (i, r) in rets.iter().enumerate() {
                    lines.push(format!("    let sg{id}_{i} = sg{id}_c.{};", r.name));
                }
            } else {
                lines.push(format!("    let sg{id}_0 = {call};"));
            }
        } else {
            let node = ctx.node(id);
            for out_port in 0..node.kind.outputs().len() {
                let expr = ctx.out_expr(id, out_port)?;
                lines.push(format!("    let sg{id}_{out_port} = {expr};"));
            }
        }
        emitted.insert(id);
        for dep in ctx.dependents(id) {
            let dep = *dep;
            // SG25: само-рёбра цикла (prev → body/cont) делают цикл своим
            // же dependent'ом — уже эмитенное не переэмиссится.
            if ctx.reachable.contains(&dep)
                && !emitted.contains(&dep)
                && !ctx.is_loop_body_node(&dep)
                && ctx.deps_ready(dep, &emitted)
            {
                ready.insert(dep);
            }
        }
    }
    // Kahn выдал не всё достижимое множество → остаток зациклен.
    if emitted.len() != ctx.reachable.len() {
        let stuck = ctx
            .reachable
            .iter()
            .find(|id| !emitted.contains(*id))
            .copied()
            .unwrap();
        return Err(SgError::Cycle { node: stuck });
    }
    Ok(lines)
}

/// Регион тела узла [`SgNodeKind::Loop`] (SG12): узлы, эмитящиеся внутри
/// for-блока цикла, и их внешние зависимости (эмитятся до цикла).
struct LoopInfo {
    /// Узлы тела (предки портов body, кроме самого цикла; SG25 — все
    /// каналы + предикат cont).
    region: BTreeSet<u64>,
    /// Источники вне региона, от которых зависит тело: цикл ждёт их в Кана.
    external: BTreeSet<u64>,
    /// Каналы prev с реальными потребителями в теле (SG25): только для них
    /// эмитятся let'ы начала итерации.
    prev_used: BTreeSet<u32>,
}

/// Стадия кодогенерации (SG18b): фрагментный выход класса графа или
/// vertex-стадия (смещения вершин).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SgStage {
    Fragment,
    Vertex,
}

/// Контекст кодогенерации одного графа.
struct Codegen<'g> {
    nodes: BTreeMap<u64, &'g SgNode>,
    incoming: HashMap<(u64, u32), SgEdge>,
    /// Достижимое множество от выходной ноды (обратный обход).
    reachable: BTreeSet<u64>,
    /// Обратные списки Кана: источник → зависимые узлы.
    dependents: HashMap<u64, Vec<u64>>,
    /// Регионы циклов Loop (SG12) по id цикла.
    loops: BTreeMap<u64, LoopInfo>,
    /// ДИНАМИЧЕСКИЕ параметры в порядке uniform-страницы: сортировка по
    /// имени (индекс строки sg_params). Статические в страницу не входят.
    params: Vec<(&'g str, SgParamType)>,
    /// Значения статических параметров варианта (SG11b): имя → ≠0 = true.
    statics: BTreeMap<String, f32>,
    /// Имя сэмплера текстур в шаблоне: пост-шаблон биндит свой
    /// linear_sampler (g1b2), surface/glass — общий material_sampler (g0b4).
    sampler: &'static str,
    /// Константы в uniform-странице (SG17a): id ноды → (строка, суффикс
    /// чтения). Пустая карта — инлайн-литералы (экспорт/фолбэк сверх лимита).
    consts: HashMap<u64, (usize, &'static str)>,
    /// Класс графа — Compute (SG15): часть нод эмитит по-другому
    /// (ScreenSize читает глубину, scene_color в шаблоне нет).
    compute: bool,
    /// Планировщик функций (SG19): (uid, путь) → имя `sg_fn_*`; None —
    /// граф без функций (vertex-блок), вызов там недостижим.
    fn_names: HashMap<(u64, String), String>,
    /// Поверхностный набор кастомных параметров кадра (42a): смещения слов
    /// ноды «Параметры поверхности» резолвятся по нему.
    custom: &'g SgCustomParams,
    output_id: u64,
}

/// Мёртвые входы переключателей (SG11b/SG27d): StaticSwitch — одна из двух
/// веток, EnumSwitch — все, кроме выбранного индексом статика. Общая логика
/// достижимости (collect_reachable) и готовности к эмиссии (deps_ready) —
/// иначе мёртвая ветка прунит источник, а топосорт ждёт его вечно.
fn dead_switch_ports(kind: &SgNodeKind, statics: &BTreeMap<String, f32>) -> Vec<usize> {
    match kind {
        SgNodeKind::StaticSwitch { name } => {
            let on = statics.get(name).copied().unwrap_or(0.0) != 0.0;
            vec![if on { 1 } else { 0 }]
        }
        SgNodeKind::EnumSwitch { name, cases } => {
            let v = statics.get(name).copied().unwrap_or(0.0);
            let sel = (v as i64).clamp(0, cases.len().max(1) as i64 - 1) as usize;
            (0..cases.len()).filter(|&i| i != sel).collect()
        }
        _ => Vec::new(),
    }
}

/// Кастомный интерполятор (SG27g): поле выходной структуры + связка
/// нод VaryingOut/VaryingIn.
struct SgVarying {
    /// Валидированное WGSL-имя (поле `sg_v_<имя>`).
    name: String,
    ty: SgType,
    /// @location с 8; слотов 8..15 — восемь.
    loc: u32,
    /// Нода VaryingOut (источник значения).
    out_node: u64,
}

/// Имя интерполятора обязано быть ASCII-идентификатором WGSL — поле
/// встраивается в struct VsOutGBuffer без экранирования.
fn validate_wgsl_ident(node: u64, name: &str) -> Result<(), SgError> {
    let ok = !name.is_empty()
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !ok {
        return Err(SgError::BadVaryingName {
            node,
            name: name.to_string(),
        });
    }
    Ok(())
}

/// Компонент inter-stage на тип интерполятора (бюджет 36 из 60).
fn varying_comps(ty: SgType) -> u32 {
    match ty {
        SgType::Scalar => 1,
        SgType::Vec2 => 2,
        SgType::Vec3 => 3,
        SgType::Vec4 => 4,
        _ => 0,
    }
}

/// Реестр кастомных интерполяторов графа (SG27g): пары Out/In по имени,
/// валидация имён, float-типов, бюджета (8 слотов, 36 компонент).
/// VaryingOut без пары In валиден (пишется, но не читается фрагментом);
/// In без Out — ошибка кодогена.
fn collect_varyings(graph: &ShaderGraph) -> Result<Vec<SgVarying>, SgError> {
    let mut outs: BTreeMap<String, (SgType, u64)> = BTreeMap::new();
    let mut ins: Vec<(String, SgType, u64)> = Vec::new();
    for n in &graph.nodes {
        match &n.kind {
            SgNodeKind::VaryingOut { name, ty } => {
                validate_wgsl_ident(n.id, name)?;
                if !matches!(ty, SgType::Scalar | SgType::Vec2 | SgType::Vec3 | SgType::Vec4) {
                    return Err(SgError::VaryingBudget {
                        node: n.id,
                        reason: format!(
                            "интерполятор «{name}»: тип {} не поддержан (только f32/vec2f/vec3f/vec4f)",
                            ty.wgsl_name()
                        ),
                    });
                }
                if outs.insert(name.clone(), (*ty, n.id)).is_some() {
                    return Err(SgError::VaryingBudget {
                        node: n.id,
                        reason: format!("дубль интерполятора «{name}»"),
                    });
                }
            }
            SgNodeKind::VaryingIn { name, ty } => {
                validate_wgsl_ident(n.id, name)?;
                ins.push((name.clone(), *ty, n.id));
            }
            _ => {}
        }
    }
    for (name, _, in_id) in &ins {
        if !outs.contains_key(name) {
            return Err(SgError::UnknownVarying {
                node: *in_id,
                name: name.clone(),
            });
        }
    }
    let mut list = Vec::new();
    let mut loc = 8u32;
    let mut comps = 0u32;
    // Локации в порядке имён (каноничная раскладка).
    for (name, (out_ty, out_id)) in &outs {
        if let Some((_, in_ty, in_id)) = ins.iter().find(|(n, ..)| n == name) {
            if in_ty != out_ty {
                return Err(SgError::TypeMismatch {
                    node: *in_id,
                    port: format!("интерполятор «{name}»"),
                    want: *out_ty,
                    got: *in_ty,
                });
            }
        }
        let c = varying_comps(*out_ty);
        if loc > 15 || comps + c > 36 {
            return Err(SgError::VaryingBudget {
                node: *out_id,
                reason: format!(
                    "бюджет интерполяторов исчерпан (слотов 8, компонент 36; занято {}+{})",
                    loc - 8,
                    comps
                ),
            });
        }
        list.push(SgVarying {
            name: name.clone(),
            ty: *out_ty,
            loc,
            out_node: *out_id,
        });
        loc += 1;
        comps += c;
    }
    Ok(list)
}

/// Записи интерполяторов для vs-функций (SG27g): эмиссия входных выражений
/// вершинным контекстом (тот же Кана) + операторы `out.sg_v_<имя> = …;`.
/// Корней несколько: каждая нода VaryingOut (и VertexOutput, если есть).
fn varying_init_block(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    custom: &SgCustomParams,
) -> Result<Option<String>, SgError> {
    let graph = &crate::shader_graph::flatten(graph);
    let outs: Vec<&SgNode> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::VaryingOut { .. }))
        .collect();
    if outs.is_empty() {
        return Ok(None);
    }
    if graph.kind != SgKind::Surface {
        return Err(SgError::NodeKindForbidden {
            node: outs[0].id,
            reason: "кастомные интерполяторы доступны только surface-графам".into(),
        });
    }
    let ctx = Codegen::new_vertex_multi(graph, statics, inline_consts, custom)?;
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}» — кастомные интерполяторы (сгенерировано, не правится руками).",
            graph.name
        ),
    )?;
    let mut outs = outs;
    outs.sort_by(|a, b| {
        let (SgNodeKind::VaryingOut { name: an, .. }, SgNodeKind::VaryingOut { name: bn, .. }) =
            (&a.kind, &b.kind)
        else {
            unreachable!()
        };
        an.cmp(bn)
    });
    for n in outs {
        let SgNodeKind::VaryingOut { name, .. } = &n.kind else {
            unreachable!()
        };
        let expr = ctx.input_expr(n.id, &n.kind.inputs()[0])?;
        lines.push(format!("    out.sg_v_{name} = {expr};"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    Ok(Some(s))
}

impl<'g> Codegen<'g> {
    fn new(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        stage: SgStage,
        custom: &'g SgCustomParams,
    ) -> Result<Self, SgError> {
        Self::new_with_fns(
            graph,
            statics_checked,
            inline_consts,
            stage,
            &HashMap::new(),
            custom,
        )
    }

    fn new_with_fns(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        stage: SgStage,
        fn_names: &HashMap<(u64, String), String>,
        custom: &'g SgCustomParams,
    ) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        let (params, statics) = Self::build_param_tables(graph, statics_checked)?;
        let output_id = Self::find_output(graph, stage)?;
        let incoming = graph.incoming();
        let reachable = Self::collect_reachable(&nodes, &incoming, output_id, &statics)?;
        let (dependents, loops) = Self::build_topo(&nodes, &incoming, &reachable)?;
        Self::check_reachable(graph, &nodes, &reachable, &params, stage)?;
        Self::assemble(
            graph,
            nodes,
            params,
            statics,
            incoming,
            reachable,
            dependents,
            loops,
            output_id,
            fn_names,
            custom,
            inline_consts,
        )
    }

    /// Vertex-контекст с МНОГИМИ корнями (SG27g): каждая нода VaryingOut
    /// — корень достижимости; VertexOutput, если есть, — тоже (общая
    /// эмиссия входных выражений). Поле output_id формально — первый
    /// корень: финальной эмиссии ему не доверяют (записи строит
    /// varying_init_block по списку нод).
    fn new_vertex_multi(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        custom: &'g SgCustomParams,
    ) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        let (params, statics_map) = Self::build_param_tables(graph, statics_checked)?;
        let roots: Vec<u64> = nodes
            .values()
            .filter(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::VaryingOut { .. } | SgNodeKind::VertexOutput
                )
            })
            .map(|n| n.id)
            .collect();
        let incoming = graph.incoming();
        let mut reachable = BTreeSet::new();
        for r in &roots {
            reachable.extend(Self::collect_reachable(&nodes, &incoming, *r, &statics_map)?);
        }
        let (dependents, loops) = Self::build_topo(&nodes, &incoming, &reachable)?;
        Self::check_reachable(graph, &nodes, &reachable, &params, SgStage::Vertex)?;
        let output_id = *roots.first().expect("new_vertex_multi: корни есть");
        Self::assemble(
            graph,
            nodes,
            params,
            statics_map,
            incoming,
            reachable,
            dependents,
            loops,
            output_id,
            &HashMap::new(),
            custom,
            inline_consts,
        )
    }

    /// Общая сборка контекста после вычисления достижимого множества:
    /// константы страницы и сэмплер шаблона.
    #[allow(clippy::too_many_arguments)]
    fn assemble(
        graph: &'g ShaderGraph,
        nodes: BTreeMap<u64, &'g SgNode>,
        params: Vec<(&'g str, SgParamType)>,
        statics: BTreeMap<String, f32>,
        incoming: HashMap<(u64, u32), SgEdge>,
        reachable: BTreeSet<u64>,
        dependents: HashMap<u64, Vec<u64>>,
        loops: BTreeMap<u64, LoopInfo>,
        output_id: u64,
        fn_names: &HashMap<(u64, String), String>,
        custom: &'g SgCustomParams,
        inline_consts: bool,
    ) -> Result<Self, SgError> {
        // Константы в странице (SG17a): строки сразу после параметров,
        // порядок — по возрастанию id ([`ShaderGraph::buffered_consts`]).
        let consts: HashMap<u64, (usize, &'static str)> = if inline_consts {
            HashMap::new()
        } else {
            graph
                .buffered_consts()
                .into_iter()
                .enumerate()
                .map(|(i, (id, suffix, _))| (id, (MAX_SG_PARAMS + i, suffix)))
                .collect()
        };

        // Сэмплер текстур в шаблоне: пост-шаблон биндит свой linear_sampler
        // (g1b2), surface/glass — общий material_sampler (g0b4). Compute —
        // textureSample запрещён, сэмплерных нод нет (fragment_only) — имя
        // никогда не эмитится.
        let sampler = match graph.kind {
            SgKind::Post => "linear_sampler",
            SgKind::Compute => "linear_sampler",
            _ => "material_sampler",
        };
        Ok(Codegen {
            nodes,
            incoming,
            reachable,
            dependents,
            loops,
            params,
            statics,
            sampler,
            consts,
            compute: graph.kind == SgKind::Compute,
            fn_names: fn_names.clone(),
            custom,
            output_id,
        })
    }

    /// Таблица динамических параметров (uniform-страница, сортировка по
    /// имени) и карта статических значений варианта (≠0 = true). Кодоген
    /// может получить неканонизованный граф (превью панели) — сортирует сам.
    fn build_param_tables(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
    ) -> Result<(Vec<(&'g str, SgParamType)>, BTreeMap<String, f32>), SgError> {
        // Таблица параметров (SG8): кодоген может получить неканонизованный
        // граф (превью панели до сохранения) — сортирует сам. Статические
        // (SG11b) в страницу не входят — их индексация не нужна.
        let mut params: Vec<(&str, SgParamType)> = graph
            .params
            .iter()
            .filter(|p| !p.is_static)
            .map(|p| (p.name.as_str(), p.default.ty()))
            .collect();
        params.sort_by(|a, b| a.0.cmp(b.0));
        if params.len() > MAX_SG_PARAMS {
            return Err(SgError::BadParams {
                reason: format!("параметров {}, лимит {MAX_SG_PARAMS}", params.len()),
            });
        }
        for (i, &(name, _)) in params.iter().enumerate() {
            if i + 1 < params.len() && params[i + 1].0 == name {
                return Err(SgError::BadParams {
                    reason: format!("дубль имени «{name}»"),
                });
            }
        }
        // Значения статов варианта: оверрайд уже выбран вызывающим
        // (resolve_statics), здесь — только скалярная проекция (≠0 = true).
        let mut statics = BTreeMap::new();
        for p in &graph.params {
            if !p.is_static {
                continue;
            }
            let v = match statics_checked.get(&p.name) {
                Some(v) => v.clone(),
                None => p.default.clone(),
            };
            let x = match v {
                SgParamValue::Scalar(x) => x,
                // Проекция не-скалярных типов на условие переключателя:
                // целое/флаг честные, векторы/цвет/текстура — всегда off
                // (переключаться вектором нет смысла, но граф валиден).
                SgParamValue::Int(x) => {
                    // SG27d: enum-стат — индекс обязан попадать в варианты.
                    if let Some(opts) = &p.options {
                        if x.0 < 0 || x.0 as usize >= opts.len() {
                            return Err(SgError::BadParams {
                                reason: format!(
                                    "стат «{}» — индекс {} вне вариантов (0..{})",
                                    p.name,
                                    x.0,
                                    opts.len()
                                ),
                            });
                        }
                    }
                    x.0 as f32
                }
                SgParamValue::Bool(b) => {
                    if b {
                        1.0
                    } else {
                        0.0
                    }
                }
                SgParamValue::Vec2(_) => 0.0,
                SgParamValue::Vec3(_) => 0.0,
                SgParamValue::Color(_) => 0.0,
                SgParamValue::Texture(_) => 0.0,
            };
            if !x.is_finite() {
                return Err(SgError::BadParams {
                    reason: format!("стат «{}» — NaN/∞", p.name),
                });
            }
            statics.insert(p.name.clone(), x);
        }
        for p in &graph.params {
            let finite = match &p.default {
                SgParamValue::Scalar(v) => v.is_finite(),
                SgParamValue::Int(_) | SgParamValue::Bool(_) => true,
                SgParamValue::Vec2(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Vec3(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Color(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Texture(_) => true,
            };
            if !finite {
                return Err(SgError::BadParams {
                    reason: format!("дефолт «{}» — NaN/∞", p.name),
                });
            }
        }
        Ok((params, statics))
    }

    /// Выходная нода корневой стадии (SG18b): фрагментная — ровно одна по
    /// классу графа; vertex-стадия — ровно одна нода VertexOutput (её
    /// наличие проверяет vertex_block до вызова), только surface-графы.
    fn find_output(graph: &ShaderGraph, stage: SgStage) -> Result<u64, SgError> {
        let out_kind = match stage {
            SgStage::Fragment => match graph.kind {
                SgKind::Surface => SgNodeKind::SurfaceOutput,
                SgKind::Glass => SgNodeKind::GlassOutput,
                SgKind::Post => SgNodeKind::PostOutput,
                SgKind::Sky => SgNodeKind::SkyOutput,
                SgKind::Compute => SgNodeKind::ComputeOutput,
                SgKind::Function => SgNodeKind::FunctionOutput {
                    outputs: Vec::new(),
                },
                // Свободный граф (SG20a) шаблонным кодогеном не генерится;
                // рукав — чтобы матч был полным.
                SgKind::Free => SgNodeKind::FreeOutput {
                    outputs: Vec::new(),
                },
            },
            SgStage::Vertex => SgNodeKind::VertexOutput,
        };
        let output_id = graph
            .nodes
            .iter()
            .filter(|n| std::mem::discriminant(&n.kind) == std::mem::discriminant(&out_kind))
            .map(|n| n.id)
            .collect::<Vec<_>>();
        if output_id.len() != 1 {
            return Err(SgError::OutputCount {
                found: output_id.len(),
            });
        }
        let output_id = output_id[0];
        Ok(output_id)
    }

    /// Достижимое множество от выхода (обратный DFS): мёртвая ветка
    /// StaticSwitch не обходит своих предков (SG11b).
    fn collect_reachable(
        nodes: &BTreeMap<u64, &'g SgNode>,
        incoming: &HashMap<(u64, u32), SgEdge>,
        output_id: u64,
        statics: &BTreeMap<String, f32>,
    ) -> Result<BTreeSet<u64>, SgError> {
        // Валидность рёбер + достижимость (обратный DFS от выхода).
        let mut reachable = BTreeSet::new();
        let mut stack = vec![output_id];
        while let Some(id) = stack.pop() {
            if !reachable.insert(id) {
                continue;
            }
            let kind = &nodes.get(&id).expect("reachable: узел графа").kind;
            // Мёртвые ветки переключателей не достигаются (SG11b/SG27d).
            let dead = dead_switch_ports(kind, statics);
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if dead.contains(&port_idx) {
                    continue;
                }
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    if nodes.get(&e.from_node).is_none()
                        || (e.from_port as usize) >= nodes[&e.from_node].kind.output_count()
                    {
                        return Err(SgError::BadEdge { edge: *e });
                    }
                    stack.push(e.from_node);
                }
            }
            // Переопределения дефолтов пинов (SG19c): финалы-выражения
            // рукописных функций ссылаются на узлы sg{d}_{p} — их
            // зависимости тоже достижимы (шаблонные дефолты глобальны).
            for expr in nodes[&id].defaults.values() {
                for dep in scan_sg_refs(expr) {
                    if nodes.contains_key(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }
        Ok(reachable)
    }

    /// Обратные списки Кана по достижимому множеству + регионы циклов
    /// Loop (SG12) с их валидацией.
    fn build_topo(
        nodes: &BTreeMap<u64, &'g SgNode>,
        incoming: &HashMap<(u64, u32), SgEdge>,
        reachable: &BTreeSet<u64>,
    ) -> Result<(HashMap<u64, Vec<u64>>, BTreeMap<u64, LoopInfo>), SgError> {
        // Обратные списки для Кана (только по достижимым).
        let mut dependents: HashMap<u64, Vec<u64>> = HashMap::new();
        for &id in reachable {
            let kind = &nodes[&id].kind;
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    dependents.entry(e.from_node).or_default().push(id);
                }
            }
            // Дефолт-зависимости (SG19c): override-выражения ссылаются на
            // узлы — источник должен эмититься раньше потребителя.
            for dep in nodes[&id].defaults.values().flat_map(|e| scan_sg_refs(e)) {
                if reachable.contains(&dep) {
                    dependents.entry(dep).or_default().push(id);
                }
            }
        }
        // Регионы циклов (SG12; SG25 — регион по ВСЕМ каналам body). Тело
        // Loop — предки портов body_k (2+2k). Валидации: вложенных Loop нет;
        // узел тела не потребляется снаружи (его let живёт только внутри
        // for-блока); index и prev читает только тело; внешняя зависимость
        // тела — не узел чужого региона (чужой let тоже скоупится чужим
        // for-блоком).
        let mut loops: BTreeMap<u64, LoopInfo> = BTreeMap::new();
        for &loop_id in reachable.iter() {
            if !matches!(nodes[&loop_id].kind, SgNodeKind::Loop { .. }) {
                continue;
            }
            let n = nodes[&loop_id].kind.loop_accs();
            let breakable = nodes[&loop_id].kind.loop_breakable();
            let mut region: BTreeSet<u64> = BTreeSet::new();
            let mut external: BTreeSet<u64> = BTreeSet::new();
            // Корни региона: body всех каналов + cont (его let читается
            // строкой break внутри for-блока — тоже тело).
            let mut roots: Vec<u64> = (0..n)
                .filter_map(|k| incoming.get(&(loop_id, 2 + 2 * k)).map(|e| e.from_node))
                .collect();
            if breakable {
                if let Some(e) = incoming.get(&(loop_id, 1 + 2 * n)) {
                    roots.push(e.from_node);
                }
            }
            for root in roots {
                let mut stack = vec![root];
                while let Some(id) = stack.pop() {
                    if id == loop_id || !reachable.contains(&id) || !region.insert(id) {
                        continue;
                    }
                    if matches!(nodes[&id].kind, SgNodeKind::Loop { .. }) {
                        return Err(SgError::LoopNested { node: id });
                    }
                    for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                        if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                            stack.push(e2.from_node);
                        }
                    }
                }
            }
            for &id in &region {
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                        // Выходы самого цикла (index/prev) существуют внутри
                        // for-блока, внешними не считаются.
                        if e2.from_node != loop_id && !region.contains(&e2.from_node) {
                            external.insert(e2.from_node);
                        }
                    }
                }
                for &dep in dependents.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
                    if dep != loop_id && !region.contains(&dep) {
                        return Err(SgError::LoopBodyLeak {
                            node: id,
                            loop_node: loop_id,
                        });
                    }
                }
            }
            // Потребители index (порт N) и prev (порты N+1..2N) — только
            // узлы тела (SG25: prev-let живёт внутри for-блока). Само-рёбра
            // цикла (например, prev → cont) легальны: читают внутри тела —
            // и учитывают канал как используемый.
            let index_port = n;
            let mut prev_used: BTreeSet<u32> = BTreeSet::new();
            for &id in reachable {
                if id == loop_id {
                    continue;
                }
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                        if e2.from_node != loop_id {
                            continue;
                        }
                        if e2.from_port == index_port && !region.contains(&id) {
                            return Err(SgError::LoopIndexLeak {
                                node: id,
                                loop_node: loop_id,
                            });
                        }
                        if e2.from_port > index_port {
                            if !region.contains(&id) {
                                return Err(SgError::LoopPrevLeak {
                                    node: id,
                                    loop_node: loop_id,
                                });
                            }
                            prev_used.insert(e2.from_port - index_port - 1);
                        }
                    }
                }
            }
            // Само-рёбра prev → (cont/init/body): тоже использование prev.
            for (key, e) in incoming.iter() {
                if e.from_node == loop_id && key.0 == loop_id && e.from_port > index_port {
                    prev_used.insert(e.from_port - index_port - 1);
                }
            }
            loops.insert(
                loop_id,
                LoopInfo {
                    region,
                    external,
                    prev_used,
                },
            );
        }
        // Внешняя зависимость тела не может быть узлом другого региона:
        // тот let тоже живёт внутри чужого for-блока.
        for (&loop_id, info) in &loops {
            for &ext in &info.external {
                for (&other, other_info) in &loops {
                    if other != loop_id && other_info.region.contains(&ext) {
                        return Err(SgError::LoopBodyLeak {
                            node: ext,
                            loop_node: other,
                        });
                    }
                }
            }
        }
        Ok((dependents, loops))
    }

    /// Константы не проходят через out_expr (без let) — конечность
    /// проверяем сканом достижимого множества. Узлы-параметры (SG8)
    /// сверяются с таблицей: имя объявлено, тип совпадает.
    fn check_reachable(
        graph: &ShaderGraph,
        nodes: &BTreeMap<u64, &'g SgNode>,
        reachable: &BTreeSet<u64>,
        params: &[(&str, SgParamType)],
        stage: SgStage,
    ) -> Result<(), SgError> {
        // Константы не проходят через out_expr (без let) — конечность
        // проверяем сканом достижимого множества. Узлы-параметры (SG8)
        // сверяются с таблицей: имя объявлено, тип совпадает.
        for &id in reachable {
            let kind = &nodes[&id].kind;
            // Стадия/класс ноды против стадии кодогенерации (SG15/SG18b):
            // ошибка здесь, а не невнятный текст naga на ровно том же месте.
            let reason = if stage == SgStage::Vertex {
                // Vertex-цепочка: строгий whitelist — производные (textureSample,
                // dpdx) в vertex запрещены WGSL, экранных ресурсов у vs нет.
                if kind.vertex_allowed() {
                    None
                } else {
                    Some("нода недоступна в vertex-стадии (текстуры, освещение, экран — только фрагмент)".to_string())
                }
            } else if graph.kind == SgKind::Compute && kind.fragment_only() {
                Some("нода недоступна в compute-графе".to_string())
            } else if graph.kind != SgKind::Compute && kind.compute_only() {
                Some("нода доступна только в compute-графе".to_string())
            } else if kind.vertex_only() {
                Some("нода vertex-стадии — подключай её к «Вершина (выход)»".to_string())
            } else if matches!(kind, SgNodeKind::TangentWorld) && graph.kind != SgKind::Surface {
                Some("тангент (мир) есть только у surface-графов".to_string())
            } else if matches!(kind, SgNodeKind::SurfaceParameters { .. })
                && graph.kind != SgKind::Surface
            {
                // 42a: буфер блоков биндит только geometry-группа surface-
                // пайплайнов; glass/post/compute классов в v1 нет.
                Some("параметры поверхности доступны только surface-графам".to_string())
            } else if matches!(kind, SgNodeKind::MaterialParameters { .. })
                && graph.kind != SgKind::Surface
            {
                // 42b: тот же буфер geometry-группы; стекло/пост — позже.
                Some("параметры материала доступны только surface-графам".to_string())
            } else if matches!(
                kind,
                SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. }
            ) && graph.kind != SgKind::Surface
            {
                // SG26f: массив sg_env_tex биндит geometry-sg группа; у
                // стекла слота нет (добавить в bgl_glass_sg по потребности).
                Some("окружение (equirect) доступно только surface-графам".to_string())
            } else if matches!(
                kind,
                SgNodeKind::VaryingOut { .. } | SgNodeKind::VaryingIn { .. }
            ) && graph.kind != SgKind::Surface
            {
                // SG27g: varying'и объявляет только mesh.wgsl (маркеры
                // %SG_VSOUT_*%); glass/post/compute шаблоны не трогаем.
                Some("кастомные интерполяторы доступны только surface-графам".to_string())
            } else if kind.sky_only() && graph.kind != SgKind::Sky {
                Some("направление неба доступно только sky-графам".to_string())
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(SgError::NodeKindForbidden { node: id, reason });
            }
            match kind {
                SgNodeKind::ConstantScalar { value } if !value.is_finite() => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantColor { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantVec2 { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                // Градиент (SG26d): минимум 2 ключа (иначе кусочная схема
                // вырождается), лимит MAX_GRADIENT_KEYS, значения конечны.
                SgNodeKind::Gradient { keys }
                    if keys.len() < 2
                        || keys.len() > crate::shader_graph::MAX_GRADIENT_KEYS
                        || keys.iter().any(|k| k.iter().any(|v| !v.is_finite())) =>
                {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::NamedConst { name, ty } => {
                    // Константа графа (SG22e): имя обязано быть в таблице;
                    // в графах-функциях констант нет (своя таблица не
                    // редактируется, константы родителя не видны).
                    if graph.kind == SgKind::Function {
                        return Err(SgError::UnknownConst {
                            node: id,
                            name: name.clone(),
                        });
                    }
                    let ok = graph
                        .consts
                        .iter()
                        .any(|c| &c.name == name && SgConst::allowed(&c.value) && c.ty == *ty);
                    if !ok {
                        return Err(SgError::UnknownConst {
                            node: id,
                            name: name.clone(),
                        });
                    }
                }
                SgNodeKind::ParamScalar { name } => {
                    Self::check_param(params, id, name, SgParamType::Scalar)?;
                }
                SgNodeKind::ParamInt { name } => {
                    Self::check_param(params, id, name, SgParamType::Int)?;
                }
                SgNodeKind::ParamBool { name } => {
                    Self::check_param(params, id, name, SgParamType::Bool)?;
                }
                SgNodeKind::ParamVec2 { name } => {
                    Self::check_param(params, id, name, SgParamType::Vec2)?;
                }
                SgNodeKind::ParamVec3 { name } => {
                    Self::check_param(params, id, name, SgParamType::Vec3)?;
                }
                SgNodeKind::ParamColor { name } => {
                    Self::check_param(params, id, name, SgParamType::Color)?;
                }
                SgNodeKind::ParamTexture { name, .. } => {
                    Self::check_param(params, id, name, SgParamType::Texture)?;
                }
                SgNodeKind::StaticSwitch { name } => {
                    // Переключатель смотрит на СТАТИЧЕСКИЙ параметр.
                    if !graph.params.iter().any(|p| p.is_static && &p.name == name) {
                        return Err(SgError::BadParam {
                            node: id,
                            name: name.clone(),
                            reason: "нет статического параметра с таким именем".into(),
                        });
                    }
                }
                SgNodeKind::FunctionCall { path, .. } => {
                    // Вызов функции (SG19): surface-корни и тела других
                    // функций (.gsf); путь обязателен. Параметры/статика
                    // самой функции запрещены (страница sg_params —
                    // принадлежность потребителя).
                    if !matches!(graph.kind, SgKind::Surface | SgKind::Function) {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: "вызов функции доступен только surface-графам".into(),
                        });
                    }
                    if path.is_empty() {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: "у вызова функции не указан путь к .gsf".into(),
                        });
                    }
                }
                _ => {}
            }
        }
        // Тело функции (.gsf, SG19): параметров быть не должно — страница
        // uniform принадлежит графу-потребителю.
        if graph.kind == SgKind::Function && !graph.params.is_empty() {
            return Err(SgError::BadParams {
                reason: "параметры в графах-функциях (.gsf) не поддерживаются — \
                         заводи аргументы нодой «Вход функции»"
                    .into(),
            });
        }
        Ok(())
    }
    /// Параметр объявлен и его тип совпадает с ожиданием узла.
    fn check_param(
        params: &[(&str, SgParamType)],
        node: u64,
        name: &str,
        want: SgParamType,
    ) -> Result<(), SgError> {
        match params.iter().find(|(n, _)| *n == name) {
            None => Err(SgError::BadParam {
                node,
                name: name.to_string(),
                reason: "не объявлен в таблице params".into(),
            }),
            Some(&(_, got)) if got != want => Err(SgError::BadParam {
                node,
                name: name.to_string(),
                reason: format!("в таблице {got}, узел ждёт {want}"),
            }),
            Some(_) => Ok(()),
        }
    }

    fn node(&self, id: u64) -> &'g SgNode {
        *self.nodes.get(&id).expect("node: узел графа")
    }

    /// Узел принадлежит телу какого-нибудь Loop (эмитится внутри for-блока,
    /// в общий топ-порядок не попадает).
    fn is_loop_body_node(&self, id: &u64) -> bool {
        self.loops.values().any(|info| info.region.contains(id))
    }

    /// Зависимости узла (источники подключённых рёбер) в достижимом множестве.
    /// У StaticSwitch (SG11b) мёртвая ветка не требуется — её подграф не
    /// эмитится вовсе. У Loop (SG12) тело не считается: оно эмитится вместе
    /// с циклом; ждём count/init-каналы и внешние зависимости тела (SG25:
    /// источник cont снаружи региона — тоже ждём, внутри — эмитится в теле).
    fn deps_ready(&self, id: u64, done: &BTreeSet<u64>) -> bool {
        let kind = &self.nodes[&id].kind;
        if let SgNodeKind::Loop {
            accs, breakable, ..
        } = kind
        {
            let info = &self.loops[&id];
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            // count (0) + init-каналы (1+2k).
            for port in std::iter::once(0u32).chain((0..n).map(|k| 1 + 2 * k)) {
                if let Some(e) = self.incoming.get(&(id, port)) {
                    if !done.contains(&e.from_node) {
                        return false;
                    }
                }
            }
            if *breakable {
                if let Some(e) = self.incoming.get(&(id, 1 + 2 * n)) {
                    let internal = e.from_node == id || info.region.contains(&e.from_node);
                    if !internal && !done.contains(&e.from_node) {
                        return false;
                    }
                }
            }
            return info.external.iter().all(|d| done.contains(d));
        }
        let dead = dead_switch_ports(kind, &self.statics);
        let edges_ok = kind.inputs().iter().enumerate().all(|(port_idx, _)| {
            if dead.contains(&port_idx) {
                return true;
            }
            match self.incoming.get(&(id, port_idx as u32)) {
                Some(e) => done.contains(&e.from_node),
                None => true,
            }
        });
        // Переопределения дефолтов (SG19c): выражения ссылаются на узлы
        // sg{d}_{p} — они тоже зависимости порядка эмиссии.
        let defaults_ok = self.nodes[&id]
            .defaults
            .values()
            .flat_map(|e| scan_sg_refs(e))
            .all(|dep| done.contains(&dep));
        edges_ok && defaults_ok
    }

    fn dependents(&self, id: u64) -> &[u64] {
        self.dependents
            .get(&id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Тип выхода (узел, порт) с учётом полиморфных нод.
    fn out_type(&self, id: u64, port: u32) -> SgType {
        let node = self.node(id);
        match &node.kind {
            // Константы: тип из вида (инлайнятся без let).
            SgNodeKind::ConstantScalar { .. } => SgType::Scalar,
            SgNodeKind::ConstantColor { .. } => SgType::Vec3,
            SgNodeKind::ConstantVec2 { .. } => SgType::Vec2,
            // Константа графа (SG22e): тип из узла (таблица может смениться
            // независимо — кодоген сверяет отдельно). Базы без портов
            // (i/u/h) показываются float-портом той же ширины — чтение
            // кастуется в src_expr.
            SgNodeKind::NamedConst { ty, .. } => match ty {
                SgParamType::Scalar | SgParamType::Int | SgParamType::U32 | SgParamType::F16 => {
                    SgType::Scalar
                }
                SgParamType::Bool => SgType::Bool,
                SgParamType::Vec2 => SgType::Vec2,
                SgParamType::Vec3 => SgType::Vec3,
                // Цвет — vec4f (не как ParamColor: имя уже типизировано).
                SgParamType::Color => SgType::Vec4,
                SgParamType::IVec2 | SgParamType::UVec2 | SgParamType::HVec2 => SgType::Vec2,
                SgParamType::IVec3 | SgParamType::UVec3 | SgParamType::HVec3 => SgType::Vec3,
                SgParamType::IVec4 | SgParamType::UVec4 | SgParamType::HVec4 => SgType::Vec4,
                SgParamType::BVec2 => SgType::BoolVec2,
                SgParamType::BVec3 => SgType::BoolVec3,
                SgParamType::BVec4 => SgType::BoolVec4,
                SgParamType::Texture => SgType::Scalar,
            },
            // Кастомные параметры (42a/42b): все выходы — скаляры.
            SgNodeKind::SurfaceParameters { .. } | SgNodeKind::MaterialParameters { .. } => {
                SgType::Scalar
            }
            // Полиморфная арифметика/функции: доминирующий тип входов.
            // SG11b: тип переключателя — тип ВЫБРАННОЙ ветки (мёртвая не
            // считается).
            SgNodeKind::StaticSwitch { name } => {
                let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
                let port = if on { 0 } else { 1 };
                let p = node.kind.inputs()[port].clone();
                self.input_type(id, port as u32, &p)
            }
            // Рерут: тип = тип входа (через ребро; цепочки рерутов
            // резолвятся рекурсивно). Без ребра — скаляр-заглушка.
            SgNodeKind::Reroute => {
                let p = node.kind.inputs()[0].clone();
                self.input_type(id, 0, &p)
            }
            // SG10a: Dot/Length — вход доминирует, выход всегда скаляр.
            // SG13a: Distance — то же (расстояние между точками любой ширины).
            SgNodeKind::Dot | SgNodeKind::Length | SgNodeKind::Distance => SgType::Scalar,
            // SG13b: логика — ширина булевого результата = доминирующая
            // ширина входов; Select возвращает float ширины a/b.
            SgNodeKind::Compare { .. } | SgNodeKind::And | SgNodeKind::Or => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate() {
                    w = w.max(self.input_type(id, i as u32, p).width());
                }
                SgType::bool_of(w)
            }
            SgNodeKind::Select => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate().take(2) {
                    w = w.max(self.input_type(id, i as u32, p).width());
                }
                SgType::from_width(w)
            }
            // SG26c: детекторы NaN/∞ — bool той же ширины, что вход.
            SgNodeKind::IsNaN | SgNodeKind::IsInfinite => {
                SgType::bool_of(self.input_type(id, 0, &node.kind.inputs()[0]).width())
            }
            SgNodeKind::Not => self.input_type(id, 0, &node.kind.inputs()[0]),
            SgNodeKind::Any | SgNodeKind::All => SgType::Bool,
            // Свизл (SG13c): ширина выхода = длина маски (валидность маски —
            // в out_expr; здесь только ширина, битые маски дают Scalar).
            SgNodeKind::Swizzle { mask } => SgType::from_width(
                mask.chars()
                    .filter(|c| c.is_ascii_alphabetic())
                    .count()
                    .max(1),
            ),
            // SG12/SG25: тип аккумулятора канала = тип его init-порта
            // (`var acc_k = init_k`); prev — тот же аккумулятор, index —
            // скаляр. Доминанта тела тут циклична (тело читает prev) —
            // сплат тела до ширины аккумулятора делает loop_lines.
            SgNodeKind::Loop { accs, .. } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                if port == n {
                    SgType::Scalar
                } else {
                    let k = if port < n { port } else { port - n - 1 };
                    let pi = 1 + 2 * k;
                    self.input_type(id, pi, &node.kind.inputs()[pi as usize])
                }
            }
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
            | SgNodeKind::Step
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel
            | SgNodeKind::SawtoothWave
            | SgNodeKind::SquareWave
            | SgNodeKind::TriangleWave => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate() {
                    let t = self.input_type(id, i as u32, p);
                    w = w.max(t.width());
                }
                SgType::from_width(w)
            }
            _ => node.kind.outputs()[port as usize],
        }
    }

    /// Тип значения на входе: подключённого ребра либо порта по умолчанию.
    fn input_type(&self, id: u64, port: u32, decl: &SgPortVal) -> SgType {
        match self.incoming.get(&(id, port)) {
            Some(e) => self.out_type(e.from_node, e.from_port),
            None => decl.ty,
        }
    }

    /// Выражение источника ребра: константы — чтение uniform-страницы
    /// (SG17a) либо литерал (инлайн-фолбэк/экспорт), остальные — ссылка
    /// на let sg{id}_{порт}. Чтение index цикла (SG12) — переменная
    /// for-блока: f32(sg{id}_i), валидно только в теле (скоуп проверяет
    /// Codegen::new, LoopIndexLeak).
    fn src_expr(&self, e: SgEdge) -> String {
        match &self.node(e.from_node).kind {
            kind @ (SgNodeKind::ConstantScalar { .. }
            | SgNodeKind::ConstantColor { .. }
            | SgNodeKind::ConstantVec2 { .. }) => {
                // Литерал здесь заморозил бы значение при живом structure_key:
                // смена константы меняет страницу, а не код.
                self.const_read(e.from_node)
                    .unwrap_or_else(|| kind.expr_constant().expect("константная нода"))
            }
            // Константа графа (SG22e): голое имя (объявление — шапка модуля).
            // Базы без float-портов (i/u/h) приводятся к типу порта: WGSL
            // не конвертирует i32/u32/f16 неявно (заодно чинит Int-константу,
            // литерал которой в float-выражении naga отверг бы).
            SgNodeKind::NamedConst { name, ty } => match ty {
                SgParamType::Scalar
                | SgParamType::Vec2
                | SgParamType::Vec3
                | SgParamType::Color
                | SgParamType::Bool
                | SgParamType::BVec2
                | SgParamType::BVec3
                | SgParamType::BVec4 => name.clone(),
                SgParamType::Int | SgParamType::U32 | SgParamType::F16 => {
                    format!("f32({name})")
                }
                SgParamType::IVec2 | SgParamType::UVec2 | SgParamType::HVec2 => {
                    format!("vec2f({name})")
                }
                SgParamType::IVec3 | SgParamType::UVec3 | SgParamType::HVec3 => {
                    format!("vec3f({name})")
                }
                SgParamType::IVec4 | SgParamType::UVec4 | SgParamType::HVec4 => {
                    format!("vec4f({name})")
                }
                SgParamType::Texture => name.clone(),
            },
            // Цикл (SG12/SG25): out_k — let свёртки (легаси sgN_0 при одном
            // канале), index — переменная for-блока, prev_k — let начала
            // итерации (скоуп проверяет Codegen::new — LoopIndex/PrevLeak).
            SgNodeKind::Loop { accs, .. } => {
                let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                let p = e.from_port;
                if p == n {
                    format!("f32(sg{}_i)", e.from_node)
                } else if p > n {
                    format!("sg{}_prev{}", e.from_node, p - n - 1)
                } else if n == 1 {
                    format!("sg{}_0", e.from_node)
                } else {
                    format!("sg{}_out{}", e.from_node, p)
                }
            }
            _ => format!("sg{}_{}", e.from_node, e.from_port),
        }
    }

    /// Выражение входа: константа-литерал / ссылка на let источника либо
    /// дефолт порта. Для типизированных нод скаляр-источник сплатится до
    /// типа порта; вектор несовместимого типа — ошибка. Полиморфные ноды
    /// сплатятся позже, до доминирующего типа (см. [`Codegen::out_expr`]).
    fn input_expr(&self, id: u64, port: &SgPortVal) -> Result<String, SgError> {
        let port_idx = self
            .node(id)
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == port.name)
            .expect("input_expr: порт есть в таблице") as u32;
        match self.incoming.get(&(id, port_idx)) {
            Some(e) => {
                let src = self.src_expr(*e);
                // Полиморфные ноды принимают любой тип (доминирующий
                // выводится в out_expr); типизированные проверяют строго.
                // У Loop (SG12) init/body — любой тип (сплат до доминирующего
                // в loop_lines), count остаётся строгим скаляром.
                if self.is_polymorphic(&self.node(id).kind)
                    || matches!(
                        &self.node(id).kind,
                        SgNodeKind::Loop { .. } if port.name != "count"
                    )
                {
                    return Ok(src);
                }
                let got = self.out_type(e.from_node, e.from_port);
                if got == port.ty {
                    return Ok(src);
                }
                if got == SgType::Scalar && port.ty != SgType::Scalar {
                    return Ok(splat(&src, got, port.ty));
                }
                // Float-векторы разной ширины — неявная конвертация
                // (coerce_vector); булево семейство и vec→scalar строги.
                if !got.is_bool() && got != SgType::Scalar && port.ty != SgType::Scalar {
                    return Ok(coerce_vector(&src, got, port.ty));
                }
                Err(SgError::TypeMismatch {
                    node: id,
                    port: port.name.clone(),
                    want: port.ty,
                    got,
                })
            }
            None => Ok(self.input_default(id, port)),
        }
    }

    /// Дефолт входа без ребра: переопределение ноды (`defaults`, панель
    /// «Детали») или статический дефолт портовой таблицы.
    fn input_default(&self, id: u64, port: &SgPortVal) -> String {
        match self.node(id).defaults.get(port.name.as_str()) {
            Some(expr) => expr.clone(),
            None => port.default.clone(),
        }
    }

    fn is_polymorphic(&self, kind: &SgNodeKind) -> bool {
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
                | SgNodeKind::Dpdx
                | SgNodeKind::Dpdy
                | SgNodeKind::Fwidth
                | SgNodeKind::Distance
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
                | SgNodeKind::IsNaN
                | SgNodeKind::IsInfinite
                | SgNodeKind::SawtoothWave
                | SgNodeKind::SquareWave
                | SgNodeKind::TriangleWave
                | SgNodeKind::Reroute
        )
    }

    /// Чтение кастомного параметра (42a поверхностного набора, 42b
    /// материального). Слова 0..4 — built-in идентификаторы снапшота,
    /// дальше — параметры набора layout'а кадра (смещение по имени; нет
    /// имени — ошибка варианта). u32/i32-слова конвертируются в скаляр
    /// биткастом — система типов графа float-only.
    fn custom_param_expr(&self, id: u64, port: u32, surface: bool) -> Result<String, SgError> {
        const BUILTINS: [&str; 4] = ["object_id", "surface_index", "instance", "material_slot"];
        let buffer = if surface {
            "sg_surface_params"
        } else {
            "sg_material_params"
        };
        let rows = self.custom.block_rows_of(surface);
        let read_word = move |word: u32| {
            let comp = ["x", "y", "z", "w"][(word % 4) as usize];
            format!("{buffer}[in.obj * {rows} + {}].{comp}", word / 4)
        };
        if let Some(builtin) = BUILTINS.get(port as usize) {
            let word = BUILTINS.iter().position(|b| b == builtin).unwrap() as u32;
            return Ok(format!("f32({})", read_word(word)));
        }
        let (SgNodeKind::SurfaceParameters { params } | SgNodeKind::MaterialParameters { params }) =
            &self.node(id).kind
        else {
            return Ok(String::new());
        };
        let pin = params
            .get(port as usize - BUILTINS.len())
            .ok_or_else(|| SgError::BadParam {
                node: id,
                name: format!("выход {port}"),
                reason: "порт вне снапшота параметров ноды".into(),
            })?;
        let (word, kind) =
            self.custom
                .word_of(&pin.name, surface)
                .ok_or_else(|| SgError::BadParam {
                    node: id,
                    name: pin.name.clone(),
                    reason: "нет в layout кастомных параметров проекта («Мир») — пересоздай ноду"
                        .into(),
                })?;
        let raw = read_word(word);
        Ok(match kind {
            SgCustomKind::F32 => format!("bitcast<f32>({raw})"),
            SgCustomKind::I32 => format!("f32(bitcast<i32>({raw}))"),
            SgCustomKind::U32 => format!("f32({raw})"),
        })
    }

    /// Выражение выхода (узел, порт) с проверкой типов входов.
    fn out_expr(&self, id: u64, out_port: usize) -> Result<String, SgError> {
        let node = self.node(id);
        // Узлы-параметры (SG8): чтение из uniform-страницы кадра. Индекс
        // строки — позиция имени в отсортированной таблице.
        match &node.kind {
            SgNodeKind::SurfaceParameters { .. } => {
                return self.custom_param_expr(id, out_port as u32, true);
            }
            SgNodeKind::MaterialParameters { .. } => {
                return self.custom_param_expr(id, out_port as u32, false);
            }
            // Целое (SG22a) читается как f32: страница хранит значение в .x
            // (значения < 2²⁴ точны); «целость» живёт только в редакторе —
            // выражение совпадает со скалярным параметром.
            SgNodeKind::ParamScalar { name } | SgNodeKind::ParamInt { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].x"));
            }
            // Флаг (SG22a): выход bool — годится в And/Or/Select/StaticSwitch.
            SgNodeKind::ParamBool { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].x > 0.5"));
            }
            SgNodeKind::ParamVec2 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].xy"));
            }
            SgNodeKind::ParamVec3 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].xyz"));
            }
            SgNodeKind::ParamColor { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].rgb"));
            }
            SgNodeKind::ParamTexture { name, clamp } => {
                let i = self.param_slot(name, id)?;
                let uv = self.input_expr(id, &node.kind.inputs()[0])?;
                // Строка параметра: x = слой (положительный), y = 1 — карта
                // в ЛИНЕЙНОМ data-массиве (44b), 0 — в цветном sRGB. Оба
                // сэмпла обязаны выполняться (textureSample в uniform
                // control flow), поэтому слой КАЖДОЙ ветки клампится к
                // числу слоёв СВОЕГО массива: мёртвая ветка с слоем из
                // чужой библиотеки уходит за границу массива (undefined
                // поведение, 2026-10-26 — гасило материал и тень).
                // Сэмплер (SG26e): clamp — ClampToEdge, выбор статический
                // по флагу ноды; вне material-пути (post/compute) флаг
                // игнорируется — там свой linear_sampler.
                let smp = if *clamp && self.sampler == "material_sampler" {
                    "material_sampler_clamp"
                } else {
                    self.sampler
                };
                let sample = format!(
                    "select(textureSample(material_tex, {s}, {uv}, \
                       min(i32(sg_params.data[{i}].x + 0.5), i32(textureNumLayers(material_tex)) - 1)), \
                     textureSample(material_data_tex, {s}, {uv}, \
                       min(i32(sg_params.data[{i}].x + 0.5), i32(textureNumLayers(material_data_tex)) - 1)), \
                     sg_params.data[{i}].y > 0.5)",
                    s = smp
                );
                return Ok(match out_port {
                    0 => format!("{sample}.rgb"),
                    _ => format!("{sample}.a"),
                });
            }
            _ => {}
        }
        // StaticSwitch (SG11b): мёртвая ветка не эмитится — значение
        // стата выбирает вход прямо в кодогене. Loop (SG12) эмитится
        // много-стейтментно в surface_block — сюда не доходит.
        if let SgNodeKind::StaticSwitch { name } = &node.kind {
            let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
            let port = if on { 0 } else { 1 };
            return Ok(self.input_expr(id, &node.kind.inputs()[port])?);
        }
        // VaryingIn (SG27g): чтение кастомного интерполятора из VsOut.
        if let SgNodeKind::VaryingIn { name, .. } = &node.kind {
            return Ok(format!("in.sg_v_{name}"));
        }
        // EnumSwitch (SG27d): тот же выбор ветки, но по индексу статического
        // Int-параметра; пустой список вариантов — нейтральный ноль.
        if let SgNodeKind::EnumSwitch { name, cases } = &node.kind {
            if cases.is_empty() {
                return Ok("0.0".to_string());
            }
            let v = self.statics.get(name).copied().unwrap_or(0.0);
            let port = (v as i64).clamp(0, cases.len() as i64 - 1) as usize;
            return Ok(self.input_expr(id, &node.kind.inputs()[port])?);
        }
        // Рерут: pass-through — let переиспользует выражение входа дословно
        // (вход полиморфен, тип уже проверен у потребителя).
        if matches!(&node.kind, SgNodeKind::Reroute) {
            return Ok(self.input_expr(id, &node.kind.inputs()[0])?);
        }
        if matches!(&node.kind, SgNodeKind::Loop { .. }) {
            return Ok(String::new());
        }
        // Размер кадра (SG13d) — классозависим (SG15): compute-шаблон
        // не биндит scene_color, размер берём с текстуры глубины.
        if matches!(&node.kind, SgNodeKind::TextureDimensions) {
            return Ok(if self.compute {
                "vec2f(textureDimensions(g_depth))".to_string()
            } else {
                "vec2f(textureDimensions(scene_color))".to_string()
            });
        }
        // Логика (SG13b): булевы входы нельзя сплатить к float, а float-входы
        // сравнений/select — нужно; поэтому эмиссия вручную, вне общего
        // полиморфного пути (тот сплатит всё до доминирующего типа подряд).
        match &node.kind {
            SgNodeKind::Compare { op } => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if a_t.is_bool() || b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "a".to_string()
                        } else {
                            "b".to_string()
                        },
                        want: SgType::Scalar,
                        got: if a_t.is_bool() { a_t } else { b_t },
                    });
                }
                let dom = SgType::from_width(a_t.width().max(b_t.width()));
                let a = splat(&self.raw_input(id, 0)?, a_t, dom);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom);
                return Ok(format!("({a} {} {b})", op.op()));
            }
            SgNodeKind::Select => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if a_t.is_bool() || b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "a".to_string()
                        } else {
                            "b".to_string()
                        },
                        want: SgType::Scalar,
                        got: if a_t.is_bool() { a_t } else { b_t },
                    });
                }
                let dom = SgType::from_width(a_t.width().max(b_t.width()));
                let c_t = self.input_type(id, 2, &ins[2]);
                // cond — скалярный bool или bool-вектор ширины выхода.
                if !c_t.is_bool() || (c_t.width() != 1 && c_t.width() != dom.width()) {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "cond".into(),
                        want: SgType::bool_of(dom.width()),
                        got: c_t,
                    });
                }
                let a = splat(&self.raw_input(id, 0)?, a_t, dom);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom);
                return Ok(format!("select({a}, {b}, {})", self.raw_input(id, 2)?));
            }
            SgNodeKind::And | SgNodeKind::Or => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if !a_t.is_bool() || !b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "b".to_string()
                        } else {
                            "a".to_string()
                        },
                        want: SgType::Bool,
                        got: if a_t.is_bool() { b_t } else { a_t },
                    });
                }
                let dom_b = SgType::bool_of(a_t.width().max(b_t.width()));
                let a = splat(&self.raw_input(id, 0)?, a_t, dom_b);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom_b);
                let op = if matches!(&node.kind, SgNodeKind::And) {
                    "&&"
                } else {
                    "||"
                };
                return Ok(format!("({a} {op} {b})"));
            }
            SgNodeKind::Not => {
                let x_t = self.input_type(id, 0, &node.kind.inputs()[0]);
                if !x_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "x".into(),
                        want: SgType::Bool,
                        got: x_t,
                    });
                }
                return Ok(format!("(!{})", self.raw_input(id, 0)?));
            }
            SgNodeKind::Any | SgNodeKind::All => {
                // Без ребра — константный false (any/all на скаляре в WGSL
                // не существует, дефолт порта не годится).
                if self.incoming.get(&(id, 0)).is_none() {
                    return Ok("false".to_string());
                }
                let x_t = self.input_type(id, 0, &node.kind.inputs()[0]);
                if !x_t.is_bool() || x_t.width() == 1 {
                    // want — BoolVec2 как представитель «вектор bool»:
                    // точная ширина = ширина входа сравнения.
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "x".into(),
                        want: SgType::BoolVec2,
                        got: x_t,
                    });
                }
                let x = self.raw_input(id, 0)?;
                return Ok(if matches!(&node.kind, SgNodeKind::Any) {
                    format!("any({x})")
                } else {
                    format!("all({x})")
                });
            }
            SgNodeKind::Swizzle { mask } => {
                validate_swizzle(id, mask, self.input_type(id, 0, &node.kind.inputs()[0]))?;
                return Ok(format!("{}.{}", self.raw_input(id, 0)?, mask));
            }
            _ => {}
        }
        let poly = self.is_polymorphic(&node.kind);
        // Цель сплата входов — максимальная ширина входов; для Dot/Length
        // выход скалярный, сплат к нему сломал бы dot(vec3, vec3).
        let dominant = if poly {
            let mut w = 1;
            for (i, p) in node.kind.inputs().iter().enumerate() {
                w = w.max(self.input_type(id, i as u32, p).width());
            }
            SgType::from_width(w)
        } else {
            self.out_type(id, 0)
        };
        let mut ins = Vec::with_capacity(node.kind.inputs().len());
        for p in node.kind.inputs() {
            let expr = self.input_expr(id, &p)?;
            // Полиморфные ноды: скаляры сплатятся до доминирующего типа
            // (для + и − WGSL требует совпадения типов; для * и / — безвредно).
            let t = self.input_type(id, self.port_index(id, &p.name) as u32, &p);
            ins.push(if poly {
                splat(&expr, t, dominant)
            } else {
                expr
            });
        }
        Ok(node.kind.expr(&ins, out_port, dominant))
    }

    fn port_index(&self, id: u64, name: &str) -> usize {
        self.node(id)
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == name)
            .expect("port_index: порт есть в таблице")
    }

    /// Сырое выражение входа (литерал константы / ссылка на let / дефолт
    /// порта) без проверки типов: логика SG13b сплатит сама по своим
    /// правилам — общий строгий путь input_expr ей не подходит.
    fn raw_input(&self, id: u64, port_idx: usize) -> Result<String, SgError> {
        match self.incoming.get(&(id, port_idx as u32)) {
            Some(e) => Ok(self.src_expr(*e)),
            None => {
                let port = self.node(id).kind.inputs()[port_idx].clone();
                Ok(self.input_default(id, &port))
            }
        }
    }

    /// Индекс строки uniform-страницы параметра (позиция в сортированной
    /// таблице; имя и тип уже проверены в [`Codegen::new`]).
    fn param_slot(&self, name: &str, id: u64) -> Result<usize, SgError> {
        self.params
            .iter()
            .position(|(n, _)| *n == name)
            .ok_or_else(|| SgError::BadParam {
                node: id,
                name: name.to_string(),
                reason: "не объявлен в таблице params".into(),
            })
    }

    /// Чтение константы из uniform-страницы (SG17a): None — нода не в
    /// странице (инлайн-фолбэк сверх лимита или экспорт).
    fn const_read(&self, id: u64) -> Option<String> {
        let (row, suffix) = self.consts.get(&id)?;
        Some(format!("sg_params.data[{row}].{suffix}"))
    }

    /// Эмиссия узла Loop (SG12; каналы/prev/cont — SG25): var-аккумуляторы
    /// по каналам + for-блок, внутри — prev-let'ы (значения начала
    /// итерации), let'ы тела (локальный Кана по региону), предикат cont и
    /// свёртка fold'ом. Итерация с cont = false не сворачивается и завершает
    /// цикл (break после тела, ДО свёртки). Внешние зависимости тела
    /// гарантированно эмитятся до цикла (deps_ready цикла их ждёт), поэтому
    /// в теле доступны по имени.
    fn loop_lines(&self, id: u64) -> Result<Vec<String>, SgError> {
        let info = &self.loops[&id];
        let node = self.node(id);
        let SgNodeKind::Loop {
            fold,
            accs,
            breakable,
        } = &node.kind
        else {
            unreachable!("loop_lines: узел не цикл")
        };
        let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS) as usize;
        // count — строгий скаляр (ошибка типа вместо мусорного WGSL).
        let count_decl = &node.kind.inputs()[0];
        let count_expr = self.input_expr(id, count_decl)?;
        let count_ty = self.input_type(id, 0, count_decl);
        if count_ty != SgType::Scalar {
            return Err(SgError::TypeMismatch {
                node: id,
                port: "count".into(),
                want: SgType::Scalar,
                got: count_ty,
            });
        }
        // Каналы: доминирующая ширина init_k/body_k, выражения со сплатом.
        let mut init_exprs = Vec::with_capacity(n);
        let mut body_exprs = Vec::with_capacity(n);
        for k in 0..n {
            let (pi, pb) = (1 + 2 * k, 2 + 2 * k);
            let mut w = 1;
            for p in [pi, pb] {
                w = w.max(
                    self.input_type(id, p as u32, &node.kind.inputs()[p])
                        .width(),
                );
            }
            let dom = SgType::from_width(w);
            let init_t = self.input_type(id, pi as u32, &node.kind.inputs()[pi]);
            let init_e = splat(&self.input_expr(id, &node.kind.inputs()[pi])?, init_t, dom);
            let body_t = self.input_type(id, pb as u32, &node.kind.inputs()[pb]);
            let body_e = splat(&self.input_expr(id, &node.kind.inputs()[pb])?, body_t, dom);
            init_exprs.push(init_e);
            body_exprs.push(body_e);
        }
        // cont — строгий Bool: сплат булева к float невозможен.
        let cont_expr = if *breakable {
            let p = 1 + 2 * n;
            let decl = &node.kind.inputs()[p];
            let t = self.input_type(id, p as u32, decl);
            if t != SgType::Bool {
                return Err(SgError::TypeMismatch {
                    node: id,
                    port: "cont".into(),
                    want: SgType::Bool,
                    got: t,
                });
            }
            Some(self.input_expr(id, decl)?)
        } else {
            None
        };

        // Локальный Кана по региону: источник считается готовым, если он
        // вне региона (эмитится до цикла) или уже эмитен внутри.
        let region_ready = |nid: u64, done: &BTreeSet<u64>| -> bool {
            node_inputs_all_ready(self, nid, info, done)
        };
        let mut order: Vec<u64> = Vec::with_capacity(info.region.len());
        let mut done: BTreeSet<u64> = BTreeSet::new();
        let mut ready: BTreeSet<u64> = info
            .region
            .iter()
            .copied()
            .filter(|&nid| region_ready(nid, &done))
            .collect();
        while let Some(&nid) = ready.iter().next() {
            ready.remove(&nid);
            order.push(nid);
            done.insert(nid);
            for &d in info.region.iter() {
                if !done.contains(&d) && region_ready(d, &done) {
                    ready.insert(d);
                }
            }
        }

        // Имена аккумуляторов: N=1 — легаси sg{id}_acc, N>1 — sg{id}_acc{k}.
        let acc = |k: usize| {
            if n == 1 {
                format!("sg{id}_acc")
            } else {
                format!("sg{id}_acc{k}")
            }
        };
        let mut lines = Vec::with_capacity(order.len() + 6 + 2 * n);
        for k in 0..n {
            lines.push(format!("    var {} = {};", acc(k), init_exprs[k]));
        }
        lines.push(format!(
            "    for (var sg{id}_i = 0u; sg{id}_i < u32(max({count_expr}, 0.0)); sg{id}_i++) {{"
        ));
        // Feedback (SG25): значения начала итерации — до let'ов тела.
        for k in 0..n {
            if info.prev_used.contains(&(k as u32)) {
                lines.push(format!("        let sg{id}_prev{k} = {};", acc(k)));
            }
        }
        for nid in &order {
            let rn = self.node(*nid);
            for out_port in 0..rn.kind.outputs().len() {
                let expr = self.out_expr(*nid, out_port)?;
                lines.push(format!("        let sg{nid}_{out_port} = {expr};"));
            }
        }
        if let Some(cont) = &cont_expr {
            lines.push(format!("        if (!({cont})) {{ break; }}"));
        }
        for k in 0..n {
            lines.push(format!(
                "        {} = {};",
                acc(k),
                fold.expr(&acc(k), &body_exprs[k])
            ));
        }
        lines.push("    }".to_string());
        if n == 1 {
            lines.push(format!("    let sg{id}_0 = {};", acc(0)));
        } else {
            for k in 0..n {
                lines.push(format!("    let sg{id}_out{k} = {};", acc(k)));
            }
        }
        Ok(lines)
    }
}

/// Готовность узла региона цикла: все источники либо вне региона (эмитятся
/// до цикла), либо уже внутри. Свободная функция — замыкание с borrow self
/// и info одновременно.
fn node_inputs_all_ready(
    ctx: &Codegen<'_>,
    nid: u64,
    info: &LoopInfo,
    done: &BTreeSet<u64>,
) -> bool {
    for (port_idx, _port) in ctx.node(nid).kind.inputs().iter().enumerate() {
        if let Some(e) = ctx.incoming.get(&(nid, port_idx as u32)) {
            if info.region.contains(&e.from_node) && !done.contains(&e.from_node) {
                return false;
            }
        }
    }
    true
}

/// Валидация маски свизла (SG13c): 1–4 символа xyzw, каждый индекс внутри
/// ширины входа; вход — float-вектор (свизл bool в словарь не включён).
fn validate_swizzle(node: u64, mask: &str, input: SgType) -> Result<(), SgError> {
    let bad = |reason: &str| {
        Err(SgError::BadSwizzle {
            node,
            mask: mask.to_string(),
            reason: reason.to_string(),
        })
    };
    if input.is_bool() {
        return bad("вход — булев, свизл определён для float-векторов");
    }
    if input.width() == 1 {
        return bad("вход — скаляр, свизлить нечего");
    }
    if mask.is_empty() || mask.len() > 4 {
        return bad("маска — от 1 до 4 символов");
    }
    for c in mask.chars() {
        let idx = match c {
            'x' => 0,
            'y' => 1,
            'z' => 2,
            'w' => 3,
            _ => return bad("символы маски — только x/y/z/w"),
        };
        if idx >= input.width() {
            return Err(SgError::BadSwizzle {
                node,
                mask: mask.to_string(),
                reason: format!("компонента '{}' за шириной входа {}", c, input.wgsl_name()),
            });
        }
    }
    Ok(())
}

// ─── Валидация сгенерированного WGSL (naga) ──────────────────────────────

/// Синтаксис + типы сгенерированного модуля. `#import` раскрывается здесь же
/// (как в shader() в resources.rs) — нaga не знает директиву движка.
/// Ступень общая с рукописными шейдерами (SG16) — shader_code::parse_and_validate.
pub fn validate_wgsl(src: &str) -> Result<(), String> {
    crate::shader_code::parse_and_validate(src).map(|_| ())
}

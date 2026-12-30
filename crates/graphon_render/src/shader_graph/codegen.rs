use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Скрытый параметр .gsf с per-object режимом reflection-проб. Object —
/// аргумент surface entry point, поэтому значение протягивается от вызова.
pub(crate) const SG_FN_OBJECT_PARAMS6W: &str = "sg_object_params6w";
/// Скрытый аргумент .gsf для экранных нод в ShadowCaster.
const SG_FN_SHADOW_CAMERA_POS: &str = "sg_shadow_camera_pos";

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
        // Ресурсные типы fn-пинов .gsf (волна .gsf-3): раньше падали в
        // Scalar молча — пин сэмплера не соединялся с SamplerState.
        "sampler" => SgType::SamplerState,
        "mat4x4f" => SgType::Matrix4,
        "Texture2D" => SgType::TextureAsset2D,
        "Texture2DArray" => SgType::TextureArrayRef,
        t if t.starts_with("texture_") => {
            let compact: String = t.chars().filter(|c| !c.is_whitespace()).collect();
            match compact.as_str() {
                "texture_2d_array<f32>" => SgType::Texture2DArray,
                other => SgImageType::parse(other).map_or(SgType::Scalar, SgType::Image),
            }
        }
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
        // Сэмплер-пин fn-вызова (волна .gsf-3) без ребра: общий сэмплер
        // материала — пресет всегда есть в биндингах потребителя.
        SgType::SamplerState => "material_sampler".into(),
        // Текстурный пин без ребра — пусто: у хэндла нет универсального
        // дефолта; вызов с непоключённым текст-аргументом отвергается
        // валидацией (check_reachable), не молчаливым мусором.
        SgType::Texture2DArray
        | SgType::Image(_)
        | SgType::TextureAsset2D
        | SgType::TextureArrayRef => String::new(),
        // Непоключённый мат-пин — единичная матрица (нейтраль для умножения).
        SgType::Matrix4 => "mat4x4f(1.0, 0.0, 0.0, 0.0, \
             0.0, 1.0, 0.0, 0.0, \
             0.0, 0.0, 1.0, 0.0, \
             0.0, 0.0, 0.0, 1.0)"
            .into(),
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

/// Приведение входа к целевому типу: скаляр реплицируется (`vecNf(x)`),
/// float-векторы разной ширины коэрсятся (`vec4f(v, 0.0)` / `v.xyz`).
/// `vec4f(vec3f)` — невалидный WGSL, поэтому ширины не «сплатом единицы».
pub(super) fn splat(expr: &str, from: SgType, to: SgType) -> String {
    if from == to {
        return expr.to_string();
    }
    // Матрица (волна .gsf-3) в сплат не заворачивается: `vecNf(mat4x4f)` —
    // невалидный WGSL, а осмысленные операции (`m * m`, `m * v`, `m / s`)
    // и так эмитятся дословно; тип выводит naga.
    if from == SgType::Matrix4 || to == SgType::Matrix4 {
        return expr.to_string();
    }
    // Скаляр на векторном входе — репликация компонента (semantics splat).
    if from == SgType::Scalar && !to.is_bool() {
        return format!("{}({expr})", to.wgsl_name());
    }
    // Float-векторы разной ширины: паддинг/срез (coerce_vector), не каст.
    if !from.is_bool() && !to.is_bool() && from.width() > 0 && to.width() > 0 {
        return coerce_vector(expr, from, to);
    }
    format!("{}({expr})", to.wgsl_name())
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

/// GPU Storage mode is opt-in until the renderer migrates its bind layouts.
/// The layout binds two read-only storage buffers in the specified group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SgStorageParameterBindings {
    pub group: u32,
    pub arena_binding: u32,
    pub material_binding: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SgParameterAccess {
    Legacy,
    Storage(SgStorageParameterBindings),
}

/// Opt-in codegen entry point for GPU-resident Shader Graph parameters.
/// MaterialId is read from Object.params5.w. Surface/Glass only: other
/// shader classes need a different material-id transport contract.
/// This only generates WGSL; the caller must supply matching GPU bindings.
pub fn fragment_source_storage_with(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
    bindings: SgStorageParameterBindings,
) -> Result<String, SgError> {
    if !matches!(graph.kind, SgKind::Surface | SgKind::Glass) {
        return Err(SgError::BadParams {
            reason: format!("GPU storage codegen not supported for {:?} yet", graph.kind),
        });
    }
    if bindings.arena_binding == bindings.material_binding {
        return Err(SgError::BadParams {
            reason: "GPU parameter arena and material table bindings must differ".into(),
        });
    }
    generate_fragment_mode(
        base,
        graph,
        statics,
        false,
        fns,
        custom,
        false,
        bindings.group,
        false,
        None,
        false,
        SgParameterAccess::Storage(bindings),
    )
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
            false,
            1,
            false,
            None,
            false,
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
    generate_fragment(
        base, graph, statics, false, fns, custom, false, 1, false, None, false,
    )
}

/// Вариант с явным индексом биндинг-группы графовых ресурсов: forward-пасс
/// кладёт световой набор shading.wgsl в группу 1, графовые ресурсы —
/// в группу 2 (geometry_sg в пайплайне третьей).
pub fn fragment_source_with_group(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
    group: u32,
) -> Result<String, SgError> {
    generate_fragment(
        base, graph, statics, false, fns, custom, false, group, false, None, false,
    )
}

/// Main-camera Forward surface diagnostics read current VGSF history only.
/// Screen GI/SSR retain their existing Forward stubs.
pub fn forward_fragment_source_with(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(
        MESH_FORWARD_WGSL,
        graph,
        statics,
        false,
        fns,
        custom,
        false,
        2,
        true,
        None,
        false,
    )
}

/// Late Forward surface specialization: only material graphs that actually
/// sample current-frame GI/SSR need this extra geometry draw. Reuse the
/// full screen-indirect group (including the VGSF resources) at group 3.
pub fn forward_fragment_late_source_with(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(
        MESH_FORWARD_WGSL,
        graph,
        statics,
        false,
        fns,
        custom,
        false,
        2,
        true,
        None,
        true,
    )
}
/// Исходник прохода многопроходного материала: шаблон material_pass.wgsl,
/// динамический fragment output по color targets и group(2) для чтения
/// целей pass-list'а.
pub fn material_pass_fragment_source(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
    layout: &crate::material_pass::MaterialPassLayout,
) -> Result<String, SgError> {
    generate_fragment(
        base,
        graph,
        statics,
        false,
        fns,
        custom,
        false,
        1,
        false,
        Some(layout),
        false,
    )
}

/// Поздний custom-indirect вариант (стадия custom_indirect, между gi_apply
/// и forward_lit): отдельный fs_gbuffer_late с одним цветовым выходом;
/// экранные GI/SSR-ноды читают настоящие текстуры текущего кадра из группы 3
/// (bgl_sg_screen_indirect). Ранние варианты получают заглушки = 0.
pub fn late_fragment_source_with(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(
        base, graph, statics, false, fns, custom, false, 1, true, None, false,
    )
}

/// Обратный DFS от выходных нод класса: ноды, реально участвующие в
/// вычислении результата (болтающиеся на холсте — нет).
fn output_reachable(flat: &ShaderGraph) -> HashSet<u64> {
    let is_output = |k: &SgNodeKind| {
        matches!(
            k,
            SgNodeKind::SurfaceOutput
                | SgNodeKind::MaterialPassOutput { .. }
                | SgNodeKind::GlassOutput
                | SgNodeKind::PostOutput
                | SgNodeKind::SkyOutput
                | SgNodeKind::ParticleOutput
                | SgNodeKind::ComputeOutput
                | SgNodeKind::VolumeOutput
                | SgNodeKind::DecalOutput
                | SgNodeKind::VertexOutput
                | SgNodeKind::FreeOutput { .. }
                | SgNodeKind::FreeVertexOutput
                | SgNodeKind::FunctionOutput { .. }
        )
    };
    let incoming = flat.incoming();
    let mut seen = HashSet::new();
    let mut stack: Vec<u64> = flat
        .nodes
        .iter()
        .filter(|n| is_output(&n.kind))
        .map(|n| n.id)
        .collect();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for e in flat
            .edges
            .iter()
            .filter(|e| e.to_node == id && incoming.contains_key(&(id, e.to_port)))
        {
            stack.push(e.from_node);
        }
    }
    seen
}

/// Общий обход графа и вызываемых .gsf с разворачиванием подграфов на
/// каждом шаге (как visit_graph у кодогена). `reachable_only`: true —
/// только ноды, достижимые от выхода (болтающиеся не считаются); false —
/// все ноды и все вызовы (для инжектов: тела fn_defs эмитятся все).
fn screen_indirect_scan(
    graph: &ShaderGraph,
    fns: &dyn SgFnSource,
    reachable_only: bool,
    forward_resolve_only: bool,
) -> bool {
    let is_screen = |n: &SgNode| {
        if forward_resolve_only {
            matches!(
                &n.kind,
                SgNodeKind::SampleScreenGi
                    | SgNodeKind::SampleSsr
                    | SgNodeKind::SampleDirectionalGi
                    | SgNodeKind::GiDominantDirection
                    | SgNodeKind::GiDirectionality
                    | SgNodeKind::GiConfidence
            )
        } else {
            n.kind.late_indirect_only()
        }
    };
    let Ok(flat) = crate::shader_graph::prepare_graph(graph) else {
        return false;
    };
    let reachable = output_reachable(&flat);
    let relevant = |id: u64| !reachable_only || reachable.contains(&id);
    if flat.nodes.iter().any(|n| relevant(n.id) && is_screen(n)) {
        return true;
    }
    let mut todo: Vec<(u64, String)> = flat
        .nodes
        .iter()
        .filter(|n| relevant(n.id))
        .filter_map(|n| match &n.kind {
            SgNodeKind::FunctionCall { uid, path, .. } => Some((*uid, path.clone())),
            _ => None,
        })
        .collect();
    let mut seen = BTreeSet::new();
    while let Some((uid, path)) = todo.pop() {
        if !seen.insert((uid, path.clone())) {
            continue;
        }
        let Some(g) = fns.resolve_fn(uid, &path) else {
            continue;
        };
        let Ok(fg) = crate::shader_graph::prepare_graph(&g) else {
            continue;
        };
        let fr = output_reachable(&fg);
        let frel = |id: u64| !reachable_only || fr.contains(&id);
        if fg.nodes.iter().any(|n| frel(n.id) && is_screen(n)) {
            return true;
        }
        for n in &fg.nodes {
            if frel(n.id) {
                if let SgNodeKind::FunctionCall { uid, path, .. } = &n.kind {
                    todo.push((*uid, path.clone()));
                }
            }
        }
    }
    false
}

/// Граф (или вызываемые им .gsf) содержит экранные GI/SSR-ноды, ДОСТИЖИМЫЕ
/// от выхода. Такому графу нужен поздний custom-indirect вариант; ранний
/// deferred-вариант принудительно становится custom-direct (shading model
/// 1), чтобы его direct-only цвет совпадал с пересчётом в позднем проходе.
/// Движковые SSR/GI на таких пикселях гасить НЕ нужно: поздний проход
/// заменяет цвет целиком, а сами SSR/GI служат источниками для нод.
/// Болтающаяся (неподключённая) нода сюда не входит — материал не меняется.
pub fn graph_uses_screen_indirect(graph: &ShaderGraph, fns: &dyn SgFnSource) -> bool {
    screen_indirect_scan(graph, fns, true, false)
}

/// Only GI/SSR/Directional GI consumers need the optional second Forward
/// draw. VGSF/contact-shadow nodes are available in the early Forward
/// shader and must not trigger the additional geometry pass.
pub fn graph_requires_forward_late_resolve(graph: &ShaderGraph, fns: &dyn SgFnSource) -> bool {
    screen_indirect_scan(graph, fns, true, true)
}

/// Glass color can use the current screen background via a ScreenProbe,
/// SceneColor node, a nested .gsf function, or the default GlassOutput tint.
/// Such Alpha/Additive variants must opt out of weighted OIT and participate
/// in sorted layered refraction; a simultaneous OIT accumulation cannot
/// see the transparent layers already composited behind the current draw.
pub fn graph_requires_layered_refraction(graph: &ShaderGraph, fns: &dyn SgFnSource) -> bool {
    let Ok(flat) = crate::shader_graph::prepare_graph(graph) else {
        return true; // Invalid graphs safely take the sorted fallback.
    };
    let reachable = output_reachable(&flat);
    if flat.nodes.iter().any(|node| {
        reachable.contains(&node.id)
            && matches!(
                &node.kind,
                SgNodeKind::ScreenProbe { .. } | SgNodeKind::SceneColor
            )
    }) {
        return true;
    }
    // With no tint input the GlassOutput uses the template's default
    // refraction/reflection mixture, which samples scene_color.
    if flat.nodes.iter().any(|node| {
        matches!(&node.kind, SgNodeKind::GlassOutput)
            && !flat
                .edges
                .iter()
                .any(|edge| edge.to_node == node.id && edge.to_port == 0)
    }) {
        return true;
    }
    let mut todo: Vec<(u64, String)> = flat
        .nodes
        .iter()
        .filter(|node| reachable.contains(&node.id))
        .filter_map(|node| match &node.kind {
            SgNodeKind::FunctionCall { uid, path, .. } => Some((*uid, path.clone())),
            _ => None,
        })
        .collect();
    let mut seen = BTreeSet::new();
    while let Some((uid, path)) = todo.pop() {
        if !seen.insert((uid, path.clone())) {
            continue;
        }
        let Some(function) = fns.resolve_fn(uid, &path) else {
            // Unknown function: preserve glass via the sorted fallback.
            return true;
        };
        let Ok(flat_function) = crate::shader_graph::prepare_graph(&function) else {
            return true;
        };
        let function_reachable = output_reachable(&flat_function);
        for node in &flat_function.nodes {
            if !function_reachable.contains(&node.id) {
                continue;
            }
            match &node.kind {
                SgNodeKind::ScreenProbe { .. } | SgNodeKind::SceneColor => return true,
                SgNodeKind::FunctionCall { uid, path, .. } => {
                    todo.push((*uid, path.clone()));
                }
                _ => {}
            }
        }
    }
    false
}

/// Широкий детект для инжектов decls/stubs: любое вхождение ноды в граф
/// или в вызываемые .gsf (тела fn_defs эмитятся все, включая недостижимые
/// вызовы — им тоже нужны объявления функций). Для force shading model и
/// late-варианта использовать узкий [`graph_uses_screen_indirect`].
pub(crate) fn graph_has_screen_indirect_decls(graph: &ShaderGraph, fns: &dyn SgFnSource) -> bool {
    screen_indirect_scan(graph, fns, false, false)
}

/// Теневой вариант фрагмента (per-графный срез альфы в тенях): тот же
/// модульный каркас, что у fragment_source_with, но блок графа редуцирован
/// обратным DFS до порта «Альфа» (не весь граф), TBN-эпилог поверхности
/// опущен. Теневой атлас не читается (он depth-target текущего пасса);
/// ShadowAtten получает нейтральную заглушку = 1, поэтому alpha/cutout
/// цепочка остаётся валидной без feedback и без отката всего шейдера.
/// База — sg_shadow.wgsl;
/// для `SgKind::Particle` — particles_shadow.wgsl, альфа читается с порта
/// «Альфа» ParticleOutput (`sg_particle_alpha`).
pub fn shadow_fragment_source(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(
        base, graph, statics, false, fns, custom, true, 1, false, None, false,
    )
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
    // Raw expressions erase port names. Logical texture handles are inlined
    // into samples and can no longer be traced back to the original edges.
    let plan = plan_functions(graph, fns)?;
    let mut graphs = vec![flatten(graph)];
    for (name, uid, path) in &plan.order {
        let body = fns
            .resolve_fn(*uid, path)
            .ok_or_else(|| SgError::FnMissing {
                node: 0,
                path: path.clone(),
            })?;
        let mut body = flatten(body);
        body.name = name.clone();
        graphs.push(body);
    }
    if !graphs.iter().flat_map(|g| &g.nodes).any(|n| {
        matches!(
            n.kind,
            SgNodeKind::CustomExpr { .. }
                | SgNodeKind::Spom
                | SgNodeKind::TextureAssetParameter { .. }
                | SgNodeKind::TextureAsset2D { .. }
                | SgNodeKind::TextureArrayParameter { .. }
                | SgNodeKind::TextureArrayAsset { .. }
        )
    }) && graph.render_state.screen_space_reflections
        && !graphs.iter().any(|g| {
            g.nodes.iter().any(|n| {
                // Relief finals are intentionally omitted from the old static final
                // table. Include the graph sidecar even for a neutral user override.
                matches!(n.kind, SgNodeKind::SurfaceOutput)
                    && (n.defaults.keys().any(|name| name.starts_with("relief_"))
                        || g.edges
                            .iter()
                            .any(|e| e.to_node == n.id && (13..=15).contains(&e.to_port)))
            })
        })
    {
        return export_source(base, graph, fns);
    }
    // Use SG19 import identities, including for calls inside other functions.
    for node in graphs.iter_mut().flat_map(|g| &mut g.nodes) {
        if let SgNodeKind::FunctionCall {
            name, uid, path, ..
        } = &mut node.kind
        {
            *name = plan
                .names
                .get(&(*uid, path.clone()))
                .ok_or_else(|| SgError::FnMissing {
                    node: node.id,
                    path: path.clone(),
                })?
                .clone();
            *uid = 0;
            *path = format!("fn:{name}");
        }
    }
    let yaml = serde_yaml_ng::to_string(&graphs).map_err(|e| SgError::BadFunction {
        node: 0,
        reason: e.to_string(),
    })?;
    let mut source = String::from(SG_EXPORT_HEADER);
    for line in yaml.lines() {
        source.push_str("//|");
        source.push_str(line);
        source.push('\n');
    }
    source.push_str(&export_source(
        base,
        &graphs[0],
        &ExportFunctions(&graphs[1..]),
    )?);
    Ok(source)
}

pub(crate) const SG_EXPORT_HEADER: &str = "// graphon-export-v1\n";

pub(crate) struct ExportFunctions<'a>(pub &'a [ShaderGraph]);
impl SgFnSource for ExportFunctions<'_> {
    fn resolve_fn(&self, uid: u64, path: &str) -> Option<&ShaderGraph> {
        let name = path.strip_prefix("fn:")?;
        self.0.iter().find(|g| uid == 0 && g.name == name)
    }
}

fn export_source(base: &str, graph: &ShaderGraph, fns: &dyn SgFnSource) -> Result<String, SgError> {
    generate_fragment(
        base,
        graph,
        &graph.resolve_statics(&BTreeMap::new()),
        true,
        fns,
        &SgCustomParams::default(),
        false,
        1,
        false,
        None,
        false,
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
    /// Функции, которым нужен скрытый params6.w: прямо или через вложенный вызов.
    object_params6w: HashSet<String>,
    /// Функции с ScreenPosition/DepthFade (прямо или транзитивно).
    shadow_camera_pos: HashSet<String>,
    // Functions capture the caller's already computed frame, never fragment derivatives.
    surface_frame: HashSet<String>,
    relief_inputs: HashSet<String>,
}

fn plan_functions(root: &ShaderGraph, fns: &dyn SgFnSource) -> Result<FnPlan, SgError> {
    let mut names = HashMap::new();
    let mut order = Vec::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = Vec::new(); // пути в текущей цепочке — циклы
    visit_graph(root, fns, &mut names, &mut order, &mut used, &mut stack)?;
    // Порядок обнаружения — не топологический при общем helper под двумя
    // родителями. Итерации до неподвижной точки покрывают произвольный DAG.
    let mut object_params6w = HashSet::new();
    let mut shadow_camera_pos = HashSet::new();
    let mut surface_frame = HashSet::new();
    let mut relief_inputs = HashSet::new();
    loop {
        let mut changed = false;
        for (fname, uid, path) in order.iter().rev() {
            let fg = fns
                .resolve_fn(*uid, path)
                .expect("plan_functions: тело уже разрешено при обходе");
            let fg = prepare_graph(fg)?;
            let needs_params = fg.nodes.iter().any(|n| {
                matches!(n.kind, SgNodeKind::SampleReflectionProbe)
                    || matches!(&n.kind, SgNodeKind::FunctionCall { uid, path, .. }
                        if names.get(&(*uid, path.clone())).is_some_and(|child| object_params6w.contains(child)))
            });
            if needs_params {
                changed |= object_params6w.insert(fname.clone());
            }
            let needs_shadow_camera = fg.nodes.iter().any(|n| {
                matches!(n.kind, SgNodeKind::ScreenPosition | SgNodeKind::DepthFade | SgNodeKind::BlueNoiseScreen)
                    || matches!(&n.kind, SgNodeKind::FunctionCall { uid, path, .. }
                        if names.get(&(*uid, path.clone())).is_some_and(|child| shadow_camera_pos.contains(child)))
            });
            let nodes = fg.nodes.iter().map(|n| (n.id, n)).collect();
            let reachable = Codegen::collect_reachable(
                &nodes,
                &fg.incoming(),
                Codegen::find_output(&fg, SgStage::Fragment)?,
                &BTreeMap::new(),
                None,
            )?;
            let needs_frame = reachable.iter().map(|id| nodes[id]).any(|n| {
                n.kind.uses_surface_frame()
                    || matches!(&n.kind, SgNodeKind::FunctionCall { uid, path, .. }
                        if names.get(&(*uid, path.clone())).is_some_and(|child| surface_frame.contains(child)))
            });
            let needs_relief = reachable.iter().map(|id| nodes[id]).any(|n| {
                matches!(n.kind, SgNodeKind::Spom)
                    || matches!(&n.kind, SgNodeKind::FunctionCall { uid, path, .. }
                        if names.get(&(*uid, path.clone())).is_some_and(|child| relief_inputs.contains(child)))
            });
            if needs_relief {
                changed |= relief_inputs.insert(fname.clone());
            }
            if needs_frame {
                changed |= surface_frame.insert(fname.clone());
            }
            if needs_shadow_camera {
                changed |= shadow_camera_pos.insert(fname.clone());
            }
        }
        if !changed {
            break;
        }
    }
    Ok(FnPlan {
        names,
        order,
        object_params6w,
        shadow_camera_pos,
        surface_frame,
        relief_inputs,
    })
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
    // Планирование и эмиссия обязаны видеть одинаковый плоский граф:
    // FunctionCall/probe могут находиться внутри свёрнутого подграфа.
    let prepared = prepare_graph(g)?;
    let g = &prepared;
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
        // Волна 5.3: лимит глубины цепочки вызовов — глубже честная
        // ошибка (иначе бесконечная рекурсия планирования; 8 хватит
        // с запасом, реальный потолок — читаемость графа).
        if stack.len() >= MAX_FN_CALL_DEPTH {
            return Err(SgError::BadFunction {
                node: n.id,
                reason: format!(
                    "превышена глубина вложенности вызовов функций (>{})",
                    MAX_FN_CALL_DEPTH
                ),
            });
        }
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: n.id,
                path: path.clone(),
            });
        };
        // Сверка снапшота вызова vs тела (волна .gsf-2): расхождение имён/
        // арности даёт понятную ошибку до naga — иначе вызов с устаревшим
        // снапшотом падает кривым WGSL («Обновить сигнатуру»).
        if let SgNodeKind::FunctionCall { args, rets, .. } = &n.kind {
            let body_args: Vec<&str> = fg
                .nodes
                .iter()
                .filter_map(|b| match &b.kind {
                    SgNodeKind::FunctionInput { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .collect();
            let body_rets: Vec<&str> = fg
                .nodes
                .iter()
                .find_map(|b| match &b.kind {
                    SgNodeKind::FunctionOutput { outputs } => {
                        Some(outputs.iter().map(|p| p.name.as_str()).collect::<Vec<_>>())
                    }
                    _ => None,
                })
                .unwrap_or_default();
            let snap_args: Vec<&str> = args.iter().map(|p| p.name.as_str()).collect();
            let snap_rets: Vec<&str> = rets.iter().map(|p| p.name.as_str()).collect();
            // Имена выходов значимы только при мульти-выходе (доступ к
            // граф), сверяем только арность.
            let rets_ok = body_rets.len() == snap_rets.len()
                && (body_rets.len() <= 1 || body_rets == snap_rets);
            // The same function can have several independently cached calls.
            // Check every resource signature before lowering logical refs to vec4u.
            let input_types = fg.nodes.iter().filter_map(|b| match &b.kind {
                SgNodeKind::FunctionInput { ty, .. } => Some(sg_type_of_wgsl(ty)),
                _ => None,
            });
            let output_types = fg
                .nodes
                .iter()
                .find_map(|b| match &b.kind {
                    SgNodeKind::FunctionOutput { outputs } => Some(outputs.as_slice()),
                    _ => None,
                })
                .unwrap_or_default()
                .iter()
                .map(SgFnPin::sg_type);
            let mismatch = args
                .iter()
                .zip(input_types)
                .chain(rets.iter().zip(output_types))
                .any(|(pin, actual)| {
                    let cached = pin.sg_type();
                    (cached.is_resource() || actual.is_resource()) && cached != actual
                });
            if mismatch {
                return Err(SgError::BadFunction {
                    node: n.id,
                    reason: "Тип ресурса в вызове отличается от .gsf. Обновите сигнатуру функции"
                        .into(),
                });
            }
            if snap_args != body_args || !rets_ok {
                return Err(SgError::BadFunction {
                    node: n.id,
                    reason: format!(
                        "сигнатура вызова устарела: тело даёт {} входов [{}] / {} выходов [{}], снапшот {} [{}] / {} [{}] — «Обновить сигнатуру» в «Деталях» ноды",
                        body_args.len(),
                        body_args.join(", "),
                        body_rets.len(),
                        body_rets.join(", "),
                        args.len(),
                        snap_args.join(", "),
                        rets.len(),
                        snap_rets.join(", "),
                    ),
                });
            }
        }
        if names.contains_key(&key) {
            continue;
        }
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
    fn_object_params6w: &'a HashSet<String>,
    fn_shadow_camera_pos: &'a HashSet<String>,
    fn_surface_frame: &'a HashSet<String>,
    fn_relief_inputs: &'a HashSet<String>,
    custom: &'a SgCustomParams,
    /// Теневой вариант: ScreenPosition/DepthFade используют отдельный
    /// varying позиции в основной камере, а не @builtin(position) атласа.
    shadow: bool,
    param_access: SgParameterAccess,
}

// Logical material references are plain values, unlike WGSL image handles.
fn function_type(ty: &str) -> &str {
    if matches!(ty, "Texture2D" | "Texture2DArray") {
        "SgTexture2DRef"
    } else {
        ty
    }
}

/// Тело одной функции (SG19): `fn sg_fn_<имя>(аргументы) -> тип` либо
/// (несколько выходов) return-структура `SgFnOut_<имя>` + fn. Тело —
/// Кана-эмиссия достижимого множества .gsf-графа, финалы — пины его
/// FunctionOutput. `host` — класс ВЫЗЫВАЮЩЕГО графа: сэмплер и классовые
/// гейты тела (fragment_only/compute_only, compute-режим ScreenSize)
/// применяются по нему (кросс-класс SG19).
fn fn_def(
    fname: &str,
    path: &str,
    graph: &ShaderGraph,
    env: &CgEnv,
    host: SgKind,
) -> Result<String, SgError> {
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::prepare_graph(graph)?;
    // Константы функции — ВСЕГДА литералы: страница sg_params принадлежит
    // графу-потребителю (у .gsf её слотов нет; параметры запрещены, SG19).
    let ctx = Codegen::new_with_fns(
        graph,
        env.statics,
        true,
        SgStage::Fragment,
        env.fn_names,
        env.fn_object_params6w,
        env.fn_shadow_camera_pos,
        env.fn_surface_frame,
        env.fn_relief_inputs,
        env.custom,
        host,
        None,
        env.param_access,
    )?
    .with_shadow_context(env.shadow);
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
        SG_FN_OBJECT_PARAMS6W,
        SG_FN_SHADOW_CAMERA_POS,
        "sg_spom_uv",
        "sg_spom_world",
        "sg_spom_normal",
        "instance",
        "gid",
        "material_tex",
        "material_sampler",
        "sg_params",
        "scene_color",
        "linear_sampler",
        // Пресеты сэмплеров (SG_PRESETS): имена инжектятся декларациями —
        // аргумент .gsf не должен их перекрыть.
        "sg_smp_point_repeat",
        "sg_smp_point_clamp",
        "sg_smp_point_mirror",
        "sg_smp_linear_repeat",
        "sg_smp_linear_clamp",
        "sg_smp_linear_mirror",
        "sg_smp_trilinear_mirror",
        "sg_smp_trilinear_repeat_a4",
        "sg_smp_trilinear_repeat_a16",
        "sg_smp_trilinear_clamp_a4",
        "sg_smp_trilinear_clamp_a16",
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
            text.push_str(&format!("    {}: {},\n", p.name, function_type(&p.ty)));
        }
        text.push_str("}\n\n");
    }
    let mut sig: Vec<String> = args
        .iter()
        .map(|a| match &a.kind {
            SgNodeKind::FunctionInput { name, ty, .. } => format!("{name}: {}", function_type(ty)),
            _ => unreachable!(),
        })
        .collect();
    if env.fn_object_params6w.contains(fname) {
        sig.push(format!("{SG_FN_OBJECT_PARAMS6W}: f32"));
    }
    if env.fn_relief_inputs.contains(fname) {
        sig.extend(
            [
                "sg_spom_uv: vec2f",
                "sg_spom_world: vec3f",
                "sg_spom_normal: vec3f",
            ]
            .map(str::to_owned),
        );
    }
    if env.fn_surface_frame.contains(fname) {
        sig.push("sg_frame: SurfaceTangentFrame".into());
    }
    if env.shadow && env.fn_shadow_camera_pos.contains(fname) {
        sig.push(format!("{SG_FN_SHADOW_CAMERA_POS}: vec4f"));
    }
    // Волна .gsf-3: handle-типы (sampler/texture) в WGSL — только параметры,
    // не возвраты: честная ошибка вместо невнятной от naga.
    for p in outputs {
        if sg_type_of_wgsl(&p.ty) == SgType::SamplerState || p.ty.contains("texture") {
            return Err(SgError::BadFunction {
                node: out_id,
                reason: format!(
                    "выход «{}»: {} не может быть возвратом функции (WGSL: handle-типы — только параметры)",
                    p.name, p.ty
                ),
            });
        }
    }
    let ret = if outputs.len() == 1 {
        function_type(&outputs[0].ty).to_owned()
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

/// Generate the compute entry with the unwrapped vertex block, while using
/// the exact raster template for material declarations and function planning.
pub(crate) fn vertex_compute_source(
    base: &str,
    compute: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    // Construct the raster declarations without prematurely evaluating its
    // raw vertex module. We must compose the raw function at the actual RT
    // compute entry too, so both raster and RT call the same vertex contract.
    let raw_vertex = graph.vertex_module_source();
    let mut graph_without_raw = None;
    if raw_vertex.is_some() {
        let mut copy = graph.clone();
        copy.set_vertex_module_source(None);
        graph_without_raw = Some(copy);
    }
    let host_graph = graph_without_raw.as_ref().unwrap_or(graph);
    let mut source = fragment_source_with(base, host_graph, statics, fns, custom)?;
    let plan = plan_functions(graph, fns)?;
    let env = CgEnv {
        statics,
        fn_names: &plan.names,
        fn_object_params6w: &plan.object_params6w,
        fn_shadow_camera_pos: &plan.shadow_camera_pos,
        fn_surface_frame: &plan.surface_frame,
        fn_relief_inputs: &plan.relief_inputs,
        custom,
        shadow: false,
        param_access: SgParameterAccess::Legacy,
    };
    let block = vertex_block(graph, false, &env)?;
    source.push('\n');
    source.push_str(&replace_all_spans(compute, SG_VS_BEGIN, SG_VS_END, &block));
    if let Some(raw_vertex) = raw_vertex {
        // A single canonical vertex evaluation is now shared by the graph
        // raster stages and the RT geometry arena writer. Previous-frame data
        // is not available in the RT arena; the compute host advertises an
        // invalid history rather than fabricating previous deformation.
        // Keep host imports ahead of user declarations so aliases can resolve
        // imported frame/material globals in the emitted Naga module.
        let at = source
            .rfind("\n#import")
            .map(|start| {
                source[start..]
                    .find('\n')
                    .map_or(source.len(), |end| start + end + 1)
            })
            .unwrap_or(0);
        source.insert_str(
            at,
            &format!("{}\n", crate::vertex_composition::MODULE_MARKER),
        );
        let layout_signature = custom.layout_hash()
            ^ crate::hash::fnv1a(base.as_bytes())
            ^ crate::hash::fnv1a(compute.as_bytes());
        let composed = crate::vertex_composition::compose_vertex_wgsl_cached(
            &source,
            raw_vertex,
            crate::vertex_composition::VertexPass::RayGeometry,
            layout_signature,
        )
        .map_err(|error| SgError::NodeKindForbidden {
            node: 0,
            reason: format!("RT raw vertex WGSL: {error}"),
        })?;
        source = composed.source.clone();
    }
    Ok(source)
}

fn generate_fragment(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
    shadow: bool,
    group: u32,
    screen_indirect_late: bool,
    material_pass_layout: Option<&crate::material_pass::MaterialPassLayout>,
    forward_screen_late: bool,
) -> Result<String, SgError> {
    generate_fragment_mode(
        base,
        graph,
        statics,
        inline_consts,
        fns,
        custom,
        shadow,
        group,
        screen_indirect_late,
        material_pass_layout,
        forward_screen_late,
        SgParameterAccess::Legacy,
    )
}

fn generate_fragment_mode(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
    shadow: bool,
    // Индекс биндинг-группы графовых ресурсов (sg_params/кастомные буферы/
    // пресеты/атлас теней/env). 1 — классика (geometry_sg сразу за frame),
    // 2 — forward-путь (между frame и geometry_sg влезает световой набор
    // shading.wgsl, пасс forward_lit, 2026-11-11).
    group: u32,
    // Поздний custom-indirect вариант: экранные GI/SSR читают группу 3;
    // false — ранние варианты (заглушки = 0).
    screen_indirect_late: bool,
    // MaterialPass: цели/форматы/чтения конкретного прохода. None — обычные
    // классы; Some — шаблон material_pass.wgsl и динамический output.
    material_pass_layout: Option<&crate::material_pass::MaterialPassLayout>,
    forward_screen_late: bool,
    param_access: SgParameterAccess,
) -> Result<String, SgError> {
    if graph.kind == SgKind::Decal {
        let function = decal_graph_function(graph, statics, fns, 1, inline_consts)?;
        return Ok(decal_shader_source(base, &[(1, function)]));
    }
    if graph.kind == SgKind::Function {
        return Err(SgError::BadFunction {
            node: 0,
            reason: "граф-функция не рендерится сам — вызывай его нодой «Вызов функции»".into(),
        });
    }
    if graph.kind == SgKind::MaterialPass && material_pass_layout.is_none() {
        return Err(SgError::NodeKindForbidden {
            node: 0,
            reason: "MaterialPass-граф требует layout прохода (color/depth/reads)".into(),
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
        fn_object_params6w: &plan.object_params6w,
        fn_shadow_camera_pos: &plan.shadow_camera_pos,
        fn_surface_frame: &plan.surface_frame,
        fn_relief_inputs: &plan.relief_inputs,
        custom,
        shadow,
        param_access,
    };
    let mut fn_defs = String::new();
    for (fname, uid, path) in &plan.order {
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: 0,
                path: path.clone(),
            });
        };
        fn_defs.push_str(&fn_def(fname, path, fg, &env, graph.kind)?);
    }

    // Кастомные интерполяторы (SG27g): реестр и валидация до эмиссии —
    // фрагмент читает in.sg_v_<имя>, вершина пишет. flatten — тот же,
    // что внутри surface/vertex-блоков (детерминирован, id совпадают).
    let flat = crate::shader_graph::prepare_graph(graph)?;
    let varyings = collect_varyings(&flat)?;
    // Экранные GI/SSR (custom_indirect): decls — по любому вхождению ноды
    // (тела fn_defs эмитятся все), а принудительный custom direct и late-
    // вариант — только по достижимым от выхода (болтающаяся нода материал
    // не меняет). Ранний deferred-вариант — direct-only (ноды = 0).
    let forward_vgsf =
        !shadow && screen_indirect_late && base == MESH_FORWARD_WGSL && !forward_screen_late;
    let screen_indirect_late = screen_indirect_late && !forward_vgsf;
    let has_screen_indirect = graph_has_screen_indirect_decls(graph, fns);
    let early_screen_indirect = graph_uses_screen_indirect(graph, fns) && !screen_indirect_late;
    let block = if shadow {
        shadow_block(graph, inline_consts, &env)?
    } else {
        surface_block_mode(
            graph,
            inline_consts,
            &env,
            false,
            early_screen_indirect,
            material_pass_layout,
        )?
    };
    let mut out = String::with_capacity(base.len() + block.len() + fn_defs.len());
    out.push_str(&base[..begin]);
    // Derivatives must be taken on the interpolated position outside user
    // Branch/Repeat control flow; function graphs share this fragment's plane.
    if !shadow && (block.contains("sg_custom_shadow(") || fn_defs.contains("sg_custom_shadow(")) {
        out.push_str(SG_SHADOW_RECEIVER_INIT);
    }
    out.push_str(&block);
    out.push_str(&base[end + SG_END.len()..]);
    if graph.kind == SgKind::Surface && !shadow {
        let output = Codegen::find_output(&flat, SgStage::Fragment)?;
        let [depth, coverage, visibility] = surface_relief_mask(&flat, output);
        if depth || coverage || visibility {
            super::relief_depth::specialize_source(&mut out, depth, coverage, visibility);
        }
    }
    if let Some(layout) = material_pass_layout {
        out = out.replace(SG_PASS_READ_DECLS, &material_pass_read_decls(layout));
        out = out.replace(SG_PASS_OUT_FIELDS, &material_pass_output_fields(layout));
    }
    // Vertex-стадия (SG18b): один и тот же блок — в ОБЕИ vs-функции
    // Константы пробы экрана (SG50, glass): спан %SG_PROBE_*% подменяется
    // декларациями из настроек графа; у прочих шаблонов маркеров нет —
    // replace_all_spans no-op. None — дефолтные значения шаблона.
    out = replace_all_spans(&out, SG_PROBE_BEGIN, SG_PROBE_END, &probe_consts(graph));
    // Элизия фиксированных проб прелюдии (glass): граф со своими пробами
    // или своим цветом не читает refr_color/refl_color/f — марш прелюдии
    // (2×SG_PROBE_STEPS тапов по глубине на пиксель) мёртв.
    out = elide_fixed_probe_prelude(out, &block);
    // (vs_mesh и vs_mesh_skinned). Нет ноды VertexOutput — маркеры пусты.
    let mut vblock = vertex_block(graph, inline_consts, &env)?;
    // The solver publishes FINAL local-space vertices, which already include
    // upstream skin/morph/material deformation. Reapplying the Shader Graph
    // would double-deform cloth. Non-solver meshes still evaluate the graph
    // here; the same block is shared by color, depth and shadow variants.
    if !inline_consts
        && !vblock.is_empty()
        && [
            MESH_WGSL,
            MESH_FORWARD_WGSL,
            MESH_FORWARD_FILL_WGSL,
            SG_SHADOW_WGSL,
            GLASS_WGSL,
            MATERIAL_PASS_WGSL,
        ]
        .contains(&base)
    {
        let previous_delta =
            if [MESH_WGSL, MESH_FORWARD_WGSL, MESH_FORWARD_FILL_WGSL].contains(&base) {
                "vs_prev_pos += vs_pos - graphon_pre_graph_position;\n"
            } else {
                ""
            };
        vblock = format!(
            "if object.params5.z != -2.0 {{\nlet graphon_pre_graph_position = vs_pos;\n{vblock}\n{previous_delta}}}\n"
        );
    }
    // The map is published only for the live, compatible triangle scene.
    // Other instances keep the exact generated raster deformation.
    if !inline_consts
        && !vblock.is_empty()
        && crate::raytracing::shared_deformation_enabled()
        && matches!(graph.kind, SgKind::Surface | SgKind::Glass)
        && [
            MESH_WGSL,
            MESH_FORWARD_WGSL,
            MESH_FORWARD_FILL_WGSL,
            SG_SHADOW_WGSL,
            GLASS_WGSL,
        ]
        .contains(&base)
    {
        let declarations = include_str!("../../../../shaders/triangle_shared_vertex.wgsl")
            .replace("@group(1)", &format!("@group({group})"));
        out.push('\n');
        out.push_str(&declarations);
        // Current and previous local-space positions come from the same
        // evaluated deformation. On an incompatible/missing history range
        // the lookup supplies the current position, never stale geometry.
        if [MESH_WGSL, MESH_FORWARD_WGSL, MESH_FORWARD_FILL_WGSL].contains(&base) {
            for previous in [
                "vs_pos+morph_motion",
                "prev_pos + (vs_pos - undeformed_pos)",
                "prev_pos",
            ] {
                out = out.replace(
                    &format!("vec4f({previous}, 1.0);"),
                    &format!(
                        "vec4f(select({previous}, sg_shared.previous, sg_shared.valid), 1.0);"
                    ),
                );
            }
        }
        let tangent = if base == GLASS_WGSL {
            ""
        } else {
            "vs_tan = sg_shared.tangent;
"
        };
        vblock = format!(
            "let sg_shared = sg_shared_vertex(oi, vi, u32(object.params4.y));
if sg_shared.valid {{
vs_pos = sg_shared.position;
vs_prev_pos = sg_shared.previous;
vs_nrm = sg_shared.normal;
{tangent}}} else {{
{vblock}
}}
"
        );
    }
    // Shadow, Glass and MaterialPass hosts also use the shared evaluation
    // contract. Their legacy templates do not carry motion-history locals,
    // so supply the same conservative per-vertex context at the marker.
    if [SG_SHADOW_WGSL, GLASS_WGSL, MATERIAL_PASS_WGSL].contains(&base)
        && graph.vertex_module_source().is_some()
    {
        let glass = base == GLASS_WGSL;
        let tangent = if glass {
            "var vs_tan = vec3f(1.0, 0.0, 0.0);\n"
        } else {
            ""
        };
        let sign = if glass { "1.0" } else { "in.tangent.w" };
        let prelude = format!(
            "{tangent}var vs_prev_pos = vs_pos;\n\
             var vs_prev_nrm = vs_nrm;\n\
             var vs_prev_tan = vs_tan;\n\
             let graphon_tangent_sign = {sign};\n\
             let graphon_composition_word = bitcast<u32>(object.params5.y);\n\
             let graphon_is_deformable = object.params5.z < -1.5;\n\
             var graphon_history_valid = select(1u, 0u,\n\
                 graphon_is_deformable &&\n\
                 (graphon_composition_word & 0x80000000u) != 0u);\n\
             let graphon_topology_generation = select(0u,\n\
                 graphon_composition_word & 0x7fffffffu, graphon_is_deformable);\n\
             let graphon_previous_topology_generation = graphon_topology_generation;\n\
             let graphon_tear_side = select(0u, vi, graphon_is_deformable);\n\
             let graphon_previous_tear_side = graphon_tear_side;\n"
        );
        vblock = format!("{prelude}{vblock}");
    }
    if graph.vertex_module_source().is_some() {
        // Deformable FINAL vertices were already modified on GPU before
        // raster/RT transfer. Re-evaluating the raw modifier here would
        // deform them a second time and break motion/BLAS parity.
        vblock.push_str("if object.params5.z != -2.0 {\n");
        vblock.push_str(crate::vertex_composition::EVAL_MARKER);
        vblock.push_str("\n}\n");
    }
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
            .map(|v| {
                format!(
                    "    @location({}) sg_v_{}: {},\n",
                    v.loc,
                    v.name,
                    v.ty.wgsl_name()
                )
            })
            .collect();
        // Строка маркера уходит целиком: пустой набор — бит-в-бит прежний
        // шаблон (золотые сравнения), иначе поля/записи вместо строки.
        let extra_line = format!("    {SG_VSOUT_EXTRA}\n");
        out = out.replace(&extra_line, &fields);
        let init_line = format!("    {SG_VSOUT_INIT}\n");
        match varying_init_block(graph, statics, inline_consts, custom, param_access)? {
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
        let decls = match param_access {
            SgParameterAccess::Legacy => sg_params_decls(graph.kind, group),
            SgParameterAccess::Storage(bindings) => super::sg_storage_parameter_decls(
                bindings.group,
                bindings.arena_binding,
                bindings.material_binding,
            ),
        };
        out.insert_str(0, &decls);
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
        out.insert_str(0, &surface_params_decls(custom, group));
    }
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::MaterialParameters { .. }))
    {
        out.insert_str(0, &material_params_decls(custom, group));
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
    // деклараций — тело функции может звать sg_custom_shadow. И root, и
    // .gsf проверяем после prepare_graph, чтобы ShadowAtten внутри Subgraph
    // не потерял необходимые декларации.
    let has_shadow_node = flat
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
        || plan.order.iter().any(|(_, uid, path)| {
            fns.resolve_fn(*uid, path)
                .and_then(|fg| prepare_graph(fg).ok())
                .is_some_and(|fg| {
                    fg.nodes
                        .iter()
                        .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
                })
        });
    // В обычном surface/material-pass нужен атлас. В ShadowCaster тот же
    // вызов получает neutral stub: читать depth attachment текущего пасса
    // нельзя, но из-за одной ноды больше не теряем всю alpha/cutout-цепочку.
    let has_shadow = !shadow && has_shadow_node;
    let has_shadow_stub = shadow && has_shadow_node;
    // Тени точечных (38d): тот же пер-графовый инжект, что у солнечного
    // атласа; в теневой вариант не идёт (таргет пасса — свой depth).
    let has_point_shadow = !shadow
        && (graph
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::PointShadowAtten))
            || plan.order.iter().any(|(_, uid, path)| {
                fns.resolve_fn(*uid, path).is_some_and(|fg| {
                    fg.nodes
                        .iter()
                        .any(|n| matches!(n.kind, SgNodeKind::PointShadowAtten))
                })
            }));
    let has_apv = !shadow
        && (flat.nodes.iter().any(|n| {
            matches!(
                n.kind,
                SgNodeKind::SampleIrradiance | SgNodeKind::SampleApvGi
            )
        }) || plan.order.iter().any(|(_, uid, path)| {
            fns.resolve_fn(*uid, path).is_some_and(|fg| {
                fg.nodes.iter().any(|n| {
                    matches!(
                        n.kind,
                        SgNodeKind::SampleIrradiance | SgNodeKind::SampleApvGi
                    )
                })
            })
        }));
    let has_reflection_probe = !shadow
        && (flat
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::SampleReflectionProbe))
            || !plan.object_params6w.is_empty());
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
    // Planar reflections (Этап 5): нода «Планарное отражение» — в графе или
    // в .gsf-функциях графа.
    let has_planar = graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::PlanarReflection))
        || plan.order.iter().any(|(_, uid, path)| {
            fns.resolve_fn(*uid, path).is_some_and(|fg| {
                fg.nodes
                    .iter()
                    .any(|n| matches!(n.kind, SgNodeKind::PlanarReflection))
            })
        });
    // Пресеты сэмплеров (g1b11..): декларации только задействованных —
    // поиск имени в итоговом WGSL (блок + тела функций). Неиспользуемые
    // биндинги layout'а декларировать не требуется (wgpu сверяет только
    // объявленное; RESERVED гарантирует, что имя не подменит пользователь).
    let preset_decls: String = SG_PRESETS
        .iter()
        .enumerate()
        .filter(|(_, p)| out.contains(p.name) || fn_defs.contains(p.name))
        .map(|(i, p)| {
            format!(
                "@group({group}) @binding({}) var {}: sampler;\n",
                SG_PRESET_BINDING_BASE + i as u32,
                p.name
            )
        })
        .collect();
    let uses_call = |name: &str| out.contains(name) || fn_defs.contains(name);
    let has_apv_alias = uses_call("sg_sample_apv_gi(");
    let contact_forward = !shadow && base == MESH_FORWARD_WGSL;
    let contact_live = !shadow && (contact_forward || screen_indirect_late);
    let contact_node = uses_call("sg_contact_shadow(");
    let vgsf_calls = [
        "sg_vgsf_raw(",
        "sg_vgsf_variance(",
        "sg_vgsf_penumbra(",
        "sg_vgsf_hit_distance(",
        "sg_vgsf_confidence(",
    ]
    .iter()
    .any(|name| uses_call(name));
    let vgsf_live = !shadow && (screen_indirect_late || forward_vgsf);
    let vgsf_decls = vgsf_calls || (has_shadow && vgsf_live);
    let contact_decls = contact_node || (has_shadow && contact_live);
    let has_directional_calls = [
        "sg_sample_directional_gi(",
        "sg_gi_dominant_direction(",
        "sg_gi_directionality(",
        "sg_gi_confidence(",
    ]
    .iter()
    .any(|name| uses_call(name));
    let uses_spom = uses_call("sg_spom_trace(");
    let uses_texture_refs = uses_spom
        || fn_defs.contains("SgTexture2DRef")
        || out.contains("sg_resource_")
        || out.contains("SgTexture2DRef(");
    if uses_texture_refs
        || has_shadow
        || has_shadow_stub
        || has_apv_alias
        || has_point_shadow
        || has_apv
        || has_reflection_probe
        || has_env
        || has_planar
        || has_screen_indirect
        || contact_decls
        || vgsf_decls
        || !fn_defs.is_empty()
        || !preset_decls.is_empty()
    {
        let at = out
            .rfind("\n#import")
            .map(|i| out[i..].find('\n').map_or(out.len(), |j| i + j + 1))
            .unwrap_or(0);
        let mut insert = String::new();
        // Декларации — константы с @group(1): для forward (group != 1)
        // строка группы переписывается (текстов немного, затрат нет).
        let rebind = |decls: &'static str| -> String {
            if group == 1 {
                decls.to_string()
            } else {
                decls.replace("@group(1)", &format!("@group({group})"))
            }
        };
        if has_shadow {
            let mut decls = rebind(SG_SHADOW_DECLS);
            if forward_screen_late {
                // Both SG and shared lighting refer to the identical live main-camera atlas.
                decls = decls
                    .lines()
                    .filter(|l| !l.contains(" var sg_shadow_atlas:"))
                    .collect::<Vec<_>>()
                    .join("\n")
                    .replace("sg_shadow_atlas", "sun_shadow_atlas");
                decls.push('\n');
            }
            if vgsf_live {
                insert.push_str(&decls.replace(
                    "return mix(1.0, vis, strength);",
                    "let filtered = sg_vgsf_final(world);\n    if filtered >= 0.0 { return mix(1.0, filtered, strength); }\n    return min(mix(1.0, vis, strength), sg_contact_shadow(world, -1.0));",
                ));
            } else if contact_live {
                insert.push_str(&decls.replace(
                    "return mix(1.0, vis, strength);",
                    "return min(mix(1.0, vis, strength), sg_contact_shadow(world, -1.0));",
                ));
            } else {
                insert.push_str(&decls);
            }
        } else if has_shadow_stub {
            insert.push_str(SG_SHADOW_CASTER_STUB);
        }
        if has_point_shadow {
            let decls = rebind(SG_POINT_SHADOW_DECLS);
            if forward_screen_late {
                for line in decls
                    .lines()
                    .filter(|l| !l.contains(" var sg_point_atlas:"))
                {
                    insert.push_str(&line.replace("sg_point_atlas", "point_atlas"));
                    insert.push('\n');
                }
            } else {
                insert.push_str(&decls);
            }
        }
        if has_apv || (!shadow && has_apv_alias) {
            insert.push_str(&rebind(SG_APV_DECLS));
            if has_apv_alias {
                insert.push_str(SG_APV_GI_ALIAS);
            }
        } else if shadow && has_apv_alias {
            insert.push_str(SG_APV_GI_SHADOW_STUB);
        }
        if has_reflection_probe {
            insert.push_str(&rebind(SG_REFLECTION_PROBE_DECLS));
        }
        if has_env {
            insert.push_str(&rebind(SG_ENV_DECLS));
        }
        if has_planar {
            // Этап 9 доработки отражений: биндинги зависят от шаблона —
            // geometry-sg группа surface-пайплайнов держит PlanarParams/
            // зеркало на b4/b5, glass-группы (bgl_glass/bgl_glass_sg) — на
            // b7/b8 (b5 у SG-варианта занята страницей параметров).
            let decls = if base == crate::shader_graph::GLASS_WGSL {
                SG_PLANAR_DECLS_GLASS
            } else {
                SG_PLANAR_DECLS
            };
            insert.push_str(&rebind(decls));
        }
        if has_screen_indirect {
            // Группа 3 зашита в decls (late) либо отсутствует (stubs):
            // rebind не применяется. До fn_defs — тела .gsf могут звать
            // sg_sample_screen_gi/sg_sample_ssr.
            if screen_indirect_late {
                if forward_screen_late {
                    let mut decls = String::new();
                    for line in SG_SCREEN_INDIRECT_DECLS.lines().filter(|l| {
                        !l.contains(" var sg_gi_mask:") && !l.contains(" var sg_gi_normal:")
                    }) {
                        decls.push_str(
                            &line
                                .replace("sg_gi_mask", "forward_receiver_mask")
                                .replace("sg_gi_normal", "forward_receiver_g1"),
                        );
                        decls.push('\n');
                    }
                    insert.push_str(&decls);
                } else {
                    insert.push_str(SG_SCREEN_INDIRECT_DECLS);
                }
            } else {
                insert.push_str(SG_SCREEN_INDIRECT_STUBS);
                if has_directional_calls {
                    insert.push_str(SG_DIRECTIONAL_GI_STUBS);
                }
            }
        }
        if contact_decls {
            if contact_live {
                insert.push_str(SG_CONTACT_READ);
                insert.push_str(if contact_forward {
                    SG_CONTACT_FORWARD
                } else {
                    SG_CONTACT_LATE
                });
            } else {
                insert.push_str(SG_CONTACT_STUB);
            }
        }
        if vgsf_decls {
            if forward_screen_late && vgsf_live {
                for line in SG_VGSF_LATE
                    .lines()
                    .filter(|l| !l.contains(" var sg_vgsf_final_tex:"))
                {
                    insert.push_str(&line.replace("sg_vgsf_final_tex", "shadow_vis"));
                    insert.push('\n');
                }
            } else {
                insert.push_str(if vgsf_live {
                    SG_VGSF_LATE
                } else {
                    SG_VGSF_STUBS
                });
            }
        }
        insert.push_str(&preset_decls);
        if uses_texture_refs {
            insert.push_str(include_str!("../../../../shaders/sg_texture_ref.wgsl"));
        }
        if uses_spom {
            insert.push_str(include_str!("../../../../shaders/sg_spom.wgsl"));
        }
        insert.push_str(&fn_defs);
        out.insert_str(at, &insert);
    }

    // The late screen-indirect group supplies these five physical views already.
    // Rebind only named engine declarations, before vertex composition / validation;
    // no user WGSL identifier or bind-group entry is silently rewritten.
    if forward_screen_late {
        // This call is in the engine-owned Forward light epilogue, shared by
        // ordinary and split MRT. Base/Fill/capture never consume the scratch.
        out = out.replace(
            "let receiver = forward_decal_material(",
            "let receiver = forward_live_decal_material(",
        );
        out = crate::resources::try_resolve_imports(&out)
            .map_err(|reason| SgError::NodeKindForbidden { node: 0, reason })?;
        for (binding, group, new_binding, name) in [
            (1, 3, 9, "forward_receiver_g1"),
            (3, 3, 8, "forward_receiver_mask"),
            (6, 3, 16, "shadow_vis"),
            (17, 3, 11, "local_contact_mask"),
            (18, 3, 10, "sg_contact_sun"),
            (8, 2, 24, "point_atlas"),
            (15, 2, 6, "sun_shadow_atlas"),
        ] {
            out = out.replace(
                &format!("@group(1) @binding({binding}) var {name}:"),
                &format!("@group({group}) @binding({new_binding}) var {name}:"),
            );
        }
    }

    // Raw vertex modules are composed only after the normal Shader Graph host
    // is complete. This gives Naga the real pass resources and guarantees that
    // the same user evaluation is linked into GBuffer, Forward, depth-derived
    // variants and shadow hosts without per-template author edits.
    if let Some(vertex_source) = graph.vertex_module_source() {
        let at = out
            .rfind(
                "
#import",
            )
            .map(|i| out[i..].find('\n').map_or(out.len(), |j| i + j + 1))
            .unwrap_or(0);
        out.insert_str(
            at,
            &format!(
                "{}
",
                crate::vertex_composition::MODULE_MARKER
            ),
        );
        let pass = if base == SG_SHADOW_WGSL {
            crate::vertex_composition::VertexPass::Shadow
        } else if [MESH_FORWARD_WGSL, MESH_FORWARD_FILL_WGSL, GLASS_WGSL].contains(&base) {
            crate::vertex_composition::VertexPass::Forward
        } else {
            crate::vertex_composition::VertexPass::GBuffer
        };
        let layout_signature =
            custom.layout_hash() ^ ((group as u64) << 56) ^ crate::hash::fnv1a(base.as_bytes());
        let composed = crate::vertex_composition::compose_vertex_wgsl_cached(
            &out,
            vertex_source,
            pass,
            layout_signature,
        )
        .map_err(|error| SgError::NodeKindForbidden {
            node: 0,
            reason: format!("raw vertex WGSL: {error}"),
        })?;
        out = composed.source.clone();
    }
    if !graph.render_state.screen_space_reflections {
        // G2.g was a fixed 0.04 and is not used as F0 by lighting.
        // Preserve the stock export template byte-for-byte; only opted-out hosts
        // replace their known G2 write or fixed glass-reflection probe.
        out = out
            .replace("\r\n", "\n")
            .replace(
                "0.04,\n        clamp(surface.shading_model",
                "1.0, //%SG_SSR_RECEIVER%\n        clamp(surface.shading_model",
            )
            .replace(
                "clamp(sg_metal, 0.0, 1.0), 0.04,",
                "clamp(sg_metal, 0.0, 1.0), 1.0, //%SG_SSR_RECEIVER%",
            )
            .replace(
                "let refl_uv = screen_probe(p_view, refl_view);",
                "let refl_uv = vec2f(-1.0); // SSR disabled",
            );
        out = out.replace(
            "return textureSampleLevel(sg_ssr_delta, material_sampler, uv, 0).rgb;",
            "return vec3f(0.0);",
        );
    }
    // The late-screen group uses b0 for GI and b17 for the same
    // prepass depth as the Forward fill and base passes.
    if forward_screen_late {
        out = out.replace(
            "@group(3) @binding(0) var fade_depth: texture_depth_2d;",
            "@group(3) @binding(17) var fade_depth: texture_depth_2d;",
        );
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

/// Элизия спана фиксированных проб прелюдии стекла: граф со своими пробами
/// или своим цветом не читает refr_color/refl_color/f — марш прелюдии
/// (2×SG_PROBE_STEPS тапов по глубине на пиксель) мёртв. Спан вырезается
/// целиком, только если блок к нему не обращается (слово-границы: «f» ≠
/// «vec4f», «refr» ≠ «refr_uv») — обращение сегодня возможно только из
/// кастомных фрагментов/импорта, но ветка оставлена как страховка. Маркеры
/// снимаются в обеих ветках — иначе в выводе остались бы строки-маркеры.
pub(crate) fn elide_fixed_probe_prelude(out: String, block: &str) -> String {
    const PRELUDE_IDENTS: [&str; 9] = [
        "refr",
        "refr_view",
        "refr_uv",
        "refr_color",
        "refl",
        "refl_view",
        "refl_uv",
        "refl_color",
        "f",
    ];
    if !out.contains(SG_FIXED_PROBE_BEGIN) {
        return out;
    }
    if PRELUDE_IDENTS.iter().any(|id| contains_ident(block, id)) {
        out.replace(&format!("    {SG_FIXED_PROBE_BEGIN}\n"), "")
            .replace(&format!("    {SG_FIXED_PROBE_END}\n"), "")
    } else {
        cut_span_lines(&out, SG_FIXED_PROBE_BEGIN, SG_FIXED_PROBE_END)
    }
}

/// Содержит ли текст идентификатор как целое слово: границы — не
/// `[A-Za-z0-9_]`. «f» не совпадает с «vec4f»/«f32», «refr» — с «refr_uv».
pub(crate) fn contains_ident(text: &str, ident: &str) -> bool {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(pos) = text[start..].find(ident) {
        let abs = start + pos;
        let before_ok = abs == 0 || !is_ident(bytes[abs - 1]);
        let after = abs + ident.len();
        let after_ok = after >= bytes.len() || !is_ident(bytes[after]);
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Вырезает строки маркеров вместе со спаном между ними: от начала строки
/// begin-маркера до конца строки end-маркера. Элизия фиксированных проб
/// glass — без «хвоста» из пробелов на месте begin-маркера, как дал бы
/// replace_all_spans: импортёр сводит генерат с шаблоном построчно, обе
/// формы (спан на месте / вырезан) после этого срезают одинаково.
pub fn cut_span_lines(base: &str, begin: &str, end: &str) -> String {
    let (Some(b), Some(e)) = (base.find(begin), base.find(end)) else {
        return base.to_string();
    };
    let line_start = base[..b].rfind('\n').map_or(0, |i| i + 1);
    let after = e + end.len();
    let line_end = base[after..]
        .find('\n')
        .map_or(base.len(), |i| after + i + 1);
    format!("{}{}", &base[..line_start], &base[line_end..])
}

/// Декларация страницы параметров (SG8). Биндинг зависит от класса графа:
/// Surface — b3 свободный слот bgl_geometry_sg, Glass — b5 bgl_glass_sg,
/// Post и Sky — b4 bgl_sg_post (sky-бейк переиспользует пост-лейаут),
/// Compute — b5 bgl_sg_compute.
pub(crate) fn sg_params_decls(kind: SgKind, group: u32) -> String {
    sg_params_decls_with_banks(
        kind,
        group,
        SG_TEX_TRANSFORM_BASE,
        SG_CONST_BASE,
        SG_PAGE_ROWS,
    )
}

// Also used by the importer to recognize the exact previous generated ABI.
pub(crate) fn sg_params_decls_with_banks(
    kind: SgKind,
    group: u32,
    uv_base: usize,
    const_base: usize,
    page_rows: usize,
) -> String {
    let binding = match kind {
        SgKind::Surface | SgKind::MaterialPass => 3,
        SgKind::Glass => 5,
        SgKind::Post | SgKind::Sky | SgKind::Particle | SgKind::Volume | SgKind::Decal => 4,
        SgKind::Compute => 5,
        // Функция своей страницы не имеет (параметры запрещены, SG19).
        SgKind::Function => 3,
        // Свободный граф (SG20a) тоже — ресурсов страниц не занимает.
        SgKind::Free => 3,
    };
    format!(
        "// Параметры и константы шейдер-графа (SG8/SG17a): страница uniform \
         кадра; строки 0..{uv_base} — параметры (позиция в таблице \
         params), {uv_base}..{const_base} — трансформы UV \
         текстурных параметров (по слоту параметра: tiling .xy, offset .zw), \
         {const_base}..{page_rows} — константы (позиция по \
         возрастанию id ноды).\n\
         struct SgParams {{\n    data: array<vec4f, {page_rows}>,\n}}\n\
         @group({group}) @binding({binding}) var<uniform> sg_params: SgParams;\n\n"
    )
}

/// Декларация буфера кастомных параметров поверхностей (42a) — b9.
pub(crate) fn surface_params_decls(custom: &SgCustomParams, group: u32) -> String {
    custom_params_decls(
        custom.block_rows_of(true),
        9,
        "sg_surface_params",
        "поверхностей (42a)",
        group,
    )
}

/// Декларация буфера материальных параметров (42b) — b10, зеркально
/// поверхностному.
pub(crate) fn material_params_decls(custom: &SgCustomParams, group: u32) -> String {
    custom_params_decls(
        custom.block_rows_of(false),
        10,
        "sg_material_params",
        "материала (42b)",
        group,
    )
}

/// Общая форма декларации (42a/42b): плоский array<vec4<u32>> (элемент
/// 16 Б — min_binding_size лейаута не зависит от layout), блоки по строкам
/// на инстанс, индекс — obj (flat-индекс из vs).
fn custom_params_decls(rows: u32, binding: u32, name: &str, what: &str, group: u32) -> String {
    format!(
        "// Кастомные параметры {what}: блоки по {rows} строк vec4<u32>          на инстанс — built-in (object_id, surface_index, instance,          material_slot) + по слову u32 на параметр layout'а проекта          («Мир → Кастомные параметры»). Индекс блока — obj (flat из vs).
         @group({group}) @binding({binding}) var<storage, read> {name}: array<vec4<u32>>;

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
    surface_block_mode(graph, inline_consts, env, false, false, None)
}

/// Теневой блок: редукция до порта «Альфа» (обратный DFS от одного порта
/// выхода — теневой вариант не считает всю поверхность), финал — только
/// sg_alpha + флаг sg_alpha_from_graph (эпилог sg_shadow.wgsl снимает
/// текстурный гейт среза: граф замещает текстуру слота; у частиц финал —
/// sg_particle_alpha), TBN-эпилог поверхности опущен (нормаль тени не нужна).
fn shadow_block(graph: &ShaderGraph, inline_consts: bool, env: &CgEnv) -> Result<String, SgError> {
    surface_block_mode(graph, inline_consts, env, true, false, None)
}

// Appending sockets keeps the serialized 0..12 indices stable. An explicit
// expression also opts in, but a stored numeric neutral (for example 1.00)
// must not silently force an expensive depth-writing variant.
fn surface_relief_mask(graph: &ShaderGraph, output: u64) -> [bool; 3] {
    let node = graph
        .nodes
        .iter()
        .find(|n| n.id == output)
        .expect("validated Surface output");
    [
        (13, "relief_depth_offset", 0.0),
        (14, "relief_coverage", 1.0),
        (15, "relief_visibility", 1.0),
    ]
    .map(|(socket, name, neutral)| {
        graph
            .edges
            .iter()
            .any(|e| e.to_node == output && e.to_port == socket)
            || node.defaults.get(name).is_some_and(|s| {
                s.trim().trim_end_matches('f').parse::<f32>().ok() != Some(neutral)
            })
    })
}

fn surface_block_mode(
    graph: &ShaderGraph,
    inline_consts: bool,
    env: &CgEnv,
    shadow: bool,
    // Ранний deferred-вариант графа с экранными GI/SSR: принудительный
    // custom direct (shading model 1) — поздний проход заменит весь цвет,
    // поэтому движковой прямой свет не нужен.
    force_custom_direct: bool,
    material_pass_layout: Option<&crate::material_pass::MaterialPassLayout>,
) -> Result<String, SgError> {
    // Подграфы (SG10c) кодогену прозрачны: разворачиваются до плоского графа.
    let graph = &crate::shader_graph::prepare_graph(graph)?;
    let class_finals = template_for(graph.kind)
        .map_err(|reason| SgError::NoTemplate {
            kind: graph.kind,
            reason,
        })?
        .1;
    // Теневая редукция: достижимость только от порта «Альфа». У surface
    // финал называется sg_alpha (эпилог sg_shadow.wgsl), у частиц —
    // sg_particle_alpha (particles_shadow.wgsl); старые порты не сдвигаются.
    let alpha_final: &str = if graph.kind == SgKind::Particle {
        "sg_particle_alpha"
    } else {
        "sg_alpha"
    };
    let prune_ports: Option<Vec<u32>> = if shadow {
        let alpha = class_finals
            .iter()
            .position(|f| *f == alpha_final)
            .ok_or_else(|| SgError::NoTemplate {
                kind: graph.kind,
                reason: "у класса нет порта «Альфа» — теневой вариант недоступен".into(),
            })? as u32;
        Some(vec![alpha])
    } else {
        None
    };
    let ctx = Codegen::new_with_fns(
        graph,
        env.statics,
        inline_consts,
        SgStage::Fragment,
        env.fn_names,
        env.fn_object_params6w,
        env.fn_shadow_camera_pos,
        env.fn_surface_frame,
        env.fn_relief_inputs,
        env.custom,
        graph.kind,
        prune_ports.as_deref(),
        env.param_access,
    )?;
    let ctx = match material_pass_layout {
        Some(layout) => ctx.with_material_pass_layout(layout),
        None => ctx,
    }
    .with_shadow_context(shadow);
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}»: {} нод, {} связей (сгенерировано, не правится руками).{}",
            graph.name,
            ctx.reachable.len(),
            graph.edges.len(),
            if shadow {
                " Теневая редукция: поддерево «Альфа»."
            } else {
                ""
            },
        ),
    )?;
    // Финальные переменные (под маркерами их читает выход шаблона).
    // Теневая редукция: единственный финал — sg_alpha (surface) или
    // sg_particle_alpha (частицы), читается строго с порта «Альфа» (индекс
    // в таблице финалов класса), не с порта 0.
    let out_id = ctx.output_id;
    if shadow {
        let alpha_port = &ctx.node(out_id).kind.inputs()
            [prune_ports.as_ref().expect("теневой блок без прунинга")[0] as usize];
        let expr = ctx.input_expr(out_id, alpha_port)?;
        lines.push(format!("    let {alpha_final} = {expr};"));
        if graph.kind != SgKind::Particle {
            lines.push("    let sg_alpha_from_graph = true;".to_string());
        }
    } else if graph.kind == SgKind::MaterialPass {
        let layout = material_pass_layout.ok_or_else(|| SgError::NodeKindForbidden {
            node: out_id,
            reason: "MaterialPass-граф компилируется только с layout прохода".into(),
        })?;
        material_pass_final_lines(&ctx, out_id, layout, &mut lines)?;
    } else {
        let final_names = class_finals;
        for (port, name) in ctx.node(out_id).kind.inputs().iter().zip(final_names) {
            let expr = if force_custom_direct && *name == "sg_shading_model" {
                "1.0".to_string()
            } else {
                ctx.input_expr(out_id, port)?
            };
            lines.push(format!("    let {name} = {expr};"));
        }
    }
    if graph.kind == SgKind::Surface && !shadow {
        for (active, port) in surface_relief_mask(graph, out_id)
            .into_iter()
            .zip(ctx.node(out_id).kind.inputs().iter().skip(13))
        {
            if active {
                let expr = ctx.input_expr(out_id, port)?;
                lines.push(format!("    let sg_{} = {expr};", port.name));
            }
        }
    }
    let mut s = lines.join("\n");
    s.push('\n');
    if graph.kind == SgKind::Surface && !shadow {
        // Эпилог TBN (SG7b): n_view обязан определить и блок графа, и
        // дефолтное тело шаблона (внутри маркеров).
        s.push_str(SURFACE_EPILOGUE);
    }
    Ok(s)
}

/// Generate a callable decal evaluator, with its own parameter page. Names
/// of called .gsf functions are scoped to this evaluator so different decal
/// materials can share one shader without symbol collisions.
pub(crate) fn decal_graph_function(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    index: u32,
    inline_consts: bool,
) -> Result<String, SgError> {
    let mut plan = plan_functions(graph, fns)?;
    for name in plan.names.values_mut() {
        *name = format!("decal{index}_{name}");
    }
    for (name, _, _) in &mut plan.order {
        *name = format!("decal{index}_{name}");
    }
    let custom = SgCustomParams::default();
    let env = CgEnv {
        statics,
        fn_names: &plan.names,
        fn_object_params6w: &plan.object_params6w,
        fn_shadow_camera_pos: &plan.shadow_camera_pos,
        fn_surface_frame: &plan.surface_frame,
        fn_relief_inputs: &plan.relief_inputs,
        custom: &custom,
        shadow: false,
        param_access: SgParameterAccess::Legacy,
    };
    let mut source = String::new();
    for (name, uid, path) in &plan.order {
        let fg = fns
            .resolve_fn(*uid, path)
            .ok_or_else(|| SgError::FnMissing {
                node: 0,
                path: path.clone(),
            })?;
        source.push_str(&fn_def(name, path, fg, &env, SgKind::Decal)?);
    }
    source.push_str(&format!("fn decal_graph_{index}_body(in: DecalIn, sg_params: SgParams, object: DecalObject) -> DecalGraphSample {{\n"));
    for c in &graph.consts {
        source.push_str(&c.wgsl_decl());
        source.push('\n');
    }
    source.push_str(&surface_block_mode(
        graph,
        inline_consts,
        &env,
        false,
        false,
        None,
    )?);
    source.push_str("return DecalGraphSample(true, sg_albedo, sg_opacity, sg_normal, sg_normal_strength, sg_rough, sg_metal, sg_angle_fade, sg_depth_fade);\n}\n");
    // Number call sites so a divergent branch cannot borrow another sample's
    // coordinates during the finite-difference replay. The order and all
    // explicit LOD/Grad operations remain unchanged.
    let mut parts = source.split("textureSample(");
    let mut rewritten = parts.next().unwrap_or_default().to_owned();
    let mut sites = 0u32;
    for part in parts {
        sites += 1;
        rewritten.push_str(&format!("decal_sample({sites}u, "));
        rewritten.push_str(part);
    }
    rewritten.push_str(&format!("fn decal_graph_{index}(in: DecalIn, in_x: DecalIn, in_y: DecalIn, sg_params: SgParams, object: DecalObject) -> DecalGraphSample {{\n"));
    if sites > 0 {
        rewritten.push_str(&format!("decal_fallback_dx = in_x.uv - in.uv;\ndecal_fallback_dy = in_y.uv - in.uv;\ndecal_phase = 0u; decal_cursor = 0u;\nlet replay_x = decal_graph_{index}_body(in_x, sg_params, object);\ndecal_count_x = decal_cursor;\ndecal_phase = 1u; decal_cursor = 0u;\nlet replay_y = decal_graph_{index}_body(in_y, sg_params, object);\ndecal_count_y = decal_cursor;\ndecal_phase = 2u; decal_cursor = 0u;\n"));
    }
    rewritten.push_str(&format!(
        "return decal_graph_{index}_body(in, sg_params, object);\n}}\n"
    ));
    Ok(rewritten)
}

pub(crate) fn decal_shader_source(base: &str, functions: &[(u32, String)]) -> String {
    let mut definitions = String::new();
    let mut cases = String::new();
    for (index, function) in functions {
        definitions.push_str(function);
        cases.push_str(&format!(
            "case {index}u: {{ return decal_graph_{index}(in, in_x, in_y, sg_params, object); }}\n"
        ));
    }
    base.replace("//%DECAL_GRAPH_FUNCTIONS%", &definitions)
        .replace("//%DECAL_GRAPH_CASES%", &cases)
}

/// Финальные присваивания MaterialPass: color-пины → `mp_out.colorN`
/// (адаптер под формат target) и опциональный frag_depth.
fn material_pass_final_lines(
    ctx: &Codegen<'_>,
    out_id: u64,
    layout: &crate::material_pass::MaterialPassLayout,
    lines: &mut Vec<String>,
) -> Result<(), SgError> {
    let SgNodeKind::MaterialPassOutput { outputs, depth } = &ctx.node(out_id).kind else {
        return Err(SgError::NodeKindForbidden {
            node: out_id,
            reason: "MaterialPass: выход должен быть MaterialPassOutput".into(),
        });
    };
    if outputs.len() != layout.colors.len() {
        return Err(SgError::NodeKindForbidden {
            node: out_id,
            reason: format!(
                "MaterialPass: {} color-пинов при {} color targets",
                outputs.len(),
                layout.colors.len()
            ),
        });
    }
    if *depth != layout.depth.as_ref().is_some_and(|d| d.output) {
        return Err(SgError::NodeKindForbidden {
            node: out_id,
            reason: "MaterialPass: флаг depth выхода не совпадает с depth.output пасса".into(),
        });
    }
    let ports = ctx.node(out_id).kind.inputs();
    for (i, color) in layout.colors.iter().enumerate() {
        let expr = ctx.input_expr(out_id, &ports[i])?;
        // input_expr уже привёл источник к объявленному vec4-пину выхода.
        // Повторное использование исходной ширины здесь давало двойной
        // coerce (`vec4f(vec4f(v, 0), 0)`) и невалидный WGSL.
        let from = ports[i].ty;
        let ty = crate::material_pass::color_type(color.format).map_err(|reason| {
            SgError::NodeKindForbidden {
                node: out_id,
                reason: format!("MaterialPass color {i}: {reason}"),
            }
        })?;
        let value = pass_color_expr(expr, from, ty, out_id)?;
        lines.push(format!("    mp_out.color{i} = {value};"));
    }
    if *depth {
        let port = &ports[layout.colors.len()];
        let expr = ctx.input_expr(out_id, port)?;
        let from = ctx.input_type(out_id, layout.colors.len() as u32, port);
        if from.width() != 1 || from.is_bool() {
            return Err(SgError::TypeMismatch {
                node: out_id,
                port: "depth".into(),
                want: SgType::Scalar,
                got: from,
            });
        }
        lines.push(format!("    mp_out.depth = {expr};"));
    }
    Ok(())
}

fn pass_color_expr(
    expr: String,
    from: SgType,
    target: crate::material_pass::PassColorType,
    node: u64,
) -> Result<String, SgError> {
    use crate::material_pass::PassColorType as T;
    if from.is_bool() {
        return Err(SgError::TypeMismatch {
            node,
            port: "color".into(),
            want: SgType::Vec4,
            got: from,
        });
    }
    Ok(match target {
        T::Vec4f => splat(&expr, from, SgType::Vec4),
        T::Vec2f => match from {
            SgType::Scalar => format!("vec2f({expr})"),
            SgType::Vec2 => expr,
            _ => format!("{expr}.xy"),
        },
        T::F32 => {
            if from.width() == 1 {
                expr
            } else {
                format!("{expr}.x")
            }
        }
        T::Vec4u => format!("vec4u(max({expr}, vec4f(0.0)))"),
        T::U32 => {
            if from.width() == 1 {
                format!("u32(max({expr}, 0.0))")
            } else {
                format!("u32(max({expr}.x, 0.0))")
            }
        }
    })
}

/// Декларации group(2) для PassTargetRead. Порядок = layout.reads; тот же
/// порядок использует bind group в runtime.
fn material_pass_read_decls(layout: &crate::material_pass::MaterialPassLayout) -> String {
    use crate::material_pass::PassReadType;
    let mut s = String::new();
    for (i, r) in layout.reads.iter().enumerate() {
        let ty = match r.ty {
            PassReadType::FloatFilterable | PassReadType::FloatUnfilterable => "texture_2d<f32>",
            PassReadType::Depth => "texture_depth_2d",
            PassReadType::Uint => "texture_2d<u32>",
        };
        s.push_str(&format!(
            "@group(2) @binding({i}) var sg_mp_read_{i}: {ty}; // read «{}»\n",
            r.name
        ));
    }
    s
}

/// Поля fragment output по форматам color targets + frag_depth.
fn material_pass_output_fields(layout: &crate::material_pass::MaterialPassLayout) -> String {
    let mut s = String::new();
    for (i, c) in layout.colors.iter().enumerate() {
        let ty = crate::material_pass::color_type(c.format)
            .map(|t| t.wgsl())
            .unwrap_or("vec4f");
        s.push_str(&format!("    @location({i}) color{i}: {ty},\n"));
    }
    if layout.depth.as_ref().is_some_and(|d| d.output) {
        s.push_str("    @builtin(frag_depth) depth: f32,\n");
    }
    s
}

/// Константы пробы экрана (SG50): подмена спана %SG_PROBE_*% в glass.wgsl
/// декларациями из настроек графа. None/нефинитные — дефолт (поведение
/// прежнее: 16 шагов, шаг 0.12, кап 30.72 view-юнитов).
fn probe_consts(graph: &ShaderGraph) -> String {
    let p = graph.probe.unwrap_or_default().sanitized();
    // Без имени графа: round-trip WGSL→граф имя не восстанавливает —
    // регенерация обязана совпадать бит-в-бит (verify импортёра).
    format!(
        "// Константы пробы экрана (SG50): подставлено кодогеном из настроек графа.\nconst SG_PROBE_STEPS: u32 = {}u;\nconst SG_PROBE_STEP0: f32 = {};\nconst SG_PROBE_MAX_T: f32 = {};\nconst SG_PROBE_REFINE_STEPS: u32 = {}u;\nconst SG_PROBE_DEPTH_BIAS: f32 = {};\nconst SG_PROBE_REFLECTION_MISS: vec3f = vec3f({}, {}, {});\nconst SG_PROBE_REFRACTION_MISS: vec3f = vec3f({}, {}, {});\nconst SG_PROBE_REFLECTION_SKY: bool = {};\nconst SG_PROBE_REFRACTION_SKY: bool = {};\nconst SG_PROBE_DEBUG: u32 = {}u;\n",
        p.steps,
        p.step0,
        p.max_t,
        p.refine_steps,
        p.depth_bias,
        p.reflection_miss_color[0],
        p.reflection_miss_color[1],
        p.reflection_miss_color[2],
        p.refraction_miss_color[0],
        p.refraction_miss_color[1],
        p.refraction_miss_color[2],
        p.reflection_miss_sky,
        p.refraction_miss_sky,
        p.debug_view as u32
    )
}

/// Тело vertex-стадии (SG18b): смещения позиции/нормали/тангента. Вставляется
/// в ОБЕ vs-функции mesh.wgsl (SG18b) и в vs_glass (SG52) между
/// %SG_VS_BEGIN%/%SG_VS_END%; финалы — операторы `vs_* = vs_* + …`. Нет ноды
/// VertexOutput — пустая строка (маркеры вырезаются, геометрия бит-в-бит
/// прежняя).
fn vertex_block(
    graph: &ShaderGraph,
    inline_consts: bool,
    env: &CgEnv<'_>,
) -> Result<String, SgError> {
    // Подграфы (SG10c): вершина — та же плоская модель.
    let graph = &crate::shader_graph::prepare_graph(graph)?;
    let Some(out_node) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::VertexOutput))
    else {
        return Ok(String::new());
    };
    // Классы с vertex-стадией: surface (vs_mesh/vs_mesh_skinned — три
    // локала) и glass (SG52, vs_glass — только позиция/нормаль: у VsIn
    // стекла нет tangent/color).
    if !matches!(
        graph.kind,
        SgKind::Surface | SgKind::Glass | SgKind::MaterialPass
    ) {
        return Err(SgError::NodeKindForbidden {
            node: out_node.id,
            reason: "vertex-стадия доступна в surface-, glass- и MaterialPass-графах".into(),
        });
    }
    let out_id = out_node.id;
    let ctx = Codegen::new_with_fns(
        graph,
        env.statics,
        inline_consts,
        SgStage::Vertex,
        env.fn_names,
        env.fn_object_params6w,
        env.fn_shadow_camera_pos,
        env.fn_surface_frame,
        env.fn_relief_inputs,
        env.custom,
        graph.kind,
        None,
        env.param_access,
    )?
    .with_shadow_context(env.shadow);
    // У glass-вершины нет vs_tan/in.color — ноды, читающие отсутствующие
    // атрибуты, в вершинной цепочке запрещены (палитра их тоже скрывает).
    if graph.kind == SgKind::Glass
        && ctx.reachable.iter().any(|&id| {
            matches!(
                ctx.node(id).kind,
                SgNodeKind::VertexTangent | SgNodeKind::VertexColor
            )
        })
    {
        return Err(SgError::NodeKindForbidden {
            node: out_node.id,
            reason: "у glass-вершины нет атрибутов tangent/color — ноды недоступны".into(),
        });
    }
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}» — vertex-стадия: {} нод (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len()
        ),
    )?;
    // Surface — три локала (vs_pos/vs_nrm/vs_tan), glass — два.
    let vars: &[&str] = match graph.kind {
        SgKind::Glass => &["vs_pos", "vs_nrm"],
        _ => &["vs_pos", "vs_nrm", "vs_tan"],
    };
    for (i, port) in ctx.node(out_id).kind.inputs().iter().enumerate() {
        let Some(var) = vars.get(i) else {
            // Пина-финала в шаблоне класса нет (tangent у стекла):
            // подключённое ребро — ошибка, неподключённое молча пропускаем.
            let connected = graph
                .edges
                .iter()
                .any(|e| e.to_node == out_id && e.to_port == i as u32);
            if connected {
                return Err(SgError::NodeKindForbidden {
                    node: out_id,
                    reason: format!(
                        "пин «{}» не поддерживается glass-вершиной (нет атрибута)",
                        port.name
                    ),
                });
            }
            continue;
        };
        // Финальные операторы: смещение прибавляется к локалу vs-функции.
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
        .filter(|&id| !ctx.is_scoped_node(&id) && ctx.deps_ready(id, &emitted))
        .collect();
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        let node = ctx.node(id);
        if matches!(node.kind, SgNodeKind::RepeatCore { .. }) {
            // Много-стейтментная эмиссия цикла: var/for/свёртка + тело
            // (вложенные циклы — рекурсия, SG12-v2).
            lines.extend(ctx.loop_lines(id, "    ")?);
            // Помечаем эмитенным область цикла и транзитивно вложенные
            // области: их узлы эмитятся рекурсией внутри блока.
            for (&nid, info) in ctx.loops.iter() {
                if nid == id || sg_in_scope(&ctx.loops, id, nid) {
                    for n in info.region.iter() {
                        emitted.insert(*n);
                    }
                }
            }
        } else if matches!(node.kind, SgNodeKind::Branch) {
            // Ветвление (if/else): var выходного типа + if/else с
            // присваиваниями; exclusive-узлы эмитятся внутри своих блоков.
            lines.extend(ctx.branch_lines(id, "    ")?);
            let info = &ctx.branches[&id];
            for n in info.then_region.iter().chain(info.else_region.iter()) {
                emitted.insert(*n);
            }
        } else if matches!(node.kind, SgNodeKind::FunctionCall { .. }) {
            lines.extend(ctx.fn_call_lines(id, "    ")?);
        } else if matches!(node.kind, SgNodeKind::SamplerState { .. }) {
            // Состояние сэмплера: значение — имя статического пресета,
            // инлайнится в потребителей через src_expr; let невозможен —
            // sampler не value-тип WGSL.
        } else if matches!(node.kind, SgNodeKind::CustomExpr { .. }) {
            // Custom WGSL (волна 5.2): много-стейтментная эмиссия, код
            // присваивает выходы сам (`let {имя}` → let sg{id}_{порт}).
            lines.extend(ctx.custom_lines(id, "    ")?);
        } else if matches!(node.kind, SgNodeKind::ScreenProbe { .. }) {
            // Проба экрана (SG52): много-стейтментная эмиссия — uv-let до
            // color-let (цвет сэмплирует по uv, марш один на ноду).
            lines.extend(ctx.screen_probe_lines(id, "    ")?);
        } else if matches!(node.kind, SgNodeKind::PlanarReflection) {
            // Планарное отражение (Этап 5): много-стейтментная эмиссия —
            // проекция мировой позиции пикселя зеркальным VP (планарная
            // тождественность mirror_vp·(R·p) == main_vp·p — флипов uv
            // нет), выборка зеркального кадра. Выключенный пасс/uv вне
            // [0,1]/w ≤ 0 — чёрный (select, без ветвлений).
            lines.extend(ctx.planar_lines(id, "    ")?);
        } else {
            ctx.push_value_lines(id, "    ", &mut lines)?;
        }
        emitted.insert(id);
        for dep in ctx.dependents(id) {
            let dep = *dep;
            // SG25: само-рёбра цикла (prev → body/cont) делают цикл своим
            // же dependent'ом — уже эмитенное не переэмиссится.
            if ctx.reachable.contains(&dep)
                && !emitted.contains(&dep)
                && !ctx.is_scoped_node(&dep)
                && ctx.deps_ready(dep, &emitted)
            {
                ready.insert(dep);
            }
        }
        // Управляющие ноды (цикл/ветвление) зависят от external-узлов,
        // которые могут питать их области не напрямую: после любой эмиссии
        // перепроверяем готовность ещё не эмитенных управляющих нод.
        for &ctrl in ctx.reachable.iter() {
            if emitted.contains(&ctrl) || ctx.is_scoped_node(&ctrl) {
                continue;
            }
            if matches!(
                ctx.node(ctrl).kind,
                SgNodeKind::RepeatCore { .. } | SgNodeKind::Branch
            ) && ctx.deps_ready(ctrl, &emitted)
            {
                ready.insert(ctrl);
            }
        }
    }
    // Kahn выдал не всё достижимое множество → остаток зациклен. Узлы
    // областей циклов/веток эмитятся их блоками — верхний Кана их не
    // нумерует; управляющие ноды при этом обязаны быть эмитены.
    if let Some(stuck) = ctx
        .reachable
        .iter()
        .find(|id| !emitted.contains(*id) && !ctx.is_scoped_node(id))
    {
        return Err(SgError::Cycle { node: *stuck });
    }
    Ok(lines)
}

/// Регион узла [`SgNodeKind::RepeatCore`] (SG12) — прямая область видимости цикла:
/// узлы, эмитящиеся внутри его for-блока, и поднятые инварианты (эмитятся
/// до цикла). Содержит plain-предков портов body/cont и УЗЛЫ ВЛОЖЕННЫХ
/// циклов (обход останавливается на их границе — их тела живут в собственных
/// регионах, SG12-v2). Регионы циклов не пересекаются.
#[derive(Clone)]
struct LoopInfo {
    /// Узлы прямой области видимости (plain-предки body/cont; SG25 — все
    /// каналы + предикат cont) + узлы вложенных циклов.
    region: BTreeSet<u64>,
    /// Поднятые инварианты: источники count/init/cont из региона — эмитятся
    /// до цикла, цикл ждёт их в Кана (deps_ready / region_node_ready).
    external: BTreeSet<u64>,
    /// Каналы prev с реальными потребителями в теле (SG25): только для них
    /// эмитятся let'ы начала итерации.
    prev_used: BTreeSet<u32>,
}

/// Области ветвления `SgNodeKind::Branch`: then- и else-ветки — отдельные
/// области видимости, эмитятся внутри блоков if/else. Общие предки и
/// условие в области не входят (эмитятся до ветвления). Вложенные
/// управляющие ноды входят в область, но их внутренности — свои области.
#[derive(Clone)]
struct BranchInfo {
    /// Узлы, эмитящиеся внутри then-блока (plain-предки then + вложенные
    /// управляющие ноды с их предпосылками; тела/ветки — собственные области).
    then_region: BTreeSet<u64>,
    /// То же для else-блока.
    else_region: BTreeSet<u64>,
    /// Внешние зависимости обеих веток и условия: должны быть эмитены до
    /// ветвления. Ветка ждёт их в Кана (deps_ready / branch_arm_ready).
    external: BTreeSet<u64>,
}

/// Стадия кодогенерации (SG18b): фрагментный выход класса графа или
/// vertex-стадия (смещения вершин).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SgStage {
    Fragment,
    Vertex,
}

/// Select the descriptor operation once for all material projections.
fn logical_texture_read(
    handle: &str,
    sampler: &str,
    uv: &str,
    op: &str,
    index: &str,
    mip: SgMipMode,
    extra: &[String],
) -> String {
    let args = format!("{handle}, {sampler}, {uv}, {index}");
    match mip {
        SgMipMode::Lod => format!("sg_resource_{op}_level({args}{})", extra[0]),
        SgMipMode::Gradient => {
            format!("sg_resource_{op}_grad({args}{}, {})", extra[0], extra[1])
        }
        SgMipMode::Standard | SgMipMode::Bias => {
            let scale = if mip == SgMipMode::Bias {
                format!(" * exp2({})", extra[0])
            } else {
                String::new()
            };
            format!("sg_resource_{op}_grad({args}dpdx({uv}){scale}, dpdy({uv}){scale})")
        }
    }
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
    /// Области ветвления Branch (if/else) по id ноды.
    branches: BTreeMap<u64, BranchInfo>,
    /// ДИНАМИЧЕСКИЕ параметры в порядке uniform-страницы: сортировка по
    /// имени (слот = кумулятивная сумма строк предыдущих; массивы 42f
    /// занимают count подряд). Статические в страницу не входят.
    params: Vec<(&'g str, SgParamType, u32)>,
    /// Хинты сэмплера текстурных параметров: имя → пресет. Декларация в
    /// .gsg задаёт сэмплинг всем нодам ParamTexture сразу (ребро
    /// SamplerState сильнее хинта).
    sampler_hints: BTreeMap<String, SgSamplerHint>,
    /// Значения статических параметров варианта (SG11b): имя → ≠0 = true.
    statics: BTreeMap<String, f32>,
    /// Имя сэмплера текстур в шаблоне: пост-шаблон биндит свой
    /// linear_sampler (g1b2), surface/glass — общий material_sampler (g0b4).
    sampler: &'static str,
    material_tables: bool,
    screen_space_reflections: bool,
    /// Константы в uniform-странице (SG17a): id ноды → (строка, суффикс
    /// чтения). Пустая карта — инлайн-литералы (экспорт/фолбэк сверх лимита).
    consts: HashMap<u64, (usize, &'static str)>,
    /// Класс графа — Compute (SG15): часть нод эмитит по-другому
    /// (ScreenSize читает глубину, scene_color в шаблоне нет).
    compute: bool,
    post: bool,
    /// Планировщик функций (SG19): (uid, путь) → имя `sg_fn_*`; None —
    /// граф без функций (vertex-блок), вызов там недостижим.
    fn_names: HashMap<(u64, String), String>,
    /// Имена функций со скрытым параметром per-object reflection-проб.
    fn_object_params6w: HashSet<String>,
    /// Имена функций с экранными нодами, которым shadow передаёт camera clip.
    fn_shadow_camera_pos: HashSet<String>,
    fn_surface_frame: HashSet<String>,
    fn_relief_inputs: HashSet<String>,
    in_function: bool,
    /// Источник params6.w в текущей области: surface entry point или .gsf-аргумент.
    object_params6w: &'static str,
    /// Main-camera clip: varying entry point либо скрытый аргумент .gsf.
    shadow_camera_pos: &'static str,
    /// Поверхностный набор кастомных параметров кадра (42a): смещения слов
    /// ноды «Параметры поверхности» резолвятся по нему.
    custom: &'g SgCustomParams,
    /// Layout материального прохода: имена/типы целей чтения и форматы
    /// выходов. None — обычные классы.
    material_pass_layout: Option<&'g crate::material_pass::MaterialPassLayout>,
    /// ShadowCaster-контекст: экранные ноды читают позицию основной камеры
    /// из in.camera_pos, а не builtin-позицию текущего shadow target.
    shadow: bool,
    output_id: u64,
    param_access: SgParameterAccess,
    storage_layout: Option<super::SgParameterLayout>,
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
                if !matches!(
                    ty,
                    SgType::Scalar | SgType::Vec2 | SgType::Vec3 | SgType::Vec4
                ) {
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
    // Локация 8 занята полем `local` (SG46, shaders/mesh.wgsl) — кастомные
    // интерполяторы SG27g начинаются со следующего слота.
    let mut loc = 9u32;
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
    param_access: SgParameterAccess,
) -> Result<Option<String>, SgError> {
    let graph = &crate::shader_graph::prepare_graph(graph)?;
    let outs: Vec<&SgNode> = graph
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::VaryingOut { .. }))
        .collect();
    if outs.is_empty() {
        return Ok(None);
    }
    if !matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass) {
        return Err(SgError::NodeKindForbidden {
            node: outs[0].id,
            reason: "кастомные интерполяторы доступны только surface/MaterialPass-графам".into(),
        });
    }
    let ctx = Codegen::new_vertex_multi(graph, statics, inline_consts, custom, param_access)?;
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
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            custom,
            graph.kind,
            None,
            SgParameterAccess::Legacy,
        )
    }

    /// `prune_ports` — теневая редукция (shadow_fragment_source): обратный
    /// DFS от выхода траверсит только перечисленные порты корня (порт
    /// «Альфа») — блок графа считает только поддерево альфы.
    #[allow(clippy::too_many_arguments)]
    fn new_with_fns(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        stage: SgStage,
        fn_names: &HashMap<(u64, String), String>,
        fn_object_params6w: &HashSet<String>,
        fn_shadow_camera_pos: &HashSet<String>,
        fn_surface_frame: &HashSet<String>,
        fn_relief_inputs: &HashSet<String>,
        custom: &'g SgCustomParams,
        host: SgKind,
        prune_ports: Option<&[u32]>,
        param_access: SgParameterAccess,
    ) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        let (params, statics) = Self::build_param_tables(graph, statics_checked, param_access)?;
        let output_id = Self::find_output(graph, stage)?;
        let incoming = graph.incoming();
        let reachable =
            Self::collect_reachable(&nodes, &incoming, output_id, &statics, prune_ports)?;
        let (dependents, loops, branches) = Self::build_topo(&nodes, &incoming, &reachable)?;
        Self::check_reachable(graph, &nodes, &incoming, &reachable, &params, stage, host)?;
        Self::assemble(
            graph,
            nodes,
            params,
            statics,
            incoming,
            reachable,
            dependents,
            loops,
            branches,
            output_id,
            fn_names,
            fn_object_params6w,
            fn_shadow_camera_pos,
            fn_surface_frame,
            fn_relief_inputs,
            custom,
            inline_consts,
            host,
            param_access,
        )
    }

    /// Контекст MaterialPass: тот же Codegen, но с layout'ом целей чтения.
    pub(crate) fn with_material_pass_layout(
        mut self,
        layout: &'g crate::material_pass::MaterialPassLayout,
    ) -> Self {
        self.material_pass_layout = Some(layout);
        self
    }

    /// Переключает семантику экранных нод для ShadowCaster: in.pos
    /// принадлежит shadow-atlas, поэтому main-camera координаты идут
    /// отдельным varying in.camera_pos.
    fn with_shadow_context(mut self, shadow: bool) -> Self {
        self.shadow = shadow;
        self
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
        param_access: SgParameterAccess,
    ) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        let (params, statics_map) = Self::build_param_tables(graph, statics_checked, param_access)?;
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
            reachable.extend(Self::collect_reachable(
                &nodes,
                &incoming,
                *r,
                &statics_map,
                None,
            )?);
        }
        let (dependents, loops, branches) = Self::build_topo(&nodes, &incoming, &reachable)?;
        Self::check_reachable(
            graph,
            &nodes,
            &incoming,
            &reachable,
            &params,
            SgStage::Vertex,
            graph.kind,
        )?;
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
            branches,
            output_id,
            &HashMap::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            &HashSet::new(),
            custom,
            inline_consts,
            graph.kind,
            param_access,
        )
    }

    /// Общая сборка контекста после вычисления достижимого множества:
    /// константы страницы и сэмплер шаблона.
    #[allow(clippy::too_many_arguments)]
    fn assemble(
        graph: &'g ShaderGraph,
        nodes: BTreeMap<u64, &'g SgNode>,
        params: Vec<(&'g str, SgParamType, u32)>,
        statics: BTreeMap<String, f32>,
        incoming: HashMap<(u64, u32), SgEdge>,
        reachable: BTreeSet<u64>,
        dependents: HashMap<u64, Vec<u64>>,
        loops: BTreeMap<u64, LoopInfo>,
        branches: BTreeMap<u64, BranchInfo>,
        output_id: u64,
        fn_names: &HashMap<(u64, String), String>,
        fn_object_params6w: &HashSet<String>,
        fn_shadow_camera_pos: &HashSet<String>,
        fn_surface_frame: &HashSet<String>,
        fn_relief_inputs: &HashSet<String>,
        custom: &'g SgCustomParams,
        inline_consts: bool,
        host: SgKind,
        param_access: SgParameterAccess,
    ) -> Result<Self, SgError> {
        // Константы в странице (SG17a): строки после параметров и трансформов
        // текстур, порядок — по возрастанию id ([`ShaderGraph::buffered_consts`]).
        let storage_layout = match param_access {
            SgParameterAccess::Legacy => None,
            SgParameterAccess::Storage(_) => Some(
                super::SgParameterLayout::compile(graph)
                    .map_err(|reason| SgError::BadParams { reason })?,
            ),
        };
        let const_base = storage_layout
            .as_ref()
            .map_or(SG_CONST_BASE, |layout| layout.const_offset as usize);
        let consts: HashMap<u64, (usize, &'static str)> = if inline_consts {
            HashMap::new()
        } else {
            graph
                .buffered_consts()
                .into_iter()
                .enumerate()
                .map(|(i, (id, suffix, _))| (id, (const_base + i, suffix)))
                .collect()
        };

        // Сэмплер и compute-режим — по КЛАССУ ПОТРЕБИТЕЛЯ: тело .gsf (SG19)
        // компилится в контексте вызывающего графа (host) — пост биндит
        // linear_sampler (g1b2), surface/glass — material_sampler (g0b4);
        // compute-флаг ведёт ScreenSize к g_depth (SG15b), а не к scene_color.
        let class = if graph.kind == SgKind::Function {
            host
        } else {
            graph.kind
        };
        let sampler = match class {
            SgKind::Post | SgKind::Compute => "linear_sampler",
            _ => "material_sampler",
        };
        let sampler_hints: BTreeMap<String, SgSamplerHint> = graph
            .params
            .iter()
            .filter_map(|p| p.sampler.map(|h| (p.name.clone(), h)))
            .collect();
        let cg = Codegen {
            nodes,
            incoming,
            reachable,
            dependents,
            loops,
            branches,
            params,
            statics,
            sampler_hints,
            sampler,
            material_tables: matches!(class, SgKind::Surface | SgKind::MaterialPass),
            screen_space_reflections: graph.render_state.screen_space_reflections,
            consts,
            compute: class == SgKind::Compute,
            post: class == SgKind::Post,
            fn_names: fn_names.clone(),
            fn_object_params6w: fn_object_params6w.clone(),
            fn_shadow_camera_pos: fn_shadow_camera_pos.clone(),
            fn_surface_frame: fn_surface_frame.clone(),
            fn_relief_inputs: fn_relief_inputs.clone(),
            in_function: graph.kind == SgKind::Function,
            object_params6w: if graph.kind == SgKind::Function {
                SG_FN_OBJECT_PARAMS6W
            } else {
                "object.params6.w"
            },
            shadow_camera_pos: if graph.kind == SgKind::Function {
                SG_FN_SHADOW_CAMERA_POS
            } else {
                "in.camera_pos"
            },
            custom,
            material_pass_layout: None,
            shadow: false,
            output_id,
            param_access,
            storage_layout,
        };
        cg.validate_branches()?;
        Ok(cg)
    }

    /// Таблица динамических параметров (uniform-страница, сортировка по
    /// имени) и карта статических значений варианта (≠0 = true). Кодоген
    /// может получить неканонизованный граф (превью панели) — сортирует сам.
    fn build_param_tables(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        param_access: SgParameterAccess,
    ) -> Result<(Vec<(&'g str, SgParamType, u32)>, BTreeMap<String, f32>), SgError> {
        // Массивы (42f): валидация декларации — 2..=8 элементов, только у
        // Scalar-дефолта, не статическим (статические вне страницы).
        for p in &graph.params {
            if let Some(n) = p.count {
                if p.is_static {
                    return Err(SgError::BadParams {
                        reason: format!("массив «{}» не может быть статическим", p.name),
                    });
                }
                if !(2..=8).contains(&n) {
                    return Err(SgError::BadParams {
                        reason: format!("массив «{}»: {} элементов, лимит 2..=8", p.name, n),
                    });
                }
                if p.default.ty() != SgParamType::Scalar {
                    return Err(SgError::BadParams {
                        reason: format!("массив «{}» — только из скаляров", p.name),
                    });
                }
            }
        }
        // Таблица параметров (SG8): кодоген может получить неканонизованный
        // граф (превью панели до сохранения) — сортирует сам. Статические
        // (SG11b) в страницу не входят — их индексация не нужна. Третий
        // элемент — строки страницы на параметр (массив 42f занимает count
        // подряд; слот параметра = сумма строк ПРЕДЫДУЩИХ).
        let mut params: Vec<(&str, SgParamType, u32)> = graph
            .params
            .iter()
            .filter(|p| !p.is_static)
            .map(|p| (p.name.as_str(), p.default.ty(), p.count.unwrap_or(1) as u32))
            .collect();
        params.sort_by(|a, b| a.0.cmp(b.0));
        let total_rows: u32 = params.iter().map(|(_, _, r)| r).sum();
        if param_access == SgParameterAccess::Legacy && total_rows > MAX_SG_PARAMS as u32 {
            return Err(SgError::BadParams {
                reason: format!(
                    "строк страницы {total_rows}, лимит {MAX_SG_PARAMS} (массивы 42f едут строками)"
                ),
            });
        }
        for (i, &(name, _, _)) in params.iter().enumerate() {
            if i + 1 < params.len() && params[i + 1].0 == name {
                return Err(SgError::BadParams {
                    reason: format!("дубль имени «{name}»"),
                });
            }
        }
        // Хинт сэмплера: только у Texture-параметров, комбинация обязана
        // быть в таблице пресетов (список валидных — как у ноды SamplerState).
        for p in &graph.params {
            let Some(h) = p.sampler else { continue };
            if p.default.ty() != SgParamType::Texture {
                return Err(SgError::BadParams {
                    reason: format!(
                        "сэмплер-хинт у «{}» — допустим только у Texture-параметра",
                        p.name
                    ),
                });
            }
            if h.preset_name().is_none() {
                let valid: Vec<String> = SG_PRESETS
                    .iter()
                    .map(|p| {
                        format!(
                            "{}/{}/{}",
                            p.filter.label(),
                            p.wrap.label(),
                            p.aniso.label()
                        )
                    })
                    .collect();
                return Err(SgError::BadParams {
                    reason: format!(
                        "сэмплер-хинт «{}»: {}/{}/{} вне таблицы; валидные: {}",
                        p.name,
                        h.filter.label(),
                        h.wrap.label(),
                        h.aniso.label(),
                        valid.join(", ")
                    ),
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
                SgKind::MaterialPass => SgNodeKind::MaterialPassOutput {
                    outputs: Vec::new(),
                    depth: false,
                },
                SgKind::Glass => SgNodeKind::GlassOutput,
                SgKind::Post => SgNodeKind::PostOutput,
                SgKind::Sky => SgNodeKind::SkyOutput,
                SgKind::Particle => SgNodeKind::ParticleOutput,
                SgKind::Compute => SgNodeKind::ComputeOutput,
                SgKind::Volume => SgNodeKind::VolumeOutput,
                SgKind::Decal => SgNodeKind::DecalOutput,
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
        prune_ports: Option<&[u32]>,
    ) -> Result<BTreeSet<u64>, SgError> {
        // Валидность рёбер + достижимость (обратный DFS от выхода).
        // Прунинг (теневой вариант): от корня траверсим только порты из
        // списка — соседние финалы (альбедо/нормаль/…) не достижимы.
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
                if let Some(ports) = prune_ports {
                    if id == output_id && !ports.contains(&(port_idx as u32)) {
                        continue;
                    }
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
    ) -> Result<
        (
            HashMap<u64, Vec<u64>>,
            BTreeMap<u64, LoopInfo>,
            BTreeMap<u64, BranchInfo>,
        ),
        SgError,
    > {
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
        // Loop — предки портов body_k (2+2k). Регион — ПРЯМАЯ ОБЛАСТЬ
        // ВИДИМОСТИ цикла: plain-предки тела + узлы ВЛОЖЕННЫХ циклов (обход
        // останавливается на их границе — их тела живут в собственных
        // регионах, SG12-v2). Регионы не пересекаются: узел либо внутри
        // области цикла, либо снаружи. Позиционные валидации (утечки тела,
        // index/prev/out) — пост-проходами ниже, когда регионы всех циклов
        // построены.
        let mut loops: BTreeMap<u64, LoopInfo> = BTreeMap::new();
        // Поднятые инварианты по циклам: в external попадают на пересборке
        // (пост-фактум, с финальными регионами).
        let mut hoisted_by: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        for &loop_id in reachable.iter() {
            if !matches!(nodes[&loop_id].kind, SgNodeKind::RepeatCore { .. }) {
                continue;
            }
            let n = nodes[&loop_id].kind.loop_accs();
            let breakable = nodes[&loop_id].kind.loop_breakable();
            let mut region: BTreeSet<u64> = BTreeSet::new();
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
            // Корни (источники портов body/cont) вставляются в регион в любом
            // случае — вложенный цикл, напрямую поданный на body, эмитится
            // в области видимости данного цикла (рекурсией). Для циклов,
            // встреченных при обходе ЗА пределами корней, решает порт, через
            // который они достигнуты: out (порт < числа каналов) — цикл
            // внутри этого тела (sibling/потомок): вставляем, но входы не
            // обходим (его тело — собственный регион). index/prev (порт >=
            // каналов) — предок: его let'ы живут в объемлющем скоупе — не
            // вставляем и не обходим (SG12-v2, стоп-граница по скоупу).
            let root_set: BTreeSet<u64> = roots.iter().copied().collect();
            for root in roots {
                let mut stack: Vec<(u64, u32)> = vec![(root, u32::MAX)];
                while let Some((id, via_port)) = stack.pop() {
                    if id == loop_id || !reachable.contains(&id) {
                        continue;
                    }
                    if matches!(nodes[&id].kind, SgNodeKind::RepeatCore { .. }) {
                        let root_member = via_port == u32::MAX && root_set.contains(&id);
                        let inner_via_out = via_port < nodes[&id].kind.loop_accs();
                        if root_member || inner_via_out {
                            region.insert(id);
                        }
                        // Тело цикла живёт в собственном регионе — входы
                        // не обходятся.
                        continue;
                    }
                    // Ветвление внутри тела: сама нода эмитится в теле цикла,
                    // но её ветки — собственные области (branch_lines).
                    // Обходим только условие: оно обязано быть вычислено до
                    // if, в том же for-блоке (иначе чтение index/prev ветки
                    // попадёт вне скоупа).
                    if matches!(nodes[&id].kind, SgNodeKind::Branch) {
                        region.insert(id);
                        if let Some(e) = incoming.get(&(id, 0)) {
                            stack.push((e.from_node, e.from_port));
                        }
                        continue;
                    }
                    if !region.insert(id) {
                        continue;
                    }
                    for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                        if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                            // via_port — ВЫХОДНОЙ порт источника: по нему
                            // решаем, предок это (index/prev) или цикл
                            // внутри тела (out).
                            stack.push((e2.from_node, e2.from_port));
                        }
                    }
                }
            }
            // Гист инвариантов (SG12×SG19): источники count/init/cont,
            // попавшие в регион (питают и счётчик, и тело — например
            // аргумент .gsf, дающий и count, и шаг тела), поднимаются из
            // региона: их let эмитится ДО цикла, тело читает по скоупу.
            // Иначе Кана мертвится — цикл ждёт узел, помечаемый emitted
            // только после эмиссии самого цикла (Cycle). Узлы, читающие
            // index/prev цикла, НЕ поднимаем: их let обязан жить внутри
            // for-блока (count из prev — истинно циклический, честный Cycle).
            let mut hoist: BTreeSet<u64> = BTreeSet::new();
            let mut hoist_stack: Vec<u64> = std::iter::once(0u32)
                .chain((0..n).map(|k| 1 + 2 * k))
                .chain(if breakable { vec![1 + 2 * n] } else { vec![] })
                .filter_map(|p| incoming.get(&(loop_id, p)).map(|e| e.from_node))
                .filter(|&id| id != loop_id)
                .collect();
            while let Some(id) = hoist_stack.pop() {
                if !region.contains(&id) || hoist.contains(&id) {
                    continue;
                }
                // Страж подъёма: кандидат не поднимается, если читает выходы
                // (out/index/prev) СВОЕГО цикла или цикла, чей узел в его
                // регионе (SG12-v2), — их let'ы живут внутри соответствующих
                // for-блоков, выше которых оказался бы поднятый let. Чтение
                // выходов ПРЕДКА подъём не запрещает: let'ы предка объявлены
                // выше (скоуп внутри его блока сохраняется).
                let reads_scoped_output = (0..nodes[&id].kind.inputs().len()).any(|p| {
                    incoming.get(&(id, p as u32)).is_some_and(|e| {
                        e.from_node == loop_id
                            || (matches!(nodes[&e.from_node].kind, SgNodeKind::RepeatCore { .. })
                                && region.contains(&e.from_node))
                    })
                });
                if reads_scoped_output {
                    continue;
                }
                hoist.insert(id);
                for p in 0..nodes[&id].kind.inputs().len() {
                    if let Some(e2) = incoming.get(&(id, p as u32)) {
                        hoist_stack.push(e2.from_node);
                    }
                }
            }
            for id in &hoist {
                region.remove(id);
                hoisted_by.entry(loop_id).or_default().insert(*id);
            }
            // Потребители prev (порты N+1..2N) учитывают канал как
            // используемый независимо от позиции — легальность позиции
            // проверяет пост-проход ниже (LoopPrevLeak).
            let index_port = n;
            let mut prev_used: BTreeSet<u32> = BTreeSet::new();
            for &id in reachable {
                if id == loop_id {
                    continue;
                }
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                        if e2.from_node == loop_id && e2.from_port > index_port {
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
                    external: BTreeSet::new(),
                    prev_used,
                },
            );
        }
        // ─── Пост-проходы валидации (регионы всех циклов построены) ─────
        // Поднятый инвариант h ВЛОЖЕННОГО цикла размещаем в ближайшей
        // области-родителе, ВНЕ блока любого цикла, чьи count/init/cont
        // его читают (var-строка идёт раньше let'ов региона — внутри такого
        // блока h был бы недоступен): карабкаемся вверх по цепочке
        // родителей. Выше цикла, чьи index/prev читает h, не поднимаемся
        // (недостижимый скоуп) — размещаем внутри, нарушение даст честный
        // Cycle через готовность Кана. Достижение топа — v1-семантика
        // (вне всех регионов).
        let hoist_moves: Vec<(u64, u64)> = hoisted_by
            .iter()
            .flat_map(|(&lid, set)| set.iter().map(move |&h| (lid, h)))
            .collect();
        let parent_of = |loops: &BTreeMap<u64, LoopInfo>, x: u64| {
            loops
                .iter()
                .find(|(&p, info)| p != x && info.region.contains(&x))
                .map(|(&p, _)| p)
        };
        for (lid, h) in hoist_moves {
            let forbidden: BTreeSet<u64> = loops
                .keys()
                .copied()
                .filter(|&f| {
                    let n = nodes[&f].kind.loop_accs();
                    let mut ports = std::iter::once(0u32)
                        .chain((0..n).map(|k| 1 + 2 * k))
                        .chain(if nodes[&f].kind.loop_breakable() {
                            vec![1 + 2 * n]
                        } else {
                            vec![]
                        });
                    ports.any(|p| incoming.get(&(f, p)).is_some_and(|e| e.from_node == h))
                })
                .collect();
            let reads_outputs_of = |t: u64| -> bool {
                (0..nodes[&h].kind.inputs().len()).any(|p| {
                    incoming.get(&(h, p as u32)).is_some_and(|e| {
                        e.from_node == t && e.from_port >= nodes[&t].kind.loop_accs()
                    })
                })
            };
            let mut target = parent_of(&loops, lid);
            let mut seen: BTreeSet<u64> = BTreeSet::new();
            while let Some(t) = target {
                // Цепочка родителей зациклилась — структуру отклонят
                // пост-проходы (out-предок во вложенном теле); h остаётся
                // на топ-уровне, эмиссии не будет.
                if !seen.insert(t) {
                    break;
                }
                let invalid = forbidden
                    .iter()
                    .any(|&f| f == t || sg_in_scope(&loops, f, t));
                if !invalid {
                    loops.get_mut(&t).unwrap().region.insert(h);
                    break;
                }
                if reads_outputs_of(t) {
                    loops.get_mut(&t).unwrap().region.insert(h);
                    break;
                }
                target = parent_of(&loops, t);
            }
        }
        // Дедупликация области видимости: узел, попавший в регионы нескольких
        // вложенных циклов (питает тела на разных глубинах), эмитится в
        // САМОМ ГЛУБОКОМ из них: его let обязан видеть самые глубокие из
        // своих источников (например, index вложенного цикла), а чтение
        // более shallow-уровнем отсекается LoopBodyLeak ниже.
        let loop_ids: Vec<u64> = loops.keys().copied().collect();
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        for &l in &loop_ids {
            for &m in &loop_ids {
                if m != l && sg_in_scope(&loops, l, m) {
                    pairs.push((l, m));
                }
            }
        }
        for (l, m) in pairs {
            let dup: Vec<u64> = loops[&l]
                .region
                .intersection(&loops[&m].region)
                .copied()
                .collect();
            for id in dup {
                // Plain-узлы эмитятся в самом ГЛУБОКОМ регионе (их let
                // обязан видеть самые глубокие из своих источников — например
                // index вложенного цикла). Узлы-циклы — в самом НАРУЖНОМ:
                // их out-лет обязан быть виден потребителям объемлющего
                // скоупа, а глубина размещения определяется чтением их
                // выходов, а не местом подачи на входы.
                let keep_outer = matches!(nodes[&id].kind, SgNodeKind::RepeatCore { .. });
                loops
                    .get_mut(&if keep_outer { m } else { l })
                    .unwrap()
                    .region
                    .remove(&id);
            }
        }
        // Пересборка external с финальными регионами: до начала блока цикла
        // обязаны быть эмитены поднятые инварианты, источники count/init
        // ВЛОЖЕННЫХ циклов области (их var-строки читаются при эмиссии
        // блока) и внешние источники plain-узлов области. Body-каналы
        // вложенных циклов и их внутренний cont сюда не входят — они
        // эмитятся и читаются внутри собственных блоков (порядок — Кана
        // вложенного региона и его собственный external).
        let mut rebuilt: Vec<(u64, BTreeSet<u64>)> = Vec::new();
        for (&lid, info) in &loops {
            let mut ext: BTreeSet<u64> = hoisted_by.get(&lid).cloned().unwrap_or_default();
            for &x in &info.region {
                if let SgNodeKind::RepeatCore {
                    accs, breakable, ..
                } = &nodes[&x].kind
                {
                    let m_accs = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
                    for port in std::iter::once(0u32).chain((0..m_accs).map(|k| 1 + 2 * k)) {
                        if let Some(e) = incoming.get(&(x, port)) {
                            if e.from_node != lid && !info.region.contains(&e.from_node) {
                                ext.insert(e.from_node);
                            }
                        }
                    }
                    if *breakable {
                        if let Some(e) = incoming.get(&(x, 1 + 2 * m_accs)) {
                            if e.from_node != x
                                && e.from_node != lid
                                && !info.region.contains(&e.from_node)
                                && !loops[&x].region.contains(&e.from_node)
                            {
                                ext.insert(e.from_node);
                            }
                        }
                    }
                } else if matches!(nodes[&x].kind, SgNodeKind::Branch) {
                    // Ветвление: до if нужен только cond; then/else живут
                    // в собственных областях (эмитятся branch_lines).
                    if let Some(e) = incoming.get(&(x, 0)) {
                        if e.from_node != x
                            && e.from_node != lid
                            && !info.region.contains(&e.from_node)
                        {
                            ext.insert(e.from_node);
                        }
                    }
                } else {
                    for (p, _) in nodes[&x].kind.inputs().iter().enumerate() {
                        if let Some(e) = incoming.get(&(x, p as u32)) {
                            if e.from_node != lid && !info.region.contains(&e.from_node) {
                                ext.insert(e.from_node);
                            }
                        }
                    }
                }
            }
            rebuilt.push((lid, ext));
        }
        for (lid, ext) in rebuilt {
            loops.get_mut(&lid).unwrap().external = ext;
        }
        // ─── Ветвление (if/else): области then/else ─────────────────────
        let mut branches = build_branches(&nodes, &incoming, &reachable, &loops, &dependents);
        // Условие/общие предки веток, эмитимые внутри области ветки, могут
        // зависеть от узлов вне объемлющего цикла: транзитивно протягиваем
        // external веток в внешние Repeat/branch-скоупы (иначе use-before-
        // declare: цикл эмитится раньше общего предка с большим id).
        propagate_scope_externals(&mut loops, &mut branches);
        // Выход области ветки наружу невозможен: let/var объявлены в блоке
        // if/else. Узлы с внешними потребителями уже подняты из области
        // (hoist), поэтому здесь ловятся только настоящие утечки через
        // вложенные области.
        let raw_branch_arms: BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)> = branches
            .iter()
            .map(|(&b, info)| (b, (info.then_region.clone(), info.else_region.clone())))
            .collect();
        for (&bid, info) in &branches {
            for region in [&info.then_region, &info.else_region] {
                for &id in region {
                    for &dep in dependents.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
                        if dep == bid
                            || region.contains(&dep)
                            || control_internals_contains(region, dep, &loops, &raw_branch_arms, 0)
                        {
                            continue;
                        }
                        return Err(SgError::BranchBodyLeak {
                            node: id,
                            branch_node: bid,
                        });
                    }
                }
            }
        }
        // Узел региона цикла не потребляется снаружи области видимости:
        // областью считается и вложенная ветка/цикл, чья управляющая нода
        // в регионе (их тела эмитятся внутри).
        // Позиции потребителей выходов: index/prev читаются только ВНУТРИ
        // области видимости цикла (собственный регион или транзитивно
        // вложенный — let'ы предка в скоупе тела, SG12-v2), out — только
        // снаружи (его let объявлен после for-блока; чтение из тела,
        // в т.ч. вложенного, — LoopOutLeak вместо нечитаемого unknown
        // identifier от naga).
        for &lid in reachable.iter() {
            if !matches!(nodes[&lid].kind, SgNodeKind::RepeatCore { .. }) {
                continue;
            }
            let index_port = nodes[&lid].kind.loop_accs();
            for &id in reachable {
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    let Some(e2) = incoming.get(&(id, port_idx as u32)) else {
                        continue;
                    };
                    if e2.from_node != lid {
                        continue;
                    }
                    let inside = sg_strict_inside(&loops, &raw_branch_arms, lid, id);
                    if e2.from_port < index_port && (inside || id == lid) {
                        return Err(SgError::LoopOutLeak {
                            node: id,
                            loop_node: lid,
                        });
                    }
                    if e2.from_port == index_port && id != lid && !inside {
                        return Err(SgError::LoopIndexLeak {
                            node: id,
                            loop_node: lid,
                        });
                    }
                    if e2.from_port > index_port && id != lid && !inside {
                        return Err(SgError::LoopPrevLeak {
                            node: id,
                            loop_node: lid,
                        });
                    }
                }
            }
        }
        // Узел региона не потребляется снаружи области видимости цикла:
        // его let живёт внутри for-блока — читатель вне (и не во вложенном
        // теле) его не видел бы.
        for (&lid, info) in &loops {
            for &id in &info.region {
                for &dep in dependents.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
                    if dep == lid || sg_strict_inside(&loops, &raw_branch_arms, lid, dep) {
                        continue;
                    }
                    return Err(SgError::LoopBodyLeak {
                        node: id,
                        loop_node: lid,
                    });
                }
            }
        }
        // Внешняя зависимость тела не может быть узлом региона чужого цикла,
        // КОТОРЫЙ НЕ СОДЕРЖИТ данный (SG12-v2): тот let живёт внутри чужого
        // for-блока. Если чужой цикл — предок, let эмитится в его блоке до
        // данного цикла — легально.
        for (&loop_id, info) in &loops {
            for &ext in &info.external {
                for (&other, other_info) in &loops {
                    if other != loop_id
                        && other_info.region.contains(&ext)
                        && !sg_in_scope(&loops, other, loop_id)
                    {
                        return Err(SgError::LoopBodyLeak {
                            node: ext,
                            loop_node: other,
                        });
                    }
                }
            }
        }
        Ok((dependents, loops, branches))
    }

    /// Константы не проходят через out_expr (без let) — конечность
    /// проверяем сканом достижимого множества. Узлы-параметры (SG8)
    /// сверяются с таблицей: имя объявлено, тип совпадает.
    fn check_reachable(
        graph: &ShaderGraph,
        nodes: &BTreeMap<u64, &'g SgNode>,
        incoming: &HashMap<(u64, u32), SgEdge>,
        reachable: &BTreeSet<u64>,
        params: &[(&str, SgParamType, u32)],
        stage: SgStage,
        host: SgKind,
    ) -> Result<(), SgError> {
        // Классовые гейты ниже для тел .gsf (SG19) применяются по КЛАССУ
        // ПОТРЕБИТЕЛЯ (host): тело функции компилится в контексте
        // вызывающего графа — фрагментные ноды из .gsf, вызванной из
        // compute, отклоняем честно, а не мусором для naga про
        // отсутствующие биндинги. Гейты геометрии (тангент, 42a/42b,
        // окружение, varying'и) — по graph.kind: в .gsf запрещены вовсе.
        let class = if graph.kind == SgKind::Function {
            host
        } else {
            graph.kind
        };
        // Константы не проходят через out_expr (без let) — конечность
        // проверяем сканом достижимого множества. Узлы-параметры (SG8)
        // сверяются с таблицей: имя объявлено, тип совпадает.
        // Рёбра SamplerState: значение — имя пресета WGSL, потребитель —
        // только порт «sampler» текстурной ноды; в порт «sampler» — только
        // SamplerState (или отсутствие ребра). Иначе let с sampler-типом
        // (невалидный WGSL) либо мусор в выражении. Ребро на порт вне
        // текущего inputs() (остаток смены мип-режима) — не валидируется,
        // как у Loop с accs.
        for e in &graph.edges {
            let (Some(src), Some(dst)) = (nodes.get(&e.from_node), nodes.get(&e.to_node)) else {
                continue;
            };
            if !reachable.contains(&e.to_node) || !incoming.contains_key(&(e.to_node, e.to_port)) {
                continue;
            }
            // Рерут-источник: его статическая таблица — Scalar-заглушка, а
            // фактический тип chasing'ом даёт out_type у КОНЕЧНОГО
            // потребителя (input_expr) — там строгая проверка и сработает.
            if matches!(src.kind, SgNodeKind::Reroute) {
                continue;
            }
            let out_ty = src.kind.outputs().get(e.from_port as usize).copied();
            let dst_inputs = dst.kind.inputs();
            let in_decl = dst_inputs.get(e.to_port as usize);
            if let (Some(o), Some(decl)) = (out_ty, in_decl) {
                // Ресурсные типы (хэндлы): сэмплер и текстура-объект —
                // строго к своим портам (несмешиваемы с value-типами и
                // между собой — texture_2d_array ≠ texture_2d). Рерут
                // проводит любой тип (port_match) — строгий порт за ним.
                if matches!(nodes[&e.to_node].kind, SgNodeKind::Reroute) {
                    continue;
                }
                let resource = SgType::is_resource;
                if resource(o) != resource(decl.ty) || (resource(o) && o != decl.ty) {
                    return Err(SgError::TypeMismatch {
                        node: e.to_node,
                        port: decl.name.clone(),
                        want: decl.ty,
                        got: o,
                    });
                }
            }
        }
        for &id in reachable {
            let kind = &nodes[&id].kind;
            // Стадия/класс ноды против стадии кодогенерации (SG15/SG18b):
            if matches!(kind, SgNodeKind::SampleImage { .. }) {
                if graph.kind != SgKind::Function {
                    return Err(SgError::BadFunction { node: id, reason:
                        "Sample Image требует нативные биндинги Free-графа или входы .gsf; материал Surface использует Texture 2D/Texture 2D Array.".into() });
                }
                for (port_index, port) in kind.inputs().iter().take(2).enumerate() {
                    if !incoming.contains_key(&(id, port_index as u32)) {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: format!(
                                "Подключите нативный вход {} ({})",
                                port.name,
                                port.ty.wgsl_name()
                            ),
                        });
                    }
                }
            }
            // ошибка здесь, а не невнятный текст naga на ровно том же месте.
            let reason = if matches!(kind, SgNodeKind::SampleTextureArray { .. })
                && !matches!(class, SgKind::Surface | SgKind::MaterialPass)
            {
                Some("Логический Texture2DArray требует таблицу ресурсов Surface/MaterialPass; в Free используйте Sample Image.".to_string())
            } else if matches!(
                kind,
                SgNodeKind::TextureAsset2D { .. }
                    | SgNodeKind::TextureArrayAsset { .. }
                    | SgNodeKind::BakedTextureArrayAsset { .. }
                    | SgNodeKind::TextureArrayParameter { .. }
                    | SgNodeKind::BakedTextureAsset2D { .. }
                    | SgNodeKind::TextureAssetParameter { .. }
            ) {
                // Glass also binds the native 2D frame descriptor table. Its
                // array-view path is not part of this contract.
                let supported = matches!(class, SgKind::Surface | SgKind::MaterialPass)
                    || (class == SgKind::Glass
                        && matches!(
                            kind,
                            SgNodeKind::TextureAsset2D { .. }
                                | SgNodeKind::BakedTextureAsset2D { .. }
                                | SgNodeKind::TextureAssetParameter { .. }
                        ));
                if supported && graph.kind != SgKind::Function {
                    None
                } else {
                    Some("Объявите Texture2D в Surface, Glass или MaterialPass (Texture2DArray — Surface/MaterialPass) и передайте ресурс через вход функции".into())
                }
            } else if stage == SgStage::Vertex {
                // Vertex-цепочка: строгий whitelist — производные (textureSample,
                // dpdx) в vertex запрещены WGSL, экранных ресурсов у vs нет.
                // Исключение — текстурные ноды с мип-режимом LOD: эмитят
                // textureSampleLevel без производных (как в Unity, где режим
                // LOD — единственный доступный в Vertex-контексте). Трипланар
                // сюда не входит: его входы по умолчанию — фрагментные
                // varying'и (in.world/in.normal), во входах vs-функции их
                // нет; Type=Normal тоже: нормаль тянет geom_n/in.tangent
                // и data-слой материала — всё это живёт во фрагменте.
                if kind.vertex_allowed()
                    || (kind.mip_mode() == crate::shader_graph::SgMipMode::Lod
                        && !matches!(
                            kind,
                            SgNodeKind::TriplanarTexture { .. } | SgNodeKind::TriplanarBaked { .. }
                        )
                        && kind.tex_type() == crate::shader_graph::SgTexType::Default)
                {
                    None
                } else {
                    Some("нода недоступна в vertex-стадии (текстуры — только с мип-режимом LOD, освещение/экран — только фрагмент)".to_string())
                }
            } else if matches!(kind, SgNodeKind::Spom) && class != SgKind::Surface {
                Some("SPOM доступен только во фрагменте Surface".into())
            } else if matches!(kind, SgNodeKind::DitherCoverage) && class != SgKind::Post {
                Some("Dither Coverage доступен только в Post после TAA".into())
            } else if matches!(
                kind,
                SgNodeKind::BlueNoiseScreen | SgNodeKind::BlueNoisePosition
            ) && class == SgKind::Free
            {
                Some("Blue Noise требует кадровый uniform движка".into())
            } else if class == SgKind::Decal && !kind.decal_allowed() {
                Some("node not supported by the Decal host".to_string())
            } else if class != SgKind::Decal && matches!(kind, SgNodeKind::DecalOutput) {
                Some("Decal Output is only available in Decal graphs".to_string())
            } else if class == SgKind::Volume && !kind.volume_allowed() {
                Some("нода недоступна в Volume-графе: только параметры, math, позиция/время/камера/свет и volume-ноды".to_string())
            } else if class != SgKind::Volume && kind.volume_only() {
                Some("нода доступна только Volume-графам".to_string())
            } else if class == SgKind::Particle && !kind.particle_allowed() {
                Some(
                    "нода недоступна в particle-графе: разрешены параметры, math, UV/Time, Particle-входы (UV/flow/нормаль), depth-fade, экранная позиция, sun/ambient и baked/param textures без отдельного сэмплера"
                        .to_string(),
                )
            } else if kind.particle_only() && class != SgKind::Particle {
                Some("нода доступна только particle-графам".to_string())
            } else if !matches!(class, SgKind::Surface | SgKind::MaterialPass)
                && matches!(kind, SgNodeKind::SamplerState { .. })
            {
                // Пресеты сэмплеров биндит только geometry-группа surface-
                // пайплайнов (g1b11..); у post/compute/sky свои линейные
                // сэмплеры — SamplerState там нечему соответствовать.
                Some(
                    "состояние сэмплера — только surface/MaterialPass-графы (пресеты биндит geometry-группа)"
                        .to_string(),
                )
            } else if !matches!(class, SgKind::Surface | SgKind::MaterialPass)
                && matches!(
                    kind,
                    SgNodeKind::TextureObject { .. } | SgNodeKind::SampleObject
                )
            {
                // Текстура-объект и её сэмпл (волна «Texture2D-пины»):
                // material_tex/material_data_tex биндит та же geometry-
                // группа surface-пайплайнов.
                Some(
                    "текстура-объект — только surface/MaterialPass-графы (material_* биндит geometry-группа)"
                        .to_string(),
                )
            } else if class == SgKind::Compute && kind.fragment_only() {
                Some("нода недоступна в compute-графе".to_string())
            } else if class != SgKind::Compute && kind.compute_only() {
                Some("нода доступна только в compute-графе".to_string())
            } else if kind.vertex_only() {
                Some("нода vertex-стадии — подключай её к «Вершина (выход)»".to_string())
            } else if matches!(
                kind,
                SgNodeKind::FunctionInput { .. } | SgNodeKind::FunctionOutput { .. }
            ) && graph.kind != SgKind::Function
            {
                // Функциональные пины (SG19) живут только в .gsf; вызов —
                // в любом шаблонном классе (кросс-класс, см. ниже).
                Some("вход/выход функции — только в графах-функциях (.gsf)".to_string())
            } else if kind.uses_surface_frame()
                && !matches!(
                    class,
                    SgKind::Surface | SgKind::MaterialPass | SgKind::Glass
                )
            {
                Some("мировой TBN есть только у surface, glass и MaterialPass".into())
            } else if matches!(kind, SgNodeKind::TangentWorld)
                && !matches!(class, SgKind::Surface | SgKind::MaterialPass)
            {
                Some("тангент (мир) есть только у surface/MaterialPass-графов".to_string())
            } else if matches!(kind, SgNodeKind::SurfaceParameters { .. })
                && !matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass)
            {
                // 42a: буфер блоков биндит только geometry-группа surface-
                // пайплайнов; glass/post/compute классов в v1 нет.
                Some("параметры поверхности доступны surface/MaterialPass-графам".to_string())
            } else if matches!(kind, SgNodeKind::MaterialParameters { .. })
                && !matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass)
            {
                // 42b: тот же буфер geometry-группы; стекло/пост — позже.
                Some("параметры материала доступны surface/MaterialPass-графам".to_string())
            } else if matches!(
                kind,
                SgNodeKind::SampleCubemap { .. } | SgNodeKind::BakedCubemap { .. }
            ) && !matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass)
            {
                // SG26f: массив sg_env_tex биндит geometry-sg группа; у
                // стекла слота нет (добавить в bgl_glass_sg по потребности).
                Some("окружение (equirect) доступно surface/MaterialPass-графам".to_string())
            } else if matches!(
                kind,
                SgNodeKind::SampleIrradiance
                    | SgNodeKind::SampleApvGi
                    | SgNodeKind::SampleReflectionProbe
            ) && !matches!(class, SgKind::Surface | SgKind::MaterialPass)
            {
                Some("APV и reflection-пробы доступны surface/MaterialPass-графам".to_string())
            } else if kind.late_indirect_only() && class != SgKind::Surface {
                Some("экранные GI/SSR доступны только surface-графам".into())
            } else if class == SgKind::MaterialPass && kind.material_pass_unsupported() {
                Some(
                    "фиксированный scene_color/g_depth недоступен MaterialPass — объявите target в reads и используйте PassTargetRead"
                        .into(),
                )
            } else if matches!(
                kind,
                SgNodeKind::VaryingOut { .. } | SgNodeKind::VaryingIn { .. }
            ) && !matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass)
            {
                // SG27g: varying'и объявляет только mesh.wgsl (маркеры
                // %SG_VSOUT_*%); glass/post/compute шаблоны не трогаем.
                Some("кастомные интерполяторы доступны surface/MaterialPass-графам".to_string())
            } else if matches!(kind, SgNodeKind::PassTargetRead { .. })
                && class != SgKind::MaterialPass
            {
                Some("чтение цели прохода доступно только MaterialPass-графам".to_string())
            } else if kind.glass_only() && graph.kind != SgKind::Glass {
                // SG52 (screen_probe): эмиссия ссылается на скоуп fs_glass
                // (screen_probe/scene_color/прелюда/in.pos) — прочим
                // шаблонам нечего ей дать.
                Some("нода доступна только glass-графам (скоуп fs_glass)".to_string())
            } else if matches!(kind, SgNodeKind::DepthFade)
                && !matches!(graph.kind, SgKind::Glass | SgKind::Particle)
            {
                // DepthFade теперь общий для glass- и particle-хостов:
                // g_depth и in.pos есть в обоих шаблонах, у surface/post/
                // compute слот глубины иной/отсутствует.
                Some("затухание по глубине доступно glass- и particle-графам".to_string())
            } else if matches!(kind, SgNodeKind::PlanarReflection)
                && !matches!(graph.kind, SgKind::Surface | SgKind::Glass)
            {
                // Этап 9 доработки отражений: PlanarParams/зеркальную текстуру
                // биндят geometry-sg группа (b4/b5) и glass-группы (b7/b8);
                // post/compute/sky/free слотов не имеют.
                Some("планарное отражение доступно surface- и glass-графам".to_string())
            } else if class == SgKind::Free && matches!(kind, SgNodeKind::Branch) {
                // Universal-эмиттер свободных графов много-стейтментных
                // конструкций не знает: честная ошибка вместо пустого WGSL.
                Some(
                    "ветвление (if/else) не выражается в свободном графе — используй шаблонный класс или ноду Select"
                        .to_string(),
                )
            } else if kind.sky_only() && graph.kind != SgKind::Sky {
                Some("направление неба доступно только sky-графам".to_string())
            } else if matches!(kind, SgNodeKind::CustomExpr { .. })
                && graph.kind != SgKind::Function
            {
                // Волна 5.2: Custom WGSL — нода тела функции (UE Custom),
                // в шаблонных классах ей не место — как FunctionInput/Output.
                Some("Custom WGSL — только в графах-функциях (.gsf)".to_string())
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(SgError::NodeKindForbidden { node: id, reason });
            }
            // Custom WGSL (волна 5.2): имена входов/выходов — идентификаторы,
            // плейсхолдеры `{x}` — только объявленные пины, скобки парные,
            // каждый выход присвоен (`let {имя}` в коде) и не handle-тип.
            // Иначе подстановка молча промахнётся и WGSL будет битым.
            if let SgNodeKind::CustomExpr {
                code,
                inputs,
                outputs,
                ..
            } = kind
            {
                let ident_ok = |s: &str| {
                    s.chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                };
                for p in inputs {
                    if !ident_ok(&p.name) {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "Custom WGSL: имя входа «{}» — не идентификатор WGSL",
                                p.name
                            ),
                        });
                    }
                }
                if outputs.is_empty() {
                    return Err(SgError::NodeKindForbidden {
                        node: id,
                        reason: "Custom WGSL: нужен хотя бы один выход".into(),
                    });
                }
                for (pi, p) in outputs.iter().enumerate() {
                    if !ident_ok(&p.name) {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "Custom WGSL: имя выхода «{}» — не идентификатор WGSL",
                                p.name
                            ),
                        });
                    }
                    // Handle-типы (sampler/texture) — только входы: let хэндла
                    // в WGSL невалиден, инлайн-механика SamplerState на
                    // стейтменты не обобщается (как запрет handle-возвратов
                    // fn_def).
                    if p.sg_type().is_resource() {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "Custom WGSL: выход «{}» — handle-тип (сэмплеры и текстуры — только входы)",
                                p.name
                            ),
                        });
                    }
                    let decl = format!("let {{{}}}", p.name);
                    if !code.contains(&decl) {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "Custom WGSL: выход «{}» не присвоен в коде (let {{{}}} = …)",
                                p.name, p.name
                            ),
                        });
                    }
                    if inputs.iter().any(|i| i.name == p.name) {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "Custom WGSL: имя выхода «{}» совпадает с именем входа",
                                p.name
                            ),
                        });
                    }
                    if outputs[pi + 1..].iter().any(|q| q.name == p.name) {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!("Custom WGSL: имя выхода «{}» дублируется", p.name),
                        });
                    }
                }
                let names: Vec<&str> = inputs
                    .iter()
                    .chain(outputs.iter())
                    .map(|p| p.name.as_str())
                    .collect();
                let mut depth = 0usize;
                let mut token = String::new();
                for ch in code.chars() {
                    match ch {
                        '{' => {
                            if depth > 0 {
                                return Err(SgError::NodeKindForbidden {
                                    node: id,
                                    reason: "Custom WGSL: вложенная «{» в коде".into(),
                                });
                            }
                            depth += 1;
                            token.clear();
                        }
                        '}' => {
                            if depth == 0 {
                                return Err(SgError::NodeKindForbidden {
                                    node: id,
                                    reason: "Custom WGSL: лишняя «}» в коде".into(),
                                });
                            }
                            depth -= 1;
                            if !names.contains(&token.as_str()) {
                                return Err(SgError::NodeKindForbidden {
                                    node: id,
                                    reason: format!(
                                        "Custom WGSL: плейсхолдер «{token}» не является пином ноды (вход/выход)"
                                    ),
                                });
                            }
                            token.clear();
                        }
                        _ if depth > 0 => token.push(ch),
                        _ => {}
                    }
                }
                if depth != 0 {
                    return Err(SgError::NodeKindForbidden {
                        node: id,
                        reason: "Custom WGSL: незакрытая «{» в коде".into(),
                    });
                }
            }
            match kind {
                // Вызов функции (волна «Texture2D-пины»): текстурный
                // аргумент обязан быть подключён или иметь снапшот-дефолт
                // (идентификатор биндинга) — дефолта-значения у хэндла нет,
                // пустой argv дал бы невалидный WGSL.
                SgNodeKind::FunctionCall { path, .. } => {
                    if path.is_empty() {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: "у вызова функции не указан путь к .gsf".into(),
                        });
                    }
                    for (i, p) in kind.inputs().iter().enumerate() {
                        if !matches!(
                            p.ty,
                            SgType::Texture2DArray
                                | SgType::Image(_)
                                | SgType::TextureAsset2D
                                | SgType::TextureArrayRef
                        ) {
                            continue;
                        }
                        let wired = graph
                            .edges
                            .iter()
                            .any(|e| e.to_node == id && e.to_port as usize == i);
                        // Двухуровневые дефолты SG19c: defaults ноды, затем
                        // дефолт пина снапшота.
                        let default = nodes[&id]
                            .defaults
                            .get(p.name.as_str())
                            .cloned()
                            .unwrap_or_else(|| p.default.clone());
                        if !wired && default.trim().is_empty() {
                            return Err(SgError::BadFunction {
                                node: id,
                                reason: format!(
                                    "текстурный аргумент «{}» обязан быть подключён (дефолта-значения у хэндлов нет)",
                                    p.name
                                ),
                            });
                        }
                    }
                }
                // Состояние сэмплера: комбинация обязана быть в таблице
                // пресетов (анизо >1 — только Trilinear+Repeat/Clamp;
                // иное отвергается со списком валидных, как «not all modes
                // on all platforms» у Unity).
                SgNodeKind::SamplerState {
                    filter,
                    wrap,
                    aniso,
                } => {
                    if sg_preset_name(*filter, *wrap, *aniso).is_none() {
                        let valid: Vec<String> = SG_PRESETS
                            .iter()
                            .map(|p| {
                                format!(
                                    "{}/{}/{}",
                                    p.filter.label(),
                                    p.wrap.label(),
                                    p.aniso.label()
                                )
                            })
                            .collect();
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "пресет сэмплера {}/{}/{} вне таблицы; валидные: {}",
                                filter.label(),
                                wrap.label(),
                                aniso.label(),
                                valid.join(", ")
                            ),
                        });
                    }
                }
                // Хинт сэмплинга на константной текстуре (SG28b) — та же
                // проверка комбинации, что у ноды SamplerState.
                SgNodeKind::ConstantTexture {
                    sampler: Some(h), ..
                }
                | SgNodeKind::BakedTexture {
                    sampler: Some(h), ..
                } => {
                    if h.preset_name().is_none() {
                        let valid: Vec<String> = SG_PRESETS
                            .iter()
                            .map(|p| {
                                format!(
                                    "{}/{}/{}",
                                    p.filter.label(),
                                    p.wrap.label(),
                                    p.aniso.label()
                                )
                            })
                            .collect();
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: format!(
                                "хинт сэмплинга {}/{}/{} вне таблицы; валидные: {}",
                                h.filter.label(),
                                h.wrap.label(),
                                h.aniso.label(),
                                valid.join(", ")
                            ),
                        });
                    }
                }
                SgNodeKind::ConstantScalar { value } if !value.is_finite() => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantColor { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantVec2 { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::LiteralConstant { value }
                    if super::catalog::literal_value_expr(value).is_none() =>
                {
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
                    if matches!(class, SgKind::Particle | SgKind::Decal)
                        && graph
                            .params
                            .iter()
                            .any(|p| p.name == *name && p.sampler.is_some())
                    {
                        return Err(SgError::NodeKindForbidden {
                            node: id,
                            reason: "particle-граф использует только material_sampler; sampler-хинт параметра недоступен".into(),
                        });
                    }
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
        params: &[(&str, SgParamType, u32)],
        node: u64,
        name: &str,
        want: SgParamType,
    ) -> Result<(), SgError> {
        match params.iter().find(|(n, _, _)| *n == name) {
            None => Err(SgError::BadParam {
                node,
                name: name.to_string(),
                reason: "не объявлен в таблице params".into(),
            }),
            Some(&(_, got, _)) if got != want => Err(SgError::BadParam {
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

    /// Узел принадлежит области видимости управляющей ноды (тело цикла или
    /// ветка if/else): эмитится внутри её блока, в общий топ-порядок не
    /// попадает.
    fn is_scoped_node(&self, id: &u64) -> bool {
        self.loops.values().any(|info| info.region.contains(id))
            || self
                .branches
                .values()
                .any(|info| info.then_region.contains(id) || info.else_region.contains(id))
    }

    /// Зависимости узла (источники подключённых рёбер) в достижимом множестве.
    /// У StaticSwitch (SG11b) мёртвая ветка не требуется — её подграф не
    /// эмитится вовсе. У Loop (SG12) тело не считается: оно эмитится вместе
    /// с циклом; ждём count/init-каналы и внешние зависимости тела (SG25:
    /// источник cont снаружи региона — тоже ждём, внутри — эмитится в теле).
    fn deps_ready(&self, id: u64, done: &BTreeSet<u64>) -> bool {
        let kind = &self.nodes[&id].kind;
        if let SgNodeKind::RepeatCore {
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
        // Ветвление (if/else): ждём условие и общие/внешние зависимости;
        // узлы веток эмитятся внутри блока branch_lines.
        if matches!(kind, SgNodeKind::Branch) {
            let info = &self.branches[&id];
            return info
                .external
                .iter()
                .all(|d| !self.reachable.contains(d) || done.contains(d));
        }
        let dead = dead_switch_ports(kind, &self.statics);
        let edges_ok = kind.inputs().iter().enumerate().all(|(port_idx, _)| {
            if dead.contains(&port_idx) {
                return true;
            }
            match self.incoming.get(&(id, port_idx as u32)) {
                // Теневая редукция: ветки вне достижимого множества (порты
                // корня вне прунинга) эмитить не надо — зависимость мёртва.
                Some(e) => !self.reachable.contains(&e.from_node) || done.contains(&e.from_node),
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
            // Ветвление (if/else): выход — доминанта then/else, как у Select.
            SgNodeKind::Branch => {
                let ins = node.kind.inputs();
                let w = self
                    .input_type(id, 1, &ins[1])
                    .width()
                    .max(self.input_type(id, 2, &ins[2]).width());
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
            SgNodeKind::RepeatCore { accs, .. } => {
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
                let mut mat = false;
                for (i, p) in node.kind.inputs().iter().enumerate() {
                    let t = self.input_type(id, i as u32, p);
                    if t == SgType::Matrix4 {
                        mat = true;
                    }
                    w = w.max(t.width());
                }
                // Матричный вход (волна .gsf-3): m*m и m*скаляр остаются
                // матрицей (from_width(0/1) дал бы vec4/скаляр; деления
                // матрицы WGSL не определяет); m*vec4 — вектор ширины
                // вектора (валидный WGSL mat4x4f * vec4f).
                if mat && w <= 1 {
                    SgType::Matrix4
                } else {
                    SgType::from_width(w)
                }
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
        // Хэндл-тип источника (текстура-объект, волна «Texture2D-пины»):
        // let хэндла невалиден — инлайним выход источника дословно (пин
        // функции — параметр, TextureObject — имя биндинга, рерут — его
        // источник).
        if matches!(
            self.out_type(e.from_node, e.from_port),
            SgType::Texture2DArray | SgType::Image(_)
        ) {
            return self
                .out_expr(e.from_node, e.from_port as usize)
                .expect("src_expr: текстурный источник валиден");
        }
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
            // Состояние сэмплера: значение — имя статического пресета,
            // инлайнится в потребителя (let невозможен — sampler не
            // value-тип WGSL). Валидность комбинации — в check_reachable;
            // fallback недостижим, material_sampler — страховка от паники.
            SgNodeKind::SamplerState {
                filter,
                wrap,
                aniso,
            } => sg_preset_name(*filter, *wrap, *aniso)
                .unwrap_or("material_sampler")
                .to_string(),
            // Цикл (SG12/SG25): out_k — let свёртки (легаси sgN_0 при одном
            // канале), index — переменная for-блока, prev_k — let начала
            // итерации (скоуп проверяет Codegen::new — LoopIndex/PrevLeak).
            SgNodeKind::RepeatCore { accs, .. } => {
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
                if matches!(port.ty, SgType::TextureAsset2D | SgType::TextureArrayRef) {
                    return self.texture_ref_expr(*e, id, &port.name, port.ty);
                }
                let src = self.src_expr(*e);
                // Полиморфные ноды принимают любой тип (доминирующий
                // выводится в out_expr); типизированные проверяют строго.
                // У Loop (SG12) init/body — любой тип (сплат до доминирующего
                // в loop_lines), count остаётся строгим скаляром.
                if self.is_polymorphic(&self.node(id).kind)
                    || matches!(
                        &self.node(id).kind,
                        SgNodeKind::RepeatCore { .. } if port.name != "count"
                    )
                    // Ветвление: then/else — любой float (доминанта в
                    // branch_lines), cond проверяется там же строго.
                    || matches!(&self.node(id).kind, SgNodeKind::Branch)
                    // Рерут проводит любой тип (хэндлы тоже) — строгий
                    // порт за ним.
                    || matches!(&self.node(id).kind, SgNodeKind::Reroute)
                {
                    return Ok(src);
                }
                let got = self.out_type(e.from_node, e.from_port);
                // SamplerState и текстура-объект (волна «Texture2D-пины») —
                // строгое равенство типов: сплат/коэрсия к хэндлу
                // бессмысленны, попытка — честная ошибка, а не мусорный
                // WGSL на ровном месте.
                let resource = SgType::is_resource;
                if resource(port.ty) || resource(got) {
                    return if got == port.ty {
                        Ok(src)
                    } else {
                        Err(SgError::TypeMismatch {
                            node: id,
                            port: port.name.clone(),
                            want: port.ty,
                            got,
                        })
                    };
                }
                if got == port.ty {
                    return Ok(src);
                }
                if got == SgType::Scalar && port.ty != SgType::Scalar {
                    return Ok(splat(&src, got, port.ty));
                }
                // Float-векторы разной ширины — неявная конвертация
                // (coerce_vector); булево семейство и vec→scalar строги.
                // Матрица (волна .gsf-3) в векторную конвертацию не
                // заворачивается — несовпадение даёт честную ошибку.
                if !got.is_bool()
                    && got != SgType::Scalar
                    && port.ty != SgType::Scalar
                    && got != SgType::Matrix4
                    && port.ty != SgType::Matrix4
                {
                    return Ok(coerce_vector(&src, got, port.ty));
                }
                Err(SgError::TypeMismatch {
                    node: id,
                    port: port.name.clone(),
                    want: port.ty,
                    got,
                })
            }
            None if matches!(port.ty, SgType::TextureAsset2D | SgType::TextureArrayRef) => {
                Err(SgError::BadFunction {
                    node: id,
                    reason: format!("Подключите вход Texture2D «{}»", port.name),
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
            None if self.shadow
                && matches!(self.node(id).kind, SgNodeKind::BlueNoiseScreen)
                && port.name == "uv" =>
            {
                format!("shadow_camera_uv({})", self.shadow_camera_pos)
            }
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

    /// Чтение глобального параметра проекта (42e): слово Frame uniform
    /// (frame.globals — виден всем классам и стадиям). i32/u32-слова едут
    /// битами f32 и конвертируются биткастом — система типов графа
    /// float-only.
    fn global_param_expr(&self, id: u64, name: &str) -> Result<String, SgError> {
        let (word, kind) = self
            .custom
            .global_word_of(name)
            .ok_or_else(|| SgError::BadParam {
                node: id,
                name: name.to_string(),
                reason:
                    "нет в глобальном наборе кастомных параметров проекта («Мир») — пересоздай ноду"
                        .into(),
            })?;
        let comp = ["x", "y", "z", "w"][(word % 4) as usize];
        let raw = format!("frame.globals[{}].{comp}", word / 4);
        Ok(match kind {
            SgCustomKind::F32 => raw,
            SgCustomKind::I32 => format!("f32(bitcast<i32>({raw}))"),
            SgCustomKind::U32 => format!("f32(bitcast<u32>({raw}))"),
        })
    }

    /// Shared by old ParamTexture and a freshly migrated 2D reference.
    fn legacy_param_texture_sample(
        &self,
        id: u64,
        name: &str,
        clamp: bool,
        mip: SgMipMode,
        out_port: usize,
        checked_resource: Option<&str>,
    ) -> Result<String, SgError> {
        let i = self.param_slot(name, id)?;
        let node = self.node(id);
        let ports = node.kind.inputs();
        let uv = self.input_expr(id, &ports[0])?;
        // Трансформ UV (Tiling/Offset материала): строка трансформов
        // по слоту параметра — tiling .xy, offset .zw; нейтральные
        // [1,1]/[0,0] не меняют uv (старые материалы).
        let transform = self.texture_transform_read(name, i);
        let param_row = self.param_read(i);
        let uv = format!("({uv} * {transform}.xy + {transform}.zw)");
        // Строка параметра: x = слой (положительный), y = 1 — карта
        // в ЛИНЕЙНОМ data-массиве (44b), 0 — в цветном sRGB. Оба
        // сэмпла обязаны выполняться (textureSample в uniform
        // control flow), поэтому слой КАЖДОЙ ветки клампится к
        // числу слоёв СВОЕГО массива: мёртвая ветка с слоем из
        // чужой библиотеки уходит за границу массива (undefined
        // поведение, 2026-10-26 — гасило материал и тень).
        // Сэмплер (SG26e): подключённый SamplerState (порт «sampler»)
        // — статический пресет; без ребра — хинт декларации параметра
        // (единый сэмплинг всех нод параметра); без хинта — clamp ?
        // ClampToEdge : общий; вне material-пути (post/compute) —
        // linear_sampler. Невалидная комбинация хинта отсечена
        // валидацией build_param_tables — unwrap недостижим.
        let smp = if self.incoming.contains_key(&(id, 1)) {
            self.input_expr(id, &ports[1])?
        } else if let Some(h) = self.sampler_hints.get(name) {
            h.preset_name().unwrap_or(self.sampler).to_string()
        } else if clamp && self.sampler == "material_sampler" {
            "material_sampler_clamp".to_string()
        } else {
            self.sampler.to_string()
        };
        // Порты мип-режима — хвост после «sampler» ([lod] | [bias] |
        // [ddx, ddy]; при Standard пуст).
        let mut extra = Vec::new();
        for p in ports[2..].iter().filter(|p| p.ty != SgType::TextureAsset2D) {
            extra.push(self.input_expr(id, p)?);
        }
        // A migrated SampleTexture already resolved its wired resource, even in
        // Glass. Only an old unconnected ParamTexture may use the legacy path.
        let fallback_handle;
        let handle = if let Some(checked) = checked_resource {
            Some(checked)
        } else if self.material_tables {
            fallback_handle = format!("sg_resource_parameter({param_row}, false)");
            Some(fallback_handle.as_str())
        } else {
            None
        };
        if let Some(handle) = handle {
            let sample = logical_texture_read(handle, &smp, &uv, "sample", "", mip, &extra);
            return Ok(crate::shader_graph::catalog::tex_out(&sample, out_port));
        }
        let layer_tr =
            format!("min(i32({param_row}.x + 0.5), i32(textureNumLayers(material_tex)) - 1)");
        let layer_td =
            format!("min(i32({param_row}.x + 0.5), i32(textureNumLayers(material_data_tex)) - 1)");
        let sample = format!(
            "select({tr}, {td}, {param_row}.y > 0.5)",
            tr = crate::shader_graph::catalog::tex_sample(
                "material_tex",
                &smp,
                &uv,
                &layer_tr,
                mip,
                &extra,
            ),
            td = crate::shader_graph::catalog::tex_sample(
                "material_data_tex",
                &smp,
                &uv,
                &layer_td,
                mip,
                &extra,
            ),
        );
        Ok(crate::shader_graph::catalog::tex_out(&sample, out_port))
    }

    /// Materialize a value only at the function boundary. Direct asset samples
    /// retain their existing specialized sampler and UV paths.
    fn texture_ref_expr(
        &self,
        mut edge: SgEdge,
        id: u64,
        port: &str,
        want: SgType,
    ) -> Result<String, SgError> {
        let got = self.out_type(edge.from_node, edge.from_port);
        if got != want {
            return Err(SgError::TypeMismatch {
                node: id,
                port: port.into(),
                want,
                got,
            });
        }
        for _ in 0..=self.nodes.len() {
            if !matches!(self.node(edge.from_node).kind, SgNodeKind::Reroute) {
                break;
            }
            let Some(upstream) = self.incoming.get(&(edge.from_node, 0)) else {
                return Err(SgError::BadFunction {
                    node: id,
                    reason: format!("Не подключён {port}"),
                });
            };
            edge = *upstream;
        }
        if matches!(self.node(edge.from_node).kind, SgNodeKind::Reroute) {
            return Err(SgError::Cycle {
                node: edge.from_node,
            });
        }
        let source = self.node(edge.from_node);
        match &source.kind {
            SgNodeKind::FunctionInput { name, .. } => Ok(name.clone()),
            SgNodeKind::FunctionCall { .. } => Ok(self.src_expr(edge)),
            SgNodeKind::BakedTextureAsset2D {
                layer,
                role,
                generation,
            }
            | SgNodeKind::BakedTextureArrayAsset {
                layer,
                role,
                generation,
            } if *layer != crate::textures::MISSING_TEXTURE_LAYER => {
                let role = u32::from(*role == SgTextureObj::MaterialData);
                Ok(match generation {
                    Some(g) => format!(
                        "SgTexture2DRef({layer}u, {role}u, {}u, {}u)",
                        *g as u32,
                        g >> 32
                    ),
                    None => format!("sg_resource_ref_2d({layer}u, {role}u)"),
                })
            }
            SgNodeKind::TextureAssetParameter { name, .. }
            | SgNodeKind::TextureArrayParameter { name } => {
                if !self.params.iter().any(|(param, ty, count)| {
                    *param == name && *ty == SgParamType::Texture && *count == 1
                }) {
                    return Err(SgError::BadParam {
                        node: source.id,
                        name: name.clone(),
                        reason: "ожидался параметр Texture2D".into(),
                    });
                }
                let slot = self.param_slot(name, source.id)?;
                let row = self.param_read(slot);
                Ok(format!(
                    "sg_resource_parameter({row}, {})",
                    want == SgType::TextureArrayRef
                ))
            }
            // Unresolved authoring paths do not carry a generation.
            _ => Ok("SgTexture2DRef(0u)".into()),
        }
    }

    /// One lowering for logical references: source, sampler and mip policy are
    /// resolved once and reused by ordinary, projected and finite-difference taps.
    fn sample_asset_2d(&self, id: u64, out: usize) -> Result<Option<String>, SgError> {
        use super::catalog::tex_out;
        let node = self.node(id);
        let array = matches!(node.kind, SgNodeKind::SampleTextureArray { .. });
        let Some(pin) = (if array {
            Some(0)
        } else {
            node.kind.texture_asset_input()
        }) else {
            return Ok(None);
        };
        let ports = node.kind.inputs();
        let Some(mut wire) = self.incoming.get(&(id, pin as u32)).copied() else {
            if array {
                return Err(SgError::BadFunction {
                    node: id,
                    reason: "подключите Texture2DArray".into(),
                });
            }
            return Ok(None);
        };
        let handle = self.texture_ref_expr(wire, id, &ports[pin].name, ports[pin].ty)?;
        while matches!(self.node(wire.from_node).kind, SgNodeKind::Reroute) {
            wire = self.incoming[&(wire.from_node, 0)];
        }
        let producer = self.node(wire.from_node);
        let triplanar = matches!(
            node.kind,
            SgNodeKind::TriplanarTexture { .. } | SgNodeKind::TriplanarBaked { .. }
        );
        let height = matches!(node.kind, SgNodeKind::NormalFromHeight { .. });
        let normal = node.kind.tex_type() == SgTexType::Normal;
        let mip = node.kind.mip_mode();
        if let SgNodeKind::TextureAssetParameter {
            name,
            legacy_clamp: Some(clamp),
        } = &producer.kind
        {
            if !normal && !triplanar && !height && !array {
                return self
                    .legacy_param_texture_sample(id, name, *clamp, mip, out, Some(&handle))
                    .map(Some);
            }
        }
        let missing = if height {
            "vec3f(1,0,1)".to_owned()
        } else {
            tex_out("vec4f(1.0, 0.0, 1.0, 1.0)", out)
        };
        if normal
            && matches!(
                producer.kind,
                SgNodeKind::TextureAsset2D {
                    role: SgTextureObj::MaterialColor,
                    ..
                } | SgNodeKind::BakedTextureAsset2D {
                    role: SgTextureObj::MaterialColor,
                    ..
                }
            )
        {
            return Err(SgError::NodeKindForbidden {
                node: id,
                reason: "для типа «Нормаль» подключите Texture2D с ролью Data".into(),
            });
        }
        if handle == "SgTexture2DRef(0u)" {
            return Ok(Some(missing));
        }
        let val = |name: &str| {
            self.input_expr(
                id,
                ports
                    .iter()
                    .find(|p| p.name == name)
                    .expect("sampling port"),
            )
        };
        let param = match &producer.kind {
            SgNodeKind::TextureAssetParameter { name, .. }
            | SgNodeKind::TextureArrayParameter { name } => Some(name),
            _ => None,
        };
        let connected = val("sampler")?;
        let sampler = if !connected.is_empty() {
            connected.as_str()
        } else if let Some(hint) = param
            .and_then(|n| self.sampler_hints.get(n))
            .and_then(|h| h.preset_name())
        {
            hint
        } else if triplanar {
            node.kind.triplanar_sampler("")
        } else {
            self.sampler
        };
        let index = if array {
            format!("sg_resource_array_index({}), ", val("index")?)
        } else {
            String::new()
        };
        let op = if array { "array" } else { "sample" };
        let extra = ports
            .iter()
            .filter(|p| matches!(p.name.as_str(), "lod" | "bias" | "ddx" | "ddy"))
            .map(|p| self.input_expr(id, p))
            .collect::<Result<Vec<_>, _>>()?;
        let read = |uv: &str| logical_texture_read(&handle, sampler, uv, op, &index, mip, &extra);
        if triplanar {
            let ins = ports
                .iter()
                .take(4)
                .map(|p| self.input_expr(id, p))
                .collect::<Result<Vec<_>, _>>()?;
            let point = format!("({} * {})", ins[0], ins[2]);
            let (x, y, z) = (
                read(&format!("{point}.zy")),
                read(&format!("{point}.xz")),
                read(&format!("{point}.xy")),
            );
            let blend = format!(
                "sg_resource_projection({x}, {y}, {z}, {}, {})",
                ins[1], ins[3]
            );
            return Ok(Some(tex_out(&blend, out)));
        }
        let mut uv = val("uv")?;
        if let Some(name) = param {
            let transform = self.texture_transform_read(name, self.param_slot(name, producer.id)?);
            uv = format!("({uv} * {transform}.xy + {transform}.zw)");
        }
        if height {
            let (step, strength) = (val("offset")?, val("strength")?);
            let tap = |x: &str, y: &str| read(&format!("({uv} + vec2f({x},{y}) * {step})"));
            let (l, r, d, u) = (tap("-1", "0"), tap("1", "0"), tap("0", "-1"), tap("0", "1"));
            let n = format!("sg_resource_height_normal({l}.r,{r}.r,{d}.r,{u}.r,{step},{strength})");
            return Ok(Some(format!(
                "select({missing}, {n}, sg_resource_valid_2d({handle}))"
            )));
        }
        let sample = read(&uv);
        let decoded = if array {
            tex_out(&sample, out)
        } else {
            node.kind
                .decode_texture_sample(&sample, &format!("i32({handle}.x)"), out)
        };
        Ok(Some(if normal {
            format!(
                "select({missing}, {decoded}, sg_resource_valid_2d({handle}) && {handle}.y == 1u)"
            )
        } else {
            decoded
        }))
    }

    /// .gsf calls forward this context explicitly (including through nested functions).
    fn relief_surface_inputs(&self) -> [&'static str; 3] {
        if self.in_function {
            ["sg_spom_uv", "sg_spom_world", "sg_spom_normal"]
        } else {
            ["in.uv", "in.world", "geom_n"]
        }
    }

    fn spom_lines(&self, id: u64, indent: &str, lines: &mut Vec<String>) -> Result<(), SgError> {
        let node = self.node(id);
        let ports = node.kind.inputs();
        let val = |p: usize| self.input_expr(id, &ports[p]);
        let [base_uv, world, normal] = self.relief_surface_inputs();
        let uv = if self.incoming.contains_key(&(id, 2)) || node.defaults.contains_key("uv") {
            val(2)?
        } else {
            base_uv.into()
        };
        // A camera-space hit has no meaning in a shadow atlas. Preserve caster
        // coverage from the original mesh UV even if the displaced UV feeds alpha.
        // Validate the required typed input in all variants, even though the
        // geometric caster does not read it.
        let resource = val(0)?;
        let fields = if self.shadow {
            [uv, val(4)?, "0.0".into(), "1.0".into(), "1.0".into()]
        } else {
            let mut wire = self.incoming[&(id, 0)];
            while matches!(self.node(wire.from_node).kind, SgNodeKind::Reroute) {
                wire = self.incoming[&(wire.from_node, 0)];
            }
            let producer = self.node(wire.from_node);
            let (param, clamp) = match &producer.kind {
                SgNodeKind::TextureAssetParameter { name, legacy_clamp } => {
                    (Some(name), legacy_clamp.unwrap_or(false))
                }
                _ => (None, false),
            };
            let st = if let Some(name) = param {
                self.texture_transform_read(name, self.param_slot(name, producer.id)?)
            } else {
                "vec4f(1,1,0,0)".into()
            };
            let connected = val(1)?;
            let sampler = if connected.is_empty() {
                param
                    .and_then(|n| self.sampler_hints.get(n))
                    .and_then(|h| h.preset_name())
                    .unwrap_or(if clamp {
                        "material_sampler_clamp"
                    } else {
                        self.sampler
                    })
            } else {
                &connected
            };
            let v4 = |a, b, c, d| -> Result<String, SgError> {
                Ok(format!(
                    "vec4f({}, {}, {}, {})",
                    val(a)?,
                    val(b)?,
                    val(c)?,
                    val(d)?
                ))
            };
            let visible = self.incoming.iter().any(|((dst, _), edge)| {
                edge.from_node == id && edge.from_port == 4 && self.reachable.contains(dst)
            });
            let strength = if visible { val(6)? } else { "0.0".into() };
            let relief = format!("vec4f({}, {}, {}, {strength})", val(3)?, val(4)?, val(5)?);
            let steps = v4(7, 8, 9, 10)?;
            let rect = val(11)?;
            let edge = v4(12, 13, 14, 15)?;
            let light = val(16)?;
            let channel = val(17)?;
            // Orthographic rays are parallel: use the same test and camera axis
            // as relief_point, rather than inventing parallax away from frame center.
            let view = format!("sg_surface_to_eye({world})");
            lines.push(format!("{indent}let sg{id}_hit = sg_spom_trace({resource}, {sampler}, {uv}, {st}, {world}, {normal}, {view}, {light}, {relief}, {steps}, {rect}, {edge}, {channel});"));
            ["uv", "depth", "ray_offset", "coverage", "visibility"]
                .map(|field| format!("sg{id}_hit.{field}"))
        };
        for (p, value) in fields.into_iter().enumerate() {
            lines.push(format!("{indent}let sg{id}_{p} = {value};"));
        }
        Ok(())
    }

    /// Emit value outputs only, identically in a function, branch, or loop.
    /// Texture bindings and semantic asset references are resolved by consumers.
    fn push_value_lines(
        &self,
        id: u64,
        indent: &str,
        lines: &mut Vec<String>,
    ) -> Result<(), SgError> {
        if matches!(self.node(id).kind, SgNodeKind::Spom) {
            return self.spom_lines(id, indent, lines);
        }
        for port in 0..self.node(id).kind.outputs().len() {
            if matches!(
                self.out_type(id, port as u32),
                SgType::Texture2DArray
                    | SgType::Image(_)
                    | SgType::TextureAsset2D
                    | SgType::TextureArrayRef
            ) {
                continue;
            }
            let expr = self.out_expr(id, port)?;
            lines.push(format!("{indent}let sg{id}_{port} = {expr};"));
        }
        Ok(())
    }

    /// Выражение выхода (узел, порт) с проверкой типов входов.
    fn out_expr(&self, id: u64, out_port: usize) -> Result<String, SgError> {
        if let Some(sample) = self.sample_asset_2d(id, out_port)? {
            return Ok(sample);
        }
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
            SgNodeKind::ParamGlobal { name } => {
                return self.global_param_expr(id, name);
            }
            SgNodeKind::ParamArray { name } => {
                // Элемент массива (42f): динамический индекс ребром,
                // кламп к [0, count-1] — мимо страницы нельзя.
                let (slot, rows) = self.array_slot(name, node.id)?;
                let idx = self.input_expr(id, &node.kind.inputs()[0])?;
                let row = format!("{slot} + min(max(i32({idx}), 0), {} - 1)", rows);
                return Ok(format!("{}.x", self.param_read(row)));
            }
            // Целое (SG22a) читается как f32: страница хранит значение в .x
            // (значения < 2²⁴ точны); «целость» живёт только в редакторе —
            // выражение совпадает со скалярным параметром.
            SgNodeKind::ParamScalar { name } | SgNodeKind::ParamInt { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("{}.x", self.param_read(i)));
            }
            // Флаг (SG22a): выход bool — годится в And/Or/Select/StaticSwitch.
            SgNodeKind::ParamBool { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("{}.x > 0.5", self.param_read(i)));
            }
            SgNodeKind::ParamVec2 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("{}.xy", self.param_read(i)));
            }
            SgNodeKind::ParamVec3 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("{}.xyz", self.param_read(i)));
            }
            SgNodeKind::ParamColor { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("{}.rgb", self.param_read(i)));
            }
            SgNodeKind::ParamTexture { name, clamp, mip } => {
                return self.legacy_param_texture_sample(id, name, *clamp, *mip, out_port, None);
            }
            _ => {}
        }
        // Чтение цели MaterialPass-пасса: bindings группы 2, порядок = reads
        // layout'а. Имя ноды — локальный alias из pass-list.
        if let SgNodeKind::PassTargetRead { name, access } = &node.kind {
            let layout = self
                .material_pass_layout
                .ok_or_else(|| SgError::NodeKindForbidden {
                    node: id,
                    reason: "PassTargetRead допустим только в MaterialPass-графе".into(),
                })?;
            let idx = layout
                .reads
                .iter()
                .position(|r| r.name == *name)
                .ok_or_else(|| SgError::NodeKindForbidden {
                    node: id,
                    reason: format!("read «{name}» не объявлен в reads прохода"),
                })? as u32;
            let read = &layout.reads[idx as usize];
            let tex = format!("sg_mp_read_{idx}");
            let uv = self.input_expr(id, &node.kind.inputs()[0])?;
            let coord = format!(
                "vec2i(clamp({uv} * vec2f(textureDimensions({tex})), vec2f(0.0), vec2f(textureDimensions({tex})) - vec2f(1.0)))"
            );
            let value = match read.ty {
                crate::material_pass::PassReadType::FloatFilterable => {
                    if *access == SgPassReadAccess::Sample
                        && read.access == crate::material_pass::PassReadAccess::Sample
                    {
                        format!("textureSample({tex}, material_sampler, {uv})")
                    } else {
                        format!("textureLoad({tex}, {coord}, 0)")
                    }
                }
                crate::material_pass::PassReadType::FloatUnfilterable
                | crate::material_pass::PassReadType::Uint => {
                    format!("textureLoad({tex}, {coord}, 0)")
                }
                crate::material_pass::PassReadType::Depth => {
                    format!("vec4f(textureLoad({tex}, {coord}, 0), 0.0, 0.0, 0.0)")
                }
            };
            return Ok(match read.ty {
                crate::material_pass::PassReadType::Uint => {
                    // textureLoad texture_2d<u32> → vec4u; WGSL умеет
                    // покомпонентное vec4f(vec4u).
                    format!("vec4f({value})")
                }
                _ => value,
            });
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
        if matches!(
            &node.kind,
            SgNodeKind::RepeatCore { .. } | SgNodeKind::Branch
        ) {
            // Много-стейтментная эмиссия (loop_lines / branch_lines).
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
        for p in node
            .kind
            .inputs()
            .into_iter()
            .filter(|p| p.ty != SgType::TextureAsset2D)
        {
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
        let expr = if self.shadow {
            match &node.kind {
                // Shadow target имеет собственный @builtin(position);
                // экранная семантика графа обязана оставаться относительно
                // основной камеры.
                SgNodeKind::ScreenPosition => {
                    format!("shadow_camera_uv({})", self.shadow_camera_pos)
                }
                SgNodeKind::DepthFade => {
                    format!("shadow_depth_fade({}, {})", self.shadow_camera_pos, ins[0])
                }
                _ => node.kind.expr(&ins, out_port, dominant),
            }
        } else {
            node.kind.expr(&ins, out_port, dominant)
        };
        Ok(if matches!(node.kind, SgNodeKind::SampleReflectionProbe) {
            expr.replace("object.params6.w", self.object_params6w)
        } else if self.post
            && matches!(
                node.kind,
                SgNodeKind::BlueNoiseScreen | SgNodeKind::BlueNoisePosition
            )
        {
            expr.replace("sg_blue_noise_", "sg_post_blue_noise_")
        } else {
            expr
        })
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

    /// One parameter read in either legacy-page or GPU-storage mode.
    fn texture_transform_read(&self, name: &str, slot: usize) -> String {
        let row = self
            .storage_layout
            .as_ref()
            .and_then(|layout| layout.entry(name))
            .and_then(|entry| entry.texture_transform_offset)
            .map_or(SG_TEX_TRANSFORM_BASE + slot, |offset| offset as usize);
        self.param_read(row)
    }

    fn param_read(&self, row: impl std::fmt::Display) -> String {
        match self.param_access {
            SgParameterAccess::Legacy => format!("sg_params.data[{row}]"),
            SgParameterAccess::Storage(_) => {
                format!("sg_dynamic_param(u32(object.params5.w), u32({row}))")
            }
        }
    }

    /// Индекс строки uniform-страницы параметра (кумулятивная сумма строк
    /// предыдущих параметров — массивы 42f занимают count подряд; имя и
    /// тип уже проверены в [`Codegen::new`]). Массив параметром-скаляром
    /// не читается — только нодой «Элемент массива».
    fn param_slot(&self, name: &str, id: u64) -> Result<usize, SgError> {
        let mut row = 0;
        for (n, _, rows) in &self.params {
            if *n == name {
                return if *rows > 1 {
                    Err(SgError::BadParam {
                        node: id,
                        name: name.to_string(),
                        reason: "массив — читай нодой «Элемент массива»".into(),
                    })
                } else {
                    Ok(self
                        .storage_layout
                        .as_ref()
                        .and_then(|layout| layout.entry(name))
                        .map_or(row, |entry| entry.offset as usize))
                };
            }
            row += *rows as usize;
        }
        Err(SgError::BadParam {
            node: id,
            name: name.to_string(),
            reason: "не объявлен в таблице params".into(),
        })
    }

    /// Слот массива-параметра (42f): первый ряд + число элементов.
    fn array_slot(&self, name: &str, id: u64) -> Result<(usize, u32), SgError> {
        let mut row = 0;
        for (n, _, rows) in &self.params {
            if *n == name {
                let offset = self
                    .storage_layout
                    .as_ref()
                    .and_then(|layout| layout.entry(name))
                    .map_or(row, |entry| entry.offset as usize);
                return Ok((offset, *rows));
            }
            row += *rows as usize;
        }
        Err(SgError::BadParam {
            node: id,
            name: name.to_string(),
            reason: "массив не объявлен в таблице params".into(),
        })
    }

    /// Чтение константы из uniform-страницы (SG17a): None — нода не в
    /// странице (инлайн-фолбэк сверх лимита или экспорт).
    fn const_read(&self, id: u64) -> Option<String> {
        let (row, suffix) = self.consts.get(&id)?;
        Some(format!("{}.{suffix}", self.param_read(row)))
    }

    /// Строки вызова функции (SG19): единственный выход — `let sg{id}_0 =
    /// sg_fn_x(args);`, несколько — temp `sg{id}_c` и поля по портам.
    /// Общий для emit_body и тела Loop: FunctionCall в регионе цикла
    /// эмитится внутрь for-блока (его let живёт там, снаружи — LoopBodyLeak).
    fn fn_call_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        let node = self.node(id);
        let SgNodeKind::FunctionCall {
            uid, path, rets, ..
        } = &node.kind
        else {
            unreachable!("fn_call_lines: узел не вызов функции")
        };
        let fname = self
            .fn_names
            .get(&(*uid, path.clone()))
            .ok_or_else(|| SgError::FnMissing {
                node: id,
                path: path.clone(),
            })?;
        let mut argv = Vec::with_capacity(node.kind.inputs().len() + 2);
        for p in node.kind.inputs().iter() {
            argv.push(self.input_expr(id, p)?);
        }
        if self.fn_object_params6w.contains(fname) {
            argv.push(self.object_params6w.to_string());
        }
        if self.fn_relief_inputs.contains(fname) {
            argv.extend(self.relief_surface_inputs().map(str::to_owned));
        }
        if self.fn_surface_frame.contains(fname) {
            argv.push("sg_frame".into());
        }
        if self.shadow && self.fn_shadow_camera_pos.contains(fname) {
            argv.push(self.shadow_camera_pos.to_string());
        }
        let call = format!("sg_fn_{fname}({})", argv.join(", "));
        Ok(if rets.len() > 1 {
            let mut v = vec![format!("{indent}let sg{id}_c = {call};")];
            for (i, r) in rets.iter().enumerate() {
                v.push(format!("{indent}let sg{id}_{i} = sg{id}_c.{};", r.name));
            }
            v
        } else {
            vec![format!("{indent}let sg{id}_0 = {call};")]
        })
    }

    /// Строки Custom WGSL (волна 5.2): код присваивает выходы сам —
    /// `{имя}` входа заменяется выражением ребра (неподключённый — дефолт
    /// порта), `{имя}` выхода — именем let результата (`sg{id}_{порт}`;
    /// первое вхождение — объявление `let {имя} = …`, остальные — ссылки,
    /// выходы могут строиться друг на друге). Код эмитится дословно.
    /// Общий для emit_body и тела Loop (как fn_call_lines).
    fn custom_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        let node = self.node(id);
        let SgNodeKind::CustomExpr {
            code,
            inputs,
            outputs,
            ..
        } = &node.kind
        else {
            unreachable!("custom_lines: узел не Custom WGSL")
        };
        let mut s = code.clone();
        // Выходы прежде входов (замены не пересекаются: текст замены без
        // фигурных скобок).
        for (i, p) in outputs.iter().enumerate() {
            s = s.replace(&format!("{{{}}}", p.name), &format!("sg{id}_{i}"));
        }
        let ports = node.kind.inputs();
        for (i, p) in inputs.iter().enumerate() {
            let expr = self.input_expr(id, &ports[i])?;
            s = s.replace(&format!("{{{}}}", p.name), &expr);
        }
        Ok(s.lines().map(|l| format!("{indent}{l}")).collect())
    }
    /// Эмиссия ноды «Планарное отражение» (Этап 5 плана отражений; доработка
    /// Этап 9 — вход «Смещение» для искажения волнами и выход «Вес» для
    /// микса с фолбэком в графе): цвет зеркального кадра воды в точке
    /// поверхности. Проекция in.world зеркальным VP из PlanarParams; guard
    /// объединяет выключенный пасс, точку позади зеркала (w ≤ 0) и uv вне
    /// [0,1]; смещение применяется ДО guard (увод uv за кромку = фолбэк,
    /// а не сэмпл соседнего края). Сэмплер — общий material_sampler; select
    /// вместо ветвления (dpdx-контракт скоупа). Строки фиксированы — обратный
    /// импортёр (matchers/calls.rs::match_planar_let) сверяет форму по стадиям.
    /// Эмиссия ноды «Планарное отражение» (Этап 5; Этап 9 — вход «Смещение»
    /// искажает uv, выход «Вес» для микса с фолбэком; Э5 плана снятия
    /// ограничений — вход «Шероховатость»: LOD-выборка мип-цепочки зеркала,
    /// размытие по гладкости). Неподключённая шероховатость — LOD буквально
    /// 0.0 (строка бит-в-бит прежней эмиссии: матчер calls.rs и голдены
    /// завязаны); подключён — LOD = clamp(rough,0,1)·(mips−1): таргет зеркала
    /// несёт мип-цепочку (пасс planar_mips после отражения), уровней log2 от
    /// разрешения — textureNumLevels вместо константы (ресайзобезопасно).
    fn planar_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        if !matches!(self.node(id).kind, SgNodeKind::PlanarReflection) {
            unreachable!("planar_lines: узел не PlanarReflection");
        }
        let ports = self.node(id).kind.inputs();
        let offset = self.input_expr(id, &ports[0])?;
        let lod = if self.incoming.contains_key(&(id, 1)) {
            let rough = self.input_expr(id, &ports[1])?;
            rough
        } else {
            "0.0".to_string()
        };
        Ok(vec![
            format!("{indent}let sg{id}_p = sg_planar_vp(object) * vec4f(in.world, 1.0);"),
            format!(
                "{indent}let sg{id}_uv = sg{id}_p.xy / sg{id}_p.w * vec2f(0.5, -0.5) + vec2f(0.5) + {offset};"
            ),
            format!(
                "{indent}let sg{id}_ok = sg_planar_receiver_enabled(object, in.world) > 0.5 && sg{id}_p.w > 0.0 && all(sg{id}_uv >= vec2f(0.0)) && all(sg{id}_uv <= vec2f(1.0));"
            ),
            format!("{indent}let sg{id}_1 = select(0.0, 1.0, sg{id}_ok);"),
            format!(
                "{indent}let sg{id}_0 = select(vec3f(0.0), sg_planar_sample(object, sg{id}_uv, {lod}).rgb, sg{id}_ok);"
            ),
        ])
    }

    /// Эмиссия пробы экрана (SG52): один марш по глубине, безопасный UV,
    /// цвет, факт и расстояние попадания. Луч строится из
    /// поданной нормали (волны) поверх скоупа fs_glass: unit_rd/p_view —
    /// прелюда шаблона, scene_color/linear_sampler — биндинги b2/b4.
    /// Roughness-вход не подключён — LOD буквально 0.0 (строка бит-в-бит
    /// прежней эмиссии: матчер calls.rs и голдены завязаны); подключён —
    /// LOD = clamp(rough,0,1)·(mips−1): scene_color/gi_applied несут
    /// мип-цепочку (пасс mip_downsample перед стеклом), размытие проб по
    /// roughness. textureNumLevels вместо константы — уровней log2 от
    /// разрешения, оно на ресайзе меняется.
    fn screen_probe_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        let SgNodeKind::ScreenProbe { mode } = &self.node(id).kind else {
            unreachable!("screen_probe_lines: узел не ScreenProbe")
        };
        let ports = self.node(id).kind.inputs();
        let n = self.input_expr(id, &ports[0])?;
        let ior = self.input_expr(id, &ports[1])?;
        let lod = if self.incoming.contains_key(&(id, 2)) {
            let rough = self.input_expr(id, &ports[2])?;
            format!("clamp({rough}, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u)")
        } else {
            "0.0".to_string()
        };
        // Направление луча (мир): Снелл на входе (η = 1/ior) или зеркало.
        let dir = match mode {
            SgProbeMode::Refract => format!("glass_refract(unit_rd, {n}, {ior}, exiting)"),
            SgProbeMode::Reflect => format!("reflect(unit_rd, {n})"),
        };
        let fallback = match mode {
            SgProbeMode::Refract => "miss_refract_radiance",
            SgProbeMode::Reflect => "miss_radiance",
        };
        let reflection_disabled =
            matches!(mode, SgProbeMode::Reflect) && !self.screen_space_reflections;
        let probe = if reflection_disabled {
            "vec2f(-1.0)".to_string()
        } else {
            format!("screen_probe(p_view, sg{id}_view_ray)")
        };
        let mut lines = vec![
            format!(
                "{indent}let sg{id}_view_ray = normalize((frame.view * vec4f({dir}, 0.0)).xyz);"
            ),
            format!("{indent}let sg{id}_hit = {probe};"),
        ];
        match mode {
            SgProbeMode::Refract => {
                // Preserve composited rear transparency when the opaque
                // march misses; validate the bilinear footprint without
                // turning an out-of-screen miss into a valid hit.
                lines.push(format!(
                    "{indent}let sg{id}_sample_uv = select(refracted_background_uv(p_view, sg{id}_view_ray), sg{id}_hit, sg{id}_hit.x >= 0.0);"
                ));
                lines.push(format!(
                    "{indent}let sg{id}_1 = select(sg{id}_sample_uv, glass_safe_scene_uv(sg{id}_sample_uv, in.pos), glass_uv_valid(sg{id}_sample_uv));"
                ));
            }
            SgProbeMode::Reflect => lines.push(format!("{indent}let sg{id}_1 = sg{id}_hit;")),
        }
        if reflection_disabled {
            lines.push(format!("{indent}let sg{id}_0 = {fallback}({dir});"));
        } else {
            lines.push(format!(
                "{indent}let sg{id}_0 = select(textureSampleLevel(scene_color, linear_sampler, sg{id}_1, {lod}).rgb, {fallback}({dir}), sg{id}_1.x < 0.0);"
            ));
        }
        lines.push(format!(
            "{indent}let sg{id}_2 = glass_probe_hit(sg{id}_hit);"
        ));
        lines.push(format!(
            "{indent}let sg{id}_3 = glass_probe_distance(sg{id}_hit, p_view);"
        ));
        lines.push(format!(
            "{indent}glass_probe_debug_capture(&sg_probe_debug, sg{id}_hit, p_view, {});",
            matches!(mode, SgProbeMode::Refract)
        ));
        Ok(lines)
    }

    /// Эмиссия узла Loop (SG12; каналы/prev/cont — SG25): var-аккумуляторы
    /// по каналам + for-блок, внутри — prev-let'ы (значения начала
    /// итерации), let'ы тела (локальный Кана по СОБСТВЕННОМУ региону),
    /// предикат cont и свёртка fold'ом. Итерация с cont = false не
    /// сворачивается и завершает цикл (break после тела, ДО свёртки).
    /// Внешние зависимости тела гарантированно эмитятся до цикла
    /// (deps_ready цикла их ждёт), поэтому в теле доступны по имени.
    /// Вложенный Loop (SG12-v2) — рекурсия с отступом глубже; имена WGSL
    /// уникальны по id ноды на любой глубине.
    /// Эмиссия ветвления (if/else): `var sg{id}_0: T;` + if/else с
    /// присваиваниями. Exclusive-узлы веток эмитятся внутри своих блоков
    /// локальным Кана; общие предки и условие уже в скоупе (external).
    fn branch_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        let body_indent = format!("{indent}    ");
        let info = &self.branches[&id];
        let node = self.node(id);
        if node.kind.output_count() != 1 {
            return Err(SgError::BadBranch {
                node: id,
                reason: "у ветвления ровно один выход".into(),
            });
        }
        let ins = node.kind.inputs();
        // cond — строгий скалярный bool (векторный select — нода Select).
        let cond_ty = self.input_type(id, 0, &ins[0]);
        if cond_ty != SgType::Bool {
            return Err(SgError::BadBranch {
                node: id,
                reason: format!(
                    "условие «cond» должно быть скалярным bool, приходит {}",
                    cond_ty
                ),
            });
        }
        let then_t = self.input_type(id, 1, &ins[1]);
        let else_t = self.input_type(id, 2, &ins[2]);
        for (name, ty) in [("then", then_t), ("else", else_t)] {
            if ty.is_bool() || ty.width() == 0 {
                return Err(SgError::BadBranch {
                    node: id,
                    reason: format!(
                        "ветка «{name}» должна быть float-значением, приходит {ty} (bool/матрицы/handle в V1 не поддерживаются)"
                    ),
                });
            }
        }
        let dom = SgType::from_width(then_t.width().max(else_t.width()));
        let cond = self.input_expr(id, &ins[0])?;
        let then_expr = splat(&self.input_expr(id, &ins[1])?, then_t, dom);
        let else_expr = splat(&self.input_expr(id, &ins[2])?, else_t, dom);

        let mut lines = Vec::new();
        lines.push(format!("{indent}var sg{id}_0: {};", dom.wgsl_name()));
        lines.push(format!("{indent}if ({cond}) {{"));
        self.push_arm_lines(id, &info.then_region, &body_indent, &mut lines)?;
        lines.push(format!("{body_indent}sg{id}_0 = {then_expr};"));
        lines.push(format!("{indent}}} else {{"));
        self.push_arm_lines(id, &info.else_region, &body_indent, &mut lines)?;
        lines.push(format!("{body_indent}sg{id}_0 = {else_expr};"));
        lines.push(format!("{indent}}}"));
        Ok(lines)
    }

    /// Узлы одной ветки в локальном Кана (порядок детерминирован — по id).
    /// Вложенные циклы/ветвления эмитятся рекурсией.
    fn push_arm_lines(
        &self,
        owner: u64,
        region: &BTreeSet<u64>,
        indent: &str,
        lines: &mut Vec<String>,
    ) -> Result<(), SgError> {
        let mut done: BTreeSet<u64> = BTreeSet::new();
        let mut order: Vec<u64> = Vec::with_capacity(region.len());
        let mut ready: BTreeSet<u64> = region
            .iter()
            .copied()
            .filter(|&nid| self.branch_arm_ready(nid, owner, region, &done))
            .collect();
        while let Some(&nid) = ready.iter().next() {
            ready.remove(&nid);
            order.push(nid);
            done.insert(nid);
            for &d in region {
                if !done.contains(&d) && self.branch_arm_ready(d, owner, region, &done) {
                    ready.insert(d);
                }
            }
        }
        if order.len() != region.len() {
            let stuck = region
                .iter()
                .find(|nid| !done.contains(*nid))
                .copied()
                .unwrap();
            return Err(SgError::Cycle { node: stuck });
        }
        for nid in order {
            let rn = self.node(nid);
            if matches!(rn.kind, SgNodeKind::RepeatCore { .. }) {
                lines.extend(self.loop_lines(nid, indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::Branch) {
                lines.extend(self.branch_lines(nid, indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::FunctionCall { .. }) {
                lines.extend(self.fn_call_lines(nid, indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::SamplerState { .. }) {
                continue;
            }
            if matches!(rn.kind, SgNodeKind::CustomExpr { .. }) {
                lines.extend(self.custom_lines(nid, indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::ScreenProbe { .. }) {
                lines.extend(self.screen_probe_lines(nid, indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::PlanarReflection) {
                lines.extend(self.planar_lines(nid, indent)?);
                continue;
            }
            self.push_value_lines(nid, indent, lines)?;
        }
        Ok(())
    }

    /// Готовность узла при эмиссии ветки owner. Источники вне ветки уже
    /// эмитены до `if`; источники внутри — ждут `done`. Чтение выхода самой
    /// ветки внутри её блока — цикл/утечка (честный Cycle).
    fn branch_arm_ready(
        &self,
        nid: u64,
        owner: u64,
        region: &BTreeSet<u64>,
        done: &BTreeSet<u64>,
    ) -> bool {
        let kind = &self.nodes[&nid].kind;
        let wait = |src: u64| -> bool {
            if src == owner {
                return false;
            }
            !region.contains(&src) || done.contains(&src)
        };
        if let SgNodeKind::RepeatCore {
            accs, breakable, ..
        } = kind
        {
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            for port in std::iter::once(0u32)
                .chain((0..n).map(|k| 1 + 2 * k))
                .chain(if *breakable { vec![1 + 2 * n] } else { vec![] })
            {
                if let Some(e) = self.incoming.get(&(nid, port)) {
                    if !wait(e.from_node) {
                        return false;
                    }
                }
            }
            // Источники тела вне региона цикла (в т.ч. exclusive-узлы
            // ветки) обязаны быть эмитены до for — иначе let тела
            // окажется вне скоупа.
            return self.loops[&nid]
                .external
                .iter()
                .all(|&d| d != owner && (!region.contains(&d) || done.contains(&d)));
        }
        if matches!(kind, SgNodeKind::Branch) {
            let info = &self.branches[&nid];
            return info.external.iter().all(|&d| wait(d));
        }
        kind.inputs()
            .iter()
            .enumerate()
            .all(|(p, _)| match self.incoming.get(&(nid, p as u32)) {
                Some(e) => wait(e.from_node),
                None => true,
            })
    }

    /// Валидация ветвления: типы + uniformity. naga 30 не проверяет
    /// uniformity фрагментных производных/неявных сэмплов, поэтому в ветке
    /// с неоднородным условием запрещены implicit-LOD sample, dpdx/dpdy/
    /// fwidth, барьеры compute и всё, что от них зависит в этой же области.
    /// Общие (поднятые до ветвления) сэмплы допустимы: они вычисляются в
    /// однородном control flow.
    fn validate_branches(&self) -> Result<(), SgError> {
        if self.branches.is_empty() {
            return Ok(());
        }
        let mut prov: HashMap<u64, bool> = HashMap::new();
        let mut visiting: BTreeSet<u64> = BTreeSet::new();
        for &bid in self.branches.keys() {
            let node = self.node(bid);
            let ins = node.kind.inputs();
            if node.kind.output_count() != 1 {
                return Err(SgError::BadBranch {
                    node: bid,
                    reason: "у ветвления ровно один выход".into(),
                });
            }
            let cond_ty = self.input_type(bid, 0, &ins[0]);
            if cond_ty != SgType::Bool {
                return Err(SgError::BadBranch {
                    node: bid,
                    reason: format!(
                        "условие «cond» должно быть скалярным bool, приходит {cond_ty}"
                    ),
                });
            }
            for (name, port) in [("then", 1usize), ("else", 2usize)] {
                let ty = self.input_type(bid, port as u32, &ins[port]);
                if ty.is_bool() || ty.width() == 0 {
                    return Err(SgError::BadBranch {
                        node: bid,
                        reason: format!(
                            "ветка «{name}» должна быть float-значением, приходит {ty} (bool/матрицы/handle в V1 не поддерживаются)"
                        ),
                    });
                }
            }
        }
        let mut branch_nonuniform: HashMap<u64, bool> = HashMap::new();
        let bids: Vec<u64> = self.branches.keys().copied().collect();
        for &bid in &bids {
            let nonuniform = self.branch_nonuniform(
                bid,
                &bids,
                &mut prov,
                &mut visiting,
                &mut branch_nonuniform,
            );
            let info = &self.branches[&bid];
            for region in [&info.then_region, &info.else_region] {
                let scope = self.scope_nodes(region);
                // Сайд-эффекты V1 не поддерживаются ни в одной ветке.
                for &nid in &scope {
                    if is_branch_side_effect(&self.node(nid).kind) {
                        return Err(SgError::BranchFlowForbidden {
                            node: nid,
                            branch_node: bid,
                            reason: "сайд-эффекты (discard/запись/атомик/барьер) внутри ветвления в V1 не поддерживаются".into(),
                        });
                    }
                }
                if !nonuniform {
                    continue;
                }
                // Тела .gsf не анализируются на uniformity в V1: вызов в
                // неоднородной ветке мог бы утащить implicit-сэмпл
                // (triplanar.gsf) мимо проверки — консервативно запрещаем.
                for &nid in &scope {
                    if matches!(self.node(nid).kind, SgNodeKind::FunctionCall { .. }) {
                        return Err(SgError::BranchFlowForbidden {
                            node: nid,
                            branch_node: bid,
                            reason: "вызов .gsf в ветке с неоднородным условием не проверяется на uniformity в V1 (используй ноду с явным LOD или вынеси вызов до ветвления)".into(),
                        });
                    }
                }
                // Taint: зависимость по данным внутри области от
                // недопустимого узла — тоже недопустима.
                let mut tainted: BTreeSet<u64> = BTreeSet::new();
                let mut queue: Vec<u64> = scope
                    .iter()
                    .copied()
                    .filter(|&nid| is_branch_flow_sensitive(&self.node(nid).kind))
                    .collect();
                for &nid in &scope {
                    if is_branch_flow_sensitive(&self.node(nid).kind) {
                        tainted.insert(nid);
                    }
                }
                while let Some(nid) = queue.pop() {
                    for &dep in self.dependents(nid) {
                        if scope.contains(&dep) && tainted.insert(dep) && !queue.contains(&dep) {
                            queue.push(dep);
                        }
                    }
                }
                for &nid in &scope {
                    if !tainted.contains(&nid) {
                        continue;
                    }
                    let kind = &self.node(nid).kind;
                    let reason = if is_branch_flow_sensitive(kind) {
                        if matches!(
                            kind,
                            SgNodeKind::Dpdx
                                | SgNodeKind::Dpdy
                                | SgNodeKind::Fwidth
                                | SgNodeKind::Ellipse
                                | SgNodeKind::RoundedRect
                                | SgNodeKind::Polygon
                        ) {
                            "неявная производная (dpdx/dpdy/fwidth: форма/антиалиасинг) в ветке с неоднородным условием".to_string()
                        } else if matches!(kind, SgNodeKind::TangentNormalToWorld) {
                            "значение зависит от varying'ов (нормаль TBN) в ветке с неоднородным условием".to_string()
                        } else if matches!(kind, SgNodeKind::WorkgroupBarrier) {
                            "барьер compute в ветке с неоднородным условием".to_string()
                        } else {
                            "неявный textureSample/Bias в ветке с неоднородным условием (используй явный LOD, Gradient или textureLoad)".to_string()
                        }
                    } else {
                        "значение зависит от производной/неявного сэмпла в ветке с неоднородным условием".to_string()
                    };
                    return Err(SgError::BranchFlowForbidden {
                        node: nid,
                        branch_node: bid,
                        reason,
                    });
                }
            }
        }
        Ok(())
    }

    /// Неоднородность ветки: неоднородное условие или вложенность в ветку
    /// с неоднородным условием.
    fn branch_nonuniform(
        &self,
        bid: u64,
        ids: &[u64],
        prov: &mut HashMap<u64, bool>,
        visiting: &mut BTreeSet<u64>,
        memo: &mut HashMap<u64, bool>,
    ) -> bool {
        if let Some(&v) = memo.get(&bid) {
            return v;
        }
        let cond_uniform = match self.incoming.get(&(bid, 0)) {
            Some(e) => self.provenance_uniform(e.from_node, prov, visiting),
            None => true,
        };
        let mut nonuniform = !cond_uniform;
        if !nonuniform {
            for &other in ids {
                if other == bid {
                    continue;
                }
                let info = &self.branches[&other];
                if info.then_region.contains(&bid)
                    || info.else_region.contains(&bid)
                    || self.scope_nodes(&info.then_region).contains(&bid)
                    || self.scope_nodes(&info.else_region).contains(&bid)
                {
                    if self.branch_nonuniform(other, ids, prov, visiting, memo) {
                        nonuniform = true;
                        break;
                    }
                }
            }
        }
        memo.insert(bid, nonuniform);
        nonuniform
    }

    /// Все узлы области вместе с внутренностями вложенных управляющих нод
    /// (тела циклов, ветки вложенных Branch).
    fn scope_nodes(&self, region: &BTreeSet<u64>) -> BTreeSet<u64> {
        let mut out: BTreeSet<u64> = region.clone();
        let mut stack: Vec<u64> = region.iter().copied().collect();
        while let Some(nid) = stack.pop() {
            if let Some(info) = self.loops.get(&nid) {
                for &n in &info.region {
                    if out.insert(n) {
                        stack.push(n);
                    }
                }
            }
            if let Some(info) = self.branches.get(&nid) {
                for n in info.then_region.iter().chain(info.else_region.iter()) {
                    if out.insert(*n) {
                        stack.push(*n);
                    }
                }
            }
        }
        out
    }

    /// Однородность значения узла (консервативно): uniform-параметры,
    /// константы, frame/object uniform и чистые операции — uniform;
    /// varyings, текстуры-сэмплы, экран, кастомный WGSL и неизвестные
    /// вызовы — nonuniform.
    fn provenance_uniform(
        &self,
        id: u64,
        memo: &mut HashMap<u64, bool>,
        visiting: &mut BTreeSet<u64>,
    ) -> bool {
        if let Some(&v) = memo.get(&id) {
            return v;
        }
        if !visiting.insert(id) {
            // Цикл (prev/index): считаем uniform — неоднородность даст
            // ветка/сэмпл в теле, если он есть.
            return true;
        }
        let kind = &self.node(id).kind;
        let uniform = if sg_inherently_nonuniform(kind) {
            false
        } else {
            let decls = kind.inputs();
            let mut ports: Vec<u32> = (0..decls.len() as u32).collect();
            match kind {
                SgNodeKind::StaticSwitch { name } => {
                    let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
                    ports = vec![if on { 0 } else { 1 }];
                }
                SgNodeKind::EnumSwitch { name, cases } => {
                    if cases.is_empty() {
                        ports.clear();
                    } else {
                        let v = self.statics.get(name).copied().unwrap_or(0.0);
                        ports = vec![(v as i64).clamp(0, cases.len() as i64 - 1) as u32];
                    }
                }
                _ => {}
            }
            let mut ok = ports
                .into_iter()
                .all(|p| match self.incoming.get(&(id, p)) {
                    Some(e) => self.edge_source_uniform(*e, memo, visiting),
                    // Неподключённый порт — его дефолт-выражение: `in.uv`/
                    // `geom_n`/`object.*` — varying (неоднородно), литерал/
                    // frame/params — uniform.
                    None => branch_default_uniform(&decls[p as usize].default),
                });
            if ok {
                for expr in self.nodes[&id].defaults.values() {
                    if !branch_default_uniform(expr) {
                        ok = false;
                    }
                    for dep in scan_sg_refs(expr) {
                        if self.nodes.contains_key(&dep)
                            && !self.provenance_uniform(dep, memo, visiting)
                        {
                            ok = false;
                        }
                    }
                }
            }
            ok
        };
        visiting.remove(&id);
        memo.insert(id, uniform);
        uniform
    }

    /// Однородность значения на ребре. Индекс цикла uniform, если uniform
    /// счётчик (итерация — целое по всем пикселям), независимо от тела.
    fn edge_source_uniform(
        &self,
        e: SgEdge,
        memo: &mut HashMap<u64, bool>,
        visiting: &mut BTreeSet<u64>,
    ) -> bool {
        if let SgNodeKind::RepeatCore { accs, .. } = &self.nodes[&e.from_node].kind {
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            if e.from_port == n {
                return match self.incoming.get(&(e.from_node, 0)) {
                    Some(ce) => self.provenance_uniform(ce.from_node, memo, visiting),
                    None => true,
                };
            }
        }
        self.provenance_uniform(e.from_node, memo, visiting)
    }

    fn loop_lines(&self, id: u64, indent: &str) -> Result<Vec<String>, SgError> {
        let body_indent = format!("{indent}    ");
        let info = &self.loops[&id];
        let node = self.node(id);
        let SgNodeKind::RepeatCore {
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

        // Локальный Кана по региону — прямой области видимости цикла
        // (plain-узлы + узлы вложенных циклов; тела вложенных циклов сюда
        // не входят — стоп-граница в build_topo, SG12-v2). Готовность —
        // region_node_ready: источник вне региона эмитится выше, источник —
        // сам цикл (его index/prev в скоупе) готов. Неполный Кана — честный
        // Cycle (источник count/init не поднят из региона, т.к. читает
        // index/prev — истинно циклический граф).
        let mut order: Vec<u64> = Vec::with_capacity(info.region.len());
        let mut done: BTreeSet<u64> = BTreeSet::new();
        let mut ready: BTreeSet<u64> = info
            .region
            .iter()
            .copied()
            .filter(|&nid| self.region_node_ready(nid, id, &done))
            .collect();
        while let Some(&nid) = ready.iter().next() {
            ready.remove(&nid);
            order.push(nid);
            done.insert(nid);
            for &d in info.region.iter() {
                if !done.contains(&d) && self.region_node_ready(d, id, &done) {
                    ready.insert(d);
                }
            }
        }
        if order.len() != info.region.len() {
            let stuck = info
                .region
                .iter()
                .find(|nid| !done.contains(*nid))
                .copied()
                .unwrap();
            return Err(SgError::Cycle { node: stuck });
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
            lines.push(format!("{indent}var {} = {};", acc(k), init_exprs[k]));
        }
        lines.push(format!(
            "{indent}for (var sg{id}_i = 0u; sg{id}_i < u32(max({count_expr}, 0.0)); sg{id}_i++) {{"
        ));
        // Feedback (SG25): значения начала итерации — до let'ов тела.
        for k in 0..n {
            if info.prev_used.contains(&(k as u32)) {
                lines.push(format!("{body_indent}let sg{id}_prev{k} = {};", acc(k)));
            }
        }
        for nid in &order {
            let rn = self.node(*nid);
            // Вложенный Loop (SG12-v2): много-стейтментная рекурсия глубже.
            if matches!(rn.kind, SgNodeKind::RepeatCore { .. }) {
                lines.extend(self.loop_lines(*nid, &body_indent)?);
                continue;
            }
            // Ветвление в теле цикла: var + if/else, как в emit_body.
            if matches!(rn.kind, SgNodeKind::Branch) {
                lines.extend(self.branch_lines(*nid, &body_indent)?);
                continue;
            }
            // FunctionCall (SG19) в теле цикла: многострочный вызов
            // (temp-структура при нескольких выходах), как у emit_body.
            if matches!(rn.kind, SgNodeKind::FunctionCall { .. }) {
                lines.extend(self.fn_call_lines(*nid, &body_indent)?);
                continue;
            }
            // Состояние сэмплера в теле цикла: как в emit_body — let
            // невозможен (sampler не value-тип), значение инлайнится.
            if matches!(rn.kind, SgNodeKind::SamplerState { .. }) {
                continue;
            }
            // Custom WGSL в теле цикла: стейтменты дословно, как у emit_body.
            if matches!(rn.kind, SgNodeKind::CustomExpr { .. }) {
                lines.extend(self.custom_lines(*nid, &body_indent)?);
                continue;
            }
            // Проба экрана и планарное отражение — много-стейтментные
            // (let uv/ok/color), как в emit_body: expression-путь дал бы
            // `let = ;`.
            if matches!(rn.kind, SgNodeKind::ScreenProbe { .. }) {
                lines.extend(self.screen_probe_lines(*nid, &body_indent)?);
                continue;
            }
            if matches!(rn.kind, SgNodeKind::PlanarReflection) {
                lines.extend(self.planar_lines(*nid, &body_indent)?);
                continue;
            }
            self.push_value_lines(*nid, &body_indent, &mut lines)?;
        }
        if let Some(cont) = &cont_expr {
            lines.push(format!("{body_indent}if (!({cont})) {{ break; }}"));
        }
        for k in 0..n {
            lines.push(format!(
                "{body_indent}{} = {};",
                acc(k),
                fold.expr(&acc(k), &body_exprs[k])
            ));
        }
        lines.push(format!("{indent}}}"));
        if n == 1 {
            lines.push(format!("{indent}let sg{id}_0 = {};", acc(0)));
        } else {
            for k in 0..n {
                lines.push(format!("{indent}let sg{id}_out{k} = {};", acc(k)));
            }
        }
        Ok(lines)
    }

    /// Готовность узла nid при эмиссии региона цикла owner. Источник вне
    /// региона owner готов (эмитится выше по блоку или до цикла), источник —
    /// сам owner (его index/prev уже в скоупе) готов. Узел-цикл: body-каналы
    /// и cont, замкнутые в его собственном регионе, игнорируются (эмитятся
    /// внутри его блока), count/init из региона owner ждут done, а из его
    /// СОБСТВЕННОГО региона — никогда не готовы (недоподъёмен: читает
    /// index/prev — истинно циклический граф, честный Cycle ловит Кана
    /// выше). Зеркалит deps_ready топ-уровня для вложенного контекста.
    fn region_node_ready(&self, nid: u64, owner: u64, done: &BTreeSet<u64>) -> bool {
        let kind = &self.nodes[&nid].kind;
        let owner_region = &self.loops[&owner].region;
        if let SgNodeKind::RepeatCore {
            accs, breakable, ..
        } = kind
        {
            let info = &self.loops[&nid];
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            // count (0) + init-каналы (1+2k).
            for port in std::iter::once(0u32).chain((0..n).map(|k| 1 + 2 * k)) {
                if let Some(e) = self.incoming.get(&(nid, port)) {
                    if e.from_node == owner {
                        continue;
                    }
                    // Источник в собственном регионе цикла-узла: его let
                    // эмитится внутри блока ПОСЛЕ строки var аккумулятора —
                    // var-строка его не видела бы. Не поднимается (страж
                    // гиста) — только честный Cycle.
                    if info.region.contains(&e.from_node) {
                        return false;
                    }
                    if owner_region.contains(&e.from_node) && !done.contains(&e.from_node) {
                        return false;
                    }
                }
            }
            if *breakable {
                if let Some(e) = self.incoming.get(&(nid, 1 + 2 * n)) {
                    let internal = e.from_node == nid || info.region.contains(&e.from_node);
                    if !internal
                        && e.from_node != owner
                        && owner_region.contains(&e.from_node)
                        && !done.contains(&e.from_node)
                    {
                        return false;
                    }
                }
            }
            return info
                .external
                .iter()
                .all(|d| *d == owner || !owner_region.contains(d) || done.contains(d));
        }
        if matches!(kind, SgNodeKind::Branch) {
            let info = &self.branches[&nid];
            return info
                .external
                .iter()
                .all(|d| *d == owner || !owner_region.contains(d) || done.contains(d));
        }
        kind.inputs()
            .iter()
            .enumerate()
            .all(|(p, _)| match self.incoming.get(&(nid, p as u32)) {
                Some(e) if e.from_node != owner && owner_region.contains(&e.from_node) => {
                    done.contains(&e.from_node)
                }
                _ => true,
            })
    }
}

/// Дефолт неподключённого порта: обращения к varying'ам/объектным
/// интерполяторам неоднородны по пикселю, литералы/frame/params — uniform.
fn branch_default_uniform(expr: &str) -> bool {
    let compact = expr.replace(' ', "");
    !(compact.contains("in.")
        || compact.contains("geom_")
        || compact.contains("object.")
        || compact.contains("vs_"))
}

/// Узел сам недопустим в неоднородной ветке: неявный sample/Bias,
/// производная или барьер compute (naga 30 uniformity не проверяет).
fn is_branch_flow_sensitive(kind: &SgNodeKind) -> bool {
    if matches!(
        kind,
        SgNodeKind::Spom | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::WorkgroupBarrier
            // Формы/антиалиасинг (SG45) считают fwidth внутри хелперов
            // (ellipse/rounded_rect/polygon) — неявная производная.
            | SgNodeKind::Ellipse
            | SgNodeKind::RoundedRect
            | SgNodeKind::Polygon
            // TangentNormalToWorld читает varying'и (geom_n/in.tangent) —
            // значение по пикселю; в неоднородной ветке не проверяется.
            | SgNodeKind::TangentNormalToWorld
    ) {
        return true;
    }
    let sampling = matches!(
        kind,
        SgNodeKind::SampleTexture { .. }
            | SgNodeKind::SampleTextureLayer { .. }
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. }
            | SgNodeKind::SampleNormal { .. }
            | SgNodeKind::NormalFromHeight { .. }
            | SgNodeKind::ParamTexture { .. }
            | SgNodeKind::TriplanarTexture { .. }
            | SgNodeKind::TriplanarBaked { .. }
            | SgNodeKind::SampleCubemap { .. }
            | SgNodeKind::BakedCubemap { .. }
    );
    sampling
        && matches!(
            kind.mip_mode(),
            crate::shader_graph::SgMipMode::Standard | crate::shader_graph::SgMipMode::Bias
        )
}

/// Сайд-эффекты/непроверяемый код: V1-ветвление их не поддерживает.
fn is_branch_side_effect(kind: &SgNodeKind) -> bool {
    matches!(
        kind,
        SgNodeKind::Discard
            | SgNodeKind::FreeStore { .. }
            | SgNodeKind::Atomic { .. }
            | SgNodeKind::WorkgroupBarrier
            | SgNodeKind::VaryingOut { .. }
            | SgNodeKind::CustomExpr { .. }
    )
}

/// Консервативный источник nonuniform-значений: varyings, текстуры-сэмплы,
/// экран, object-varying/кастомные буферы и неизвестный WGSL.
fn sg_inherently_nonuniform(kind: &SgNodeKind) -> bool {
    use SgNodeKind::*;
    matches!(
        kind,
        // Varyings и vertex-входы.
        Spom | Uv | WorldPos
            | Normal
            | LocalPosition
            | TangentWorld
            | VertexColor
            | ParticleColor
            | ParticleLifetime
            // Этап 6: flipbook/flow UV и TBN частицы читают varyings/таблицу
            // систем — значения по пикселю.
            | ParticleUv
            | ParticleFlow
            | ParticleWorldNormal
            | VertexPosition
            | VertexNormal
            | VertexTangent
            | VaryingIn { .. }
            // Нормаль из TBN вершинных тангентов (varying'и).
            | TangentNormalToWorld
            // Формы (SG45): fwidth/антиалиасинг по пикселю.
            | Ellipse
            | RoundedRect
            | Polygon
            // Экранная геометрия и пробы.
            | ScreenPosition
            | BlueNoiseScreen
            | BlueNoisePosition
            | DitherCoverage
            | ViewDirection
            | BitangentWorld
            | ScreenProbe { .. }
            | PlanarReflection
            | DepthFade
            // Текстуры/сэмплы (значение по пикселю).
            | SampleTexture { .. }
            | SampleTextureLayer { .. }
            | ConstantTexture { .. }
            | BakedTexture { .. }
            | TriplanarTexture { .. }
            | TriplanarBaked { .. }
            | SampleCubemap { .. }
            | BakedCubemap { .. }
            | SampleNormal { .. }
            | NormalFromHeight { .. }
            | ParamTexture { .. }
            | SampleObject
            | SceneColor
            | SceneDepth
            | SampleTextureLevel
            | TextureLoad
            | PixelCoord
            | DepthLoad
            | Gbuffer1Load
            | PyramidLoad
            | ChainLoad
            // Object-varying буферы кастомных параметров.
            | SurfaceParameters { .. }
            | MaterialParameters { .. }
            // Неизвестный/кастомный WGSL.
            | CustomExpr { .. }
            | FunctionCall { .. }
            | FunctionInput { .. }
            | FunctionOutput { .. }
            | FreeIn { .. }
            | FreeGlobal { .. }
            | FreeCall { .. }
            | FreeAccess { .. }
            | WorkgroupVar { .. }
            | Atomic { .. }
            // Экранные/световые чтения по пикселю.
            | SkyDir
            | LinearDepth
            | WorldFromDepth
            | ViewFromDepth
            | ProjectToUv
            | EdgeFade
            | ShadowAtten
            | ContactShadowAtten
            | RawShadowAtten
            | ShadowVariance
            | ShadowPenumbra
            | ShadowHitDistance
            | ShadowHistoryConfidence
            | SpotAtten
            | PointShadowAtten
            | SampleIrradiance
            | SampleReflectionProbe
            | SampleScreenGi
            | SampleDirectionalGi
            | GiDominantDirection
            | GiDirectionality
            | GiConfidence
            | SampleApvGi
            | SampleSsr
    )
}

/// Узел внутри области (прямо или во внутренностях вложенных управляющих
/// нод).
fn scope_contains(
    region: &BTreeSet<u64>,
    node: u64,
    loops: &BTreeMap<u64, LoopInfo>,
    raw: &BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)>,
) -> bool {
    region.contains(&node) || control_internals_contains(region, node, loops, raw, 0)
}

/// Протянуть external веток в объемлющие циклы и ветки (fixpoint): узел,
/// нужный ветке внутри цикла/ветки, но лежащий вне её блока, обязан быть
/// эмитен до управляющей ноды. Симметрично внешние узлы циклов внутри ветки
/// попадают в external ветки. Регионы не меняются — только ожидания Кана.
fn propagate_scope_externals(
    loops: &mut BTreeMap<u64, LoopInfo>,
    branches: &mut BTreeMap<u64, BranchInfo>,
) {
    let mut l = loops.clone();
    let mut b = branches.clone();
    let raw_of = |b: &BTreeMap<u64, BranchInfo>| -> BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)> {
        b.iter()
            .map(|(&id, info)| (id, (info.then_region.clone(), info.else_region.clone())))
            .collect()
    };
    for _ in 0..(l.len() + b.len() + 1) {
        let raw = raw_of(&b);
        let mut add_loops: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut add_branches: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        for (&lid, info) in &l {
            for (&bid, bi) in &b {
                if bid == lid || !scope_contains(&info.region, bid, &l, &raw) {
                    continue;
                }
                for &d in &bi.external {
                    if d != lid && !scope_contains(&info.region, d, &l, &raw) {
                        add_loops.entry(lid).or_default().insert(d);
                    }
                }
            }
        }
        for (&bid, bi) in &b {
            for (&lid, li) in &l {
                let in_arm = scope_contains(&bi.then_region, lid, &l, &raw)
                    || scope_contains(&bi.else_region, lid, &l, &raw);
                if !in_arm {
                    continue;
                }
                for &d in &li.external {
                    if d != bid
                        && !scope_contains(&bi.then_region, d, &l, &raw)
                        && !scope_contains(&bi.else_region, d, &l, &raw)
                    {
                        add_branches.entry(bid).or_default().insert(d);
                    }
                }
            }
        }
        let mut changed = false;
        for (lid, add) in add_loops {
            if let Some(info) = l.get_mut(&lid) {
                for d in add {
                    changed |= info.external.insert(d);
                }
            }
        }
        for (bid, add) in add_branches {
            if let Some(info) = b.get_mut(&bid) {
                for d in add {
                    changed |= info.external.insert(d);
                }
            }
        }
        if !changed {
            break;
        }
    }
    *loops = l;
    *branches = b;
}

// ─── Области ветвления Branch (if/else) ──────────────────────────────────

/// Источники, которые управляющая нода читает ДО своего блока (и которые
/// обязаны быть вычислены в объемлющем скоупе): у цикла — count/init/cont,
/// у ветвления — условие. Для обычной ноды — все входы.
fn branch_prelude_sources(
    nodes: &BTreeMap<u64, &SgNode>,
    incoming: &HashMap<(u64, u32), SgEdge>,
    id: u64,
) -> Vec<u64> {
    let kind = &nodes[&id].kind;
    let ports: Vec<u32> = match kind {
        SgNodeKind::RepeatCore {
            accs, breakable, ..
        } => {
            let n = (*accs).clamp(1, crate::shader_graph::MAX_LOOP_ACCS);
            std::iter::once(0u32)
                .chain((0..n).map(|k| 1 + 2 * k))
                .chain(if *breakable { vec![1 + 2 * n] } else { vec![] })
                .collect()
        }
        SgNodeKind::Branch => vec![0],
        _ => (0..kind.inputs().len() as u32).collect(),
    };
    let mut out: Vec<u64> = ports
        .into_iter()
        .filter_map(|p| incoming.get(&(id, p)).map(|e| e.from_node))
        .collect();
    // Переопределения дефолтов пинов (SG19c) — тоже зависимости скоупа.
    for expr in nodes[&id].defaults.values() {
        out.extend(
            scan_sg_refs(expr)
                .into_iter()
                .filter(|d| nodes.contains_key(d)),
        );
    }
    out
}

/// Ветка bid вложена в цикл lid: цикл эмитится снаружи ветвления, его
/// index/prev доступны в скоупе блока — повторно в область не входит.
fn loop_encloses(loops: &BTreeMap<u64, LoopInfo>, lid: u64, bid: u64) -> bool {
    loops
        .get(&lid)
        .is_some_and(|info| info.region.contains(&bid) || sg_in_scope(loops, lid, bid))
}

/// Замыкание предков ветки: plain-узлы + управляющие ноды с их
/// предпосылками; тела циклов и ветки вложенных Branch — собственные области.
fn branch_arm_closure(
    bid: u64,
    root: Option<u64>,
    nodes: &BTreeMap<u64, &SgNode>,
    incoming: &HashMap<(u64, u32), SgEdge>,
    reachable: &BTreeSet<u64>,
    loops: &BTreeMap<u64, LoopInfo>,
    enclosing_branches: &BTreeSet<u64>,
) -> BTreeSet<u64> {
    let mut region = BTreeSet::new();
    let Some(root) = root else {
        return region;
    };
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if id == bid || !reachable.contains(&id) || !nodes.contains_key(&id) {
            continue;
        }
        // Объемлющий цикл/ветвление эмитятся раньше — их выходы в скоупе.
        if matches!(nodes[&id].kind, SgNodeKind::RepeatCore { .. }) && loop_encloses(loops, id, bid)
        {
            continue;
        }
        if matches!(nodes[&id].kind, SgNodeKind::Branch) && enclosing_branches.contains(&id) {
            continue;
        }
        if !region.insert(id) {
            continue;
        }
        stack.extend(branch_prelude_sources(nodes, incoming, id));
    }
    region
}

/// Узел внутри внутренностей управляющей ноды control (тела цикла, веток
/// вложенного Branch) — рекурсивно. `raw` — области ДО поднятия внешних
/// потребителей (пере-приближение безопасно: не мешает поднятию, но
/// сохраняет узлы, читаемые вложенными блоками).
fn internals_contains(
    control: u64,
    node: u64,
    loops: &BTreeMap<u64, LoopInfo>,
    raw: &BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)>,
    depth: usize,
) -> bool {
    if depth > loops.len() + raw.len() + 8 {
        return false;
    }
    if let Some(info) = loops.get(&control) {
        if info.region.contains(&node) {
            return true;
        }
        return info
            .region
            .iter()
            .any(|&c| internals_contains(c, node, loops, raw, depth + 1));
    }
    if let Some((then, els)) = raw.get(&control) {
        for set in [then, els] {
            if set.contains(&node) {
                return true;
            }
            if set
                .iter()
                .any(|&c| internals_contains(c, node, loops, raw, depth + 1))
            {
                return true;
            }
        }
    }
    false
}

/// Узел внутри внутренностей ХОТЯ БЫ одной управляющей ноды из области.
fn control_internals_contains(
    region: &BTreeSet<u64>,
    node: u64,
    loops: &BTreeMap<u64, LoopInfo>,
    raw: &BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)>,
    depth: usize,
) -> bool {
    region
        .iter()
        .any(|&c| internals_contains(c, node, loops, raw, depth))
}

/// Кого ветка bid содержит (forward-достижимость от её входов then/else,
/// с остановкой на самой ветке): нужно, чтобы не принять объемлющий Branch
/// за вложенный и не эмитить его повторно внутри ветки.
fn enclosing_branch_map(
    branch_ids: &[u64],
    incoming: &HashMap<(u64, u32), SgEdge>,
    dependents: &HashMap<u64, Vec<u64>>,
) -> BTreeMap<u64, BTreeSet<u64>> {
    let mut out: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
    for &owner in branch_ids {
        let mut seen: BTreeSet<u64> = BTreeSet::new();
        let mut stack: Vec<u64> = [1u32, 2]
            .into_iter()
            .filter_map(|p| incoming.get(&(owner, p)).map(|e| e.from_node))
            .collect();
        while let Some(id) = stack.pop() {
            if id == owner || !seen.insert(id) {
                continue;
            }
            for &dep in dependents.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
                if dep != owner {
                    stack.push(dep);
                }
            }
        }
        for &bid in branch_ids {
            if bid != owner && seen.contains(&bid) {
                out.entry(bid).or_default().insert(owner);
            }
        }
    }
    out
}

/// Построить области Branch: условия и общие предки — до ветвления,
/// эксклюзивные предки — внутри своего блока. Узлы области с внешними
/// потребителями поднимаются (эмитятся до ветвления), чтобы не оставлять
/// `let` вне скоупа; настоящие утечки ловит вызывающий пост-проход.
fn build_branches(
    nodes: &BTreeMap<u64, &SgNode>,
    incoming: &HashMap<(u64, u32), SgEdge>,
    reachable: &BTreeSet<u64>,
    loops: &BTreeMap<u64, LoopInfo>,
    dependents: &HashMap<u64, Vec<u64>>,
) -> BTreeMap<u64, BranchInfo> {
    let branch_ids: Vec<u64> = reachable
        .iter()
        .copied()
        .filter(|&id| matches!(nodes[&id].kind, SgNodeKind::Branch))
        .collect();
    if branch_ids.is_empty() {
        return BTreeMap::new();
    }
    let mut enclosing = enclosing_branch_map(&branch_ids, incoming, dependents);
    // Транзитивное замыкание: B3 в ветке B2, B2 в ветке B1 — B3 обязан
    // вычесть и области B1 (иначе узел B1-ветки эмитится повторно).
    loop {
        let mut changed = false;
        for &bid in &branch_ids {
            let current: Vec<u64> = enclosing
                .get(&bid)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .collect();
            for c in current {
                if let Some(up) = enclosing.get(&c).cloned() {
                    for d in up {
                        if d != bid && enclosing.entry(bid).or_default().insert(d) {
                            changed = true;
                        }
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    let empty = BTreeSet::new();
    // 1) Сырые замыкания и кандидаты.
    let mut raw: BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)> = BTreeMap::new();
    for &bid in &branch_ids {
        let enc = enclosing.get(&bid).unwrap_or(&empty);
        let then = branch_arm_closure(
            bid,
            incoming.get(&(bid, 1)).map(|e| e.from_node),
            nodes,
            incoming,
            reachable,
            loops,
            enc,
        );
        let els = branch_arm_closure(
            bid,
            incoming.get(&(bid, 2)).map(|e| e.from_node),
            nodes,
            incoming,
            reachable,
            loops,
            enc,
        );
        let cond = branch_arm_closure(
            bid,
            incoming.get(&(bid, 0)).map(|e| e.from_node),
            nodes,
            incoming,
            reachable,
            loops,
            enc,
        );
        let shared: BTreeSet<u64> = then.intersection(&els).copied().collect();
        let then_c: BTreeSet<u64> = then
            .difference(&shared)
            .filter(|n| !cond.contains(n))
            .copied()
            .collect();
        let else_c: BTreeSet<u64> = els
            .difference(&shared)
            .filter(|n| !cond.contains(n))
            .copied()
            .collect();
        raw.insert(bid, (then_c, else_c));
    }
    // 2) Поднятие узлов с внешними потребителями (fixpoint — поднятый узел
    // делает внешним и своего предка).
    let hoist = |bid: u64, set: &mut BTreeSet<u64>| loop {
        let remove: Vec<u64> = set
            .iter()
            .copied()
            .filter(|&x| {
                dependents
                    .get(&x)
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                    .iter()
                    .any(|&d| {
                        d != bid
                            && d != x
                            && !set.contains(&d)
                            && !control_internals_contains(set, d, loops, &raw, 0)
                    })
            })
            .collect();
        if remove.is_empty() {
            return;
        }
        for x in remove {
            set.remove(&x);
        }
    };
    let mut final_sets: BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)> = BTreeMap::new();
    for &bid in &branch_ids {
        let (mut then, mut els) = raw[&bid].clone();
        hoist(bid, &mut then);
        hoist(bid, &mut els);
        final_sets.insert(bid, (then, els));
    }
    // 2a) Дедупликация с объемлющими областями: узел, уже эмитенный в
    // объемлющем цикле/ветвлении, внутри вложенной ветки не повторяется.
    let mut order: Vec<u64> = branch_ids.clone();
    order.sort_by_key(|b| enclosing.get(b).map_or(0, |s| s.len()));
    for &bid in &order {
        let (mut then, mut els) = final_sets.remove(&bid).expect("области ветки");
        if let Some(encs) = enclosing.get(&bid) {
            for c in encs {
                if let Some((ct, ce)) = final_sets.get(c) {
                    then.retain(|n| !ct.contains(n) && !ce.contains(n));
                    els.retain(|n| !ct.contains(n) && !ce.contains(n));
                }
            }
        }
        for (&lid, info) in loops.iter() {
            if loop_encloses(loops, lid, bid) {
                then.retain(|n| !info.region.contains(n));
                els.retain(|n| !info.region.contains(n));
            }
        }
        hoist(bid, &mut then);
        hoist(bid, &mut els);
        final_sets.insert(bid, (then, els));
    }
    // 3) Внешние зависимости: условие, корни веток вне областей, все
    // предпосылки узлов областей, не попавшие в область.
    let mut out: BTreeMap<u64, BranchInfo> = BTreeMap::new();
    for &bid in &branch_ids {
        let (then, els) = final_sets[&bid].clone();
        let mut external: BTreeSet<u64> = BTreeSet::new();
        for (port, region) in [(0u32, &then), (1u32, &then), (2u32, &els)] {
            if let Some(e) = incoming.get(&(bid, port)) {
                if e.from_node != bid && !region.contains(&e.from_node) {
                    external.insert(e.from_node);
                }
            }
        }
        for region in [&then, &els] {
            for &id in region {
                let mut deps = branch_prelude_sources(nodes, incoming, id);
                // Цикл внутри ветки: его тело и внешние зависимости читаются
                // внутри for-блока, но их источники вне области ветки
                // обязаны быть эмитены ДО if (порядок Кана).
                if matches!(nodes[&id].kind, SgNodeKind::RepeatCore { .. }) {
                    if let Some(info) = loops.get(&id) {
                        deps.extend(info.external.iter().copied());
                    }
                }
                for src in deps {
                    if src != bid
                        && !region.contains(&src)
                        && !els.contains(&src)
                        && !then.contains(&src)
                    {
                        external.insert(src);
                    }
                }
            }
        }
        out.insert(
            bid,
            BranchInfo {
                then_region: then,
                else_region: els,
                external,
            },
        );
    }
    // 3a) Внешние зависимости вложенных веток — тоже нужны до объемлющего
    // if (внутренний branch_lines ждёт их как уже эмитенные). Глубокие —
    // первыми.
    let mut depth_order: Vec<u64> = branch_ids.clone();
    depth_order.sort_by_key(|b| std::cmp::Reverse(enclosing.get(b).map_or(0, |s| s.len())));
    for &bid in &depth_order {
        let nested: Vec<u64> = {
            let info = &out[&bid];
            info.then_region
                .iter()
                .chain(info.else_region.iter())
                .copied()
                .filter(|n| out.get(n).is_some())
                .collect()
        };
        for c in nested {
            let ci = out[&c].clone();
            let info = out.get_mut(&bid).unwrap();
            for d in ci.external {
                if !info.then_region.contains(&d) && !info.else_region.contains(&d) {
                    info.external.insert(d);
                }
            }
        }
    }
    out
}

/// Цикл nested в области видимости цикла owner (SG12-v2): узел nested —
/// в регионе owner (прямая область) или в регионе цикла, вложенного в
/// owner (транзитивно). Узлы-циклы входят ровно в один регион (корни
/// родительской области), так что цепочка однозначна — но при вставке
/// предка через out-обход (графы с loop-out-leak, отклоняются пост-проходами
/// раньше эмиссии) цепочка может зациклиться: глубина ограничена числом
/// циклов, дальше — false.
fn sg_in_scope(loops: &BTreeMap<u64, LoopInfo>, owner: u64, nested: u64) -> bool {
    fn rec(loops: &BTreeMap<u64, LoopInfo>, owner: u64, nested: u64, depth: usize) -> bool {
        if depth > loops.len() {
            return false;
        }
        loops[&owner].region.contains(&nested)
            || loops.iter().any(|(&m, _)| {
                m != owner && loops[&owner].region.contains(&m) && rec(loops, m, nested, depth + 1)
            })
    }
    rec(loops, owner, nested, 0)
}

/// Узел nid строго внутри блока цикла lid: в его регионе (прямая область
/// видимости — plain-узлы и узлы вложенных циклов эмитятся внутри его
/// for-блока) или внутри блока любого цикла, вложенного в lid. Предки и
/// соседи по скоупу сюда не входят — их let'ы объявлены вне блока. Глубина
/// ограничена числом циклов (зацикливание членства — см. sg_in_scope).
fn sg_strict_inside(
    loops: &BTreeMap<u64, LoopInfo>,
    branches: &BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)>,
    lid: u64,
    nid: u64,
) -> bool {
    fn rec(
        loops: &BTreeMap<u64, LoopInfo>,
        branches: &BTreeMap<u64, (BTreeSet<u64>, BTreeSet<u64>)>,
        lid: u64,
        nid: u64,
        depth: usize,
    ) -> bool {
        if depth > loops.len() + branches.len() + 8 {
            return false;
        }
        loops[&lid].region.contains(&nid)
            || control_internals_contains(&loops[&lid].region, nid, loops, branches, 0)
            || loops.iter().any(|(&m, _)| {
                m != lid
                    && loops[&lid].region.contains(&m)
                    && rec(loops, branches, m, nid, depth + 1)
            })
    }
    rec(loops, branches, lid, nid, 0)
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

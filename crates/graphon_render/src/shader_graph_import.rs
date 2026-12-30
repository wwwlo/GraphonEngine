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
    SgParam, SgParamType, SgParamValue, SgSamplerHint, ShaderGraph, MAX_SG_PARAMS, SG_BEGIN,
    SG_END, SG_ENV_DECLS, SG_PLANAR_DECLS, SG_SHADOW_DECLS, SG_VERSION, SURFACE_EPILOGUE,
};

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum SgImportError {
    /// Файл не совпал ни с одним поддерживаемым шаблоном (чужой/рукописный .wgsl).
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
                "файл не порождён кодогеном шейдер-графов (не совпал ни с одним поддерживаемым шаблоном)"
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

mod handwritten;
mod legacy_params;
mod legacy_planar;
mod legacy_skin;
mod lex;
mod matchers;
mod parse;
/// Sidecar переопределённых дефолтов пинов: строки «// graphon-default:
/// id порт = выражение» вынимаются из блока до разбора (иначе парсер
/// споткнётся о комментарий) и применяются к нодам после него. Выражение
/// — дословный хвост строки (может содержать пробелы и «=»).
// === этап R4: механический вынос без изменения логики ===
mod template;
#[cfg(test)]
mod tests;

pub use handwritten::handwritten_to_graph;
pub(crate) use handwritten::*;
pub(crate) use lex::*;
pub(crate) use matchers::*;
pub use parse::shader_graph_layout;
pub(crate) use parse::*;
pub(crate) use template::extract_defaults_sidecar;
pub(crate) use template::*;

pub fn wgsl_to_graph(src: &str) -> Result<ShaderGraph, SgImportError> {
    wgsl_to_graph_full(src).map(|(g, _)| g)
}

/// То же с телами функций (SG19): (граф, .gsf-графы в порядке определений).
/// Пины FunctionCall при импорте: uid=0, path = «fn:имя» — прикладной слой
/// (крэйт app) резолвит по библиотеке или создаёт .gsf.
pub fn wgsl_to_graph_full(src: &str) -> Result<(ShaderGraph, Vec<ShaderGraph>), SgImportError> {
    let full = legacy_planar::upgrade(legacy_params::upgrade(src.replace("\r\n", "\n"))?);
    if let Some(tagged) = full.strip_prefix(shader_graph::SG_EXPORT_HEADER) {
        let mut yaml = String::new();
        for line in tagged.lines().map_while(|line| line.strip_prefix("//|")) {
            yaml.push_str(line);
            yaml.push('\n');
        }
        let error = |reason| SgImportError::Inconsistent { reason };
        let graphs: Vec<ShaderGraph> =
            serde_yaml_ng::from_str(&yaml).map_err(|e| error(e.to_string()))?;
        let mut graphs = graphs.into_iter();
        let root = graphs
            .next()
            .ok_or_else(|| error("нет корневого графа".into()))?;
        let functions: Vec<_> = graphs.collect();
        if root.version != SG_VERSION
            || functions.iter().any(|g| {
                g.kind != SgKind::Function
                    || g.version != SG_VERSION
                    || shader_graph::sanitize_fn_name(&g.name) != g.name
            })
        {
            return Err(error(
                "неподдерживаемая версия графа или сигнатура функции".into(),
            ));
        }
        let (template, _) = shader_graph::template_for(root.kind).map_err(error)?;
        // Compare in order, including all raw statements and the portable
        // identities of the function bodies. Never accept stale metadata.
        let generated = shader_graph::fragment_source_export(
            template,
            &root,
            &shader_graph::ExportFunctions(&functions),
        )
        .map_err(|e| error(e.to_string()))?;
        if generated.replace("\r\n", "\n") != full {
            return Err(error(
                "WGSL расходится с описанием экспортированного графа".into(),
            ));
        }
        return Ok((root, functions));
    }
    let full = legacy_skin::upgrade(full);
    // Старый экспорт встраивал фильтр CSM целиком. Обновляем только точный
    // шаблон движка, чтобы строгая проверка сохранила пользовательский код.
    const LEGACY_SHADOW: &str = include_str!("shader_graph_import/legacy_shadow_atten.wgsl");
    const SHADING_NORMAL_SHADOW: &str =
        include_str!("shader_graph_import/legacy_shadow_shading_normal.wgsl");
    let previous_shadow = [LEGACY_SHADOW.trim(), SHADING_NORMAL_SHADOW.trim()]
        .into_iter()
        .find(|header| full.contains(header));
    let full = match previous_shadow {
        Some(header) => full.replacen(header, SG_SHADOW_DECLS.trim(), 1),
        None => full,
    };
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
    // после него; блок одинаков в обеих vs-функциях). Класс на этом этапе ещё
    // неизвестен (его определяет strip_template ниже) — пробуем оба шаблона с
    // вершинными маркерами: surface (vs_mesh/vs_mesh_skinned) и glass
    // (vs_glass, SG52).
    let tpl_lf = shader_graph::MESH_WGSL.replace("\r\n", "\n");
    let glass_lf = shader_graph::GLASS_WGSL.replace("\r\n", "\n");
    let vblock = extract_vertex_block(&cut, &tpl_lf)
        .or_else(|| extract_vertex_block(&cut, &glass_lf))
        .filter(|s| !s.trim().is_empty());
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
    // Only the exact engine-generated receiver precedes the graph header.
    let block = block
        .strip_prefix(shader_graph::SG_SHADOW_RECEIVER_INIT)
        .unwrap_or(block);
    let (block, defaults_side) = extract_defaults_sidecar(block);
    let mut bp = BlockParse::new();
    bp.defaults_side = defaults_side;
    for c in &header_consts {
        bp.named_consts.insert(c.name.clone(), c.ty);
    }
    for d in &defs {
        bp.fn_defs.insert(d.name.clone(), d.clone());
    }
    // Debug capture calls are generated diagnostics, not graph edges.
    // The final regeneration comparison still checks them.
    let block = if kind == SgKind::Glass {
        block.lines()
            .filter(|line| !line.trim_start().starts_with("glass_probe_debug_capture(&sg_probe_debug,"))
            .collect::<Vec<_>>().join("\n")
    } else { block };
    let name = bp.parse_block(kind, &block)?;
    if let Some(vb) = &vblock {
        // Sidecar vertex-блока — в общую карту (пины VertexOutput и общие
        // с фрагментом ноды восстанавливаются дословно).
        let (vb, vside) = extract_defaults_sidecar(vb);
        for (k, v) in vside {
            bp.defaults_side.insert(k, v);
        }
        bp.parse_vertex_block(&vb, kind)?;
    }
    let mut g = bp.assemble(kind)?;
    if kind == SgKind::Glass {
        let mut p = shader_graph::SgProbe::default();
        let value = |name: &str| {
            full.lines().find_map(|line| {
                let (head, value) = line.trim().strip_suffix(';')?.split_once(" = ")?;
                (head.strip_prefix("const ")?.split_once(':')?.0 == name).then_some(value)
            })
        };
        if let Some(v) = value("SG_PROBE_STEPS").and_then(|v| v.trim_end_matches('u').parse().ok())
        {
            p.steps = v;
        }
        if let Some(v) = value("SG_PROBE_STEP0").and_then(|v| v.parse().ok()) {
            p.step0 = v;
        }
        if let Some(v) = value("SG_PROBE_MAX_T").and_then(|v| v.parse().ok()) {
            p.max_t = v;
        }
        if let Some(v) =
            value("SG_PROBE_REFINE_STEPS").and_then(|v| v.trim_end_matches('u').parse().ok())
        {
            p.refine_steps = v;
        }
        if let Some(v) = value("SG_PROBE_DEPTH_BIAS").and_then(|v| v.parse().ok()) {
            p.depth_bias = v;
        }
        let rgb = |name| -> Option<[f32; 3]> {
            let v = value(name)?.strip_prefix("vec3f(")?.strip_suffix(')')?;
            let v = v
                .split(',')
                .map(|x| x.trim().parse::<f32>())
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            v.try_into().ok()
        };
        if let Some(v) = rgb("SG_PROBE_REFLECTION_MISS") {
            p.reflection_miss_color = v;
        }
        if let Some(v) = rgb("SG_PROBE_REFRACTION_MISS") {
            p.refraction_miss_color = v;
        }
        if let Some(v) = value("SG_PROBE_REFLECTION_SKY").and_then(|v| v.parse().ok()) {
            p.reflection_miss_sky = v;
        }
        if let Some(v) = value("SG_PROBE_REFRACTION_SKY").and_then(|v| v.parse().ok()) {
            p.refraction_miss_sky = v;
        }
        if let Some(v) = value("SG_PROBE_DEBUG").and_then(|v| v.trim_end_matches('u').parse().ok()) {
            p.debug_view = shader_graph::SgProbeDebugView::from_code(v);
        }
        if p != shader_graph::SgProbe::default() {
            g.probe = Some(p);
        }
    }

    if !header_consts.is_empty() {
        g.consts = header_consts;
    }
    // Early screen-indirect export forces shading_model=1 regardless of
    // the author's pin. If the source had no parameter page, parsing that
    // generated literal must not manufacture a constant node/page.
    if kind == SgKind::Surface
        && !full.contains("var<uniform> sg_params: SgParams;")
        && shader_graph::graph_uses_screen_indirect(&g, &fns)
    {
        if let Some(output) = g
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
        {
            let port = output
                .kind
                .inputs()
                .iter()
                .position(|p| p.name == "custom_lighting")
                .unwrap() as u32;
            let output_id = output.id;
            let forced =
                g.edges
                    .iter()
                    .find(|e| e.to_node == output_id && e.to_port == port)
                    .map(|e| e.from_node)
                    .filter(|id| {
                        g.nodes.iter().any(|n| n.id == *id
                    && matches!(n.kind, SgNodeKind::ConstantScalar {value} if value == 1.0))
                    });
            if let Some(id) = forced {
                g.edges
                    .retain(|e| !(e.to_node == output_id && e.to_port == port));
                if !g.edges.iter().any(|e| e.from_node == id) {
                    g.nodes.retain(|n| n.id != id);
                }
            }
        }
    }
    verify(kind, &g, &full, &fns, previous_shadow.is_some())?;
    g.name = name;
    let fn_graphs = defs
        .iter()
        .map(|d| fn_body_to_graph(d, &BTreeMap::new(), &defs_map))
        .collect::<Result<Vec<_>, _>>()?;
    let g = crate::shader_graph::expand_repeat_cores(&g);
    let fn_graphs: Vec<ShaderGraph> = fn_graphs
        .iter()
        .map(crate::shader_graph::expand_repeat_cores)
        .collect();
    Ok((g, fn_graphs))
}

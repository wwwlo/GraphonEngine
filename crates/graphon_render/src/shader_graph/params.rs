use super::*;
use std::collections::BTreeMap;

/// Запекание текстур (SG7a): ноды `ConstantTexture { path }` переписываются
/// в `BakedTexture { layer }` — слой библиотеки текстур становится константой
/// WGSL (новых биндингов нет). Вызывается на клоне графа при сборке кадра
/// (`World::extract`) и при запросе превью; мировая копия остаётся сырой.
/// `resolve` — ключ → слой цветной библиотеки (None — нет в библиотеке:
/// слой [`MISSING_TEXTURE_LAYER`], маджента-шахматка).
/// `resolve_data` (SG46e) — то же для DATA-библиотеки: ConstantTexture с
/// ty=Normal запекается туда (выборка из material_data_tex, линейная).
/// `resolve_env` (SG26f) — то же для нод SampleCubemap → BakedCubemap
/// (слоёв массива sg_env_tex; None — чёрный слой 0).
/// Возвращает ненайденные пути (для warn вызывающего).
pub fn bake_textures(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
    resolve_data: &mut dyn FnMut(&str) -> Option<u32>,
    resolve_env: &mut dyn FnMut(&str) -> Option<u32>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for n in &mut graph.nodes {
        match &mut n.kind {
            SgNodeKind::ConstantTexture {
                path,
                clamp,
                mip,
                sampler,
                ty,
                space,
            } => {
                let clamp = *clamp;
                let mip = *mip;
                // Хинт сэмплинга (SG28b) тащится в запечённую ноду.
                let sampler = *sampler;
                // SG46e: Normal — слой из DATA-библиотеки (линейный массив
                // нормалей), Default — цветной sRGB-массив.
                let resolver: &mut dyn FnMut(&str) -> Option<u32> = if *ty == SgTexType::Normal {
                    resolve_data
                } else {
                    resolve
                };
                let ty = *ty;
                let space = *space;
                match resolver(path) {
                    Some(layer) => {
                        n.kind = SgNodeKind::BakedTexture {
                            layer,
                            clamp,
                            mip,
                            sampler,
                            ty,
                            space,
                        }
                    }
                    None => {
                        missing.push(path.clone());
                        n.kind = SgNodeKind::BakedTexture {
                            // Потерянная текстура — маджента-шахматка, не
                            // белый слой («потеряно» не должно выглядеть
                            // как «нет текстуры»).
                            layer: crate::textures::MISSING_TEXTURE_LAYER,
                            clamp,
                            mip,
                            sampler,
                            ty,
                            space,
                        };
                    }
                }
            }
            SgNodeKind::SampleCubemap { path } => match resolve_env(path) {
                Some(layer) => n.kind = SgNodeKind::BakedCubemap { layer },
                None => {
                    missing.push(path.clone());
                    n.kind = SgNodeKind::BakedCubemap { layer: 0 };
                }
            },
            // Трипланар (SG46): путь → слой; пустой путь не запекается —
            // эмиссия берёт альбедо-слой материала (object.info.w), как у
            // SampleTexture.
            SgNodeKind::TriplanarTexture {
                path,
                clamp,
                mip,
                sampler,
            } if !path.is_empty() => {
                let clamp = *clamp;
                let mip = *mip;
                let sampler = *sampler;
                match resolve(path) {
                    Some(layer) => {
                        n.kind = SgNodeKind::TriplanarBaked {
                            layer,
                            clamp,
                            mip,
                            sampler,
                        }
                    }
                    None => {
                        missing.push(path.clone());
                        n.kind = SgNodeKind::TriplanarBaked {
                            layer: crate::textures::MISSING_TEXTURE_LAYER,
                            clamp,
                            mip,
                            sampler,
                        }
                    }
                }
            }
            _ => {}
        }
    }
    missing
}

/// Bind authored Texture2D references to logical IDs, never physical slots.
pub fn bake_texture_assets(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str, SgTextureObj) -> Option<u32>,
) -> Vec<String> {
    bake_texture_refs(graph, &mut |path, role| {
        resolve(path, role).map(|id| (id, None))
    })
}

/// Capture both halves of runtime identity when baking the frame snapshot.
pub fn bake_texture_refs(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str, SgTextureObj) -> Option<(u32, Option<u64>)>,
) -> Vec<String> {
    bake_texture_refs_checked(graph, &mut |path, role, _| resolve(path, role))
}

pub fn bake_texture_refs_checked(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str, SgTextureObj, bool) -> Option<(u32, Option<u64>)>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for node in graph.nodes.iter_mut().chain(
        graph
            .subgraphs
            .iter_mut()
            .flat_map(|group| &mut group.nodes),
    ) {
        let (path, role, array) = match &node.kind {
            SgNodeKind::TextureAsset2D { path, role } => (path, *role, false),
            SgNodeKind::TextureArrayAsset { path, role } => (path, *role, true),
            _ => continue,
        };
        let (layer, generation) = resolve(path, role, array).unwrap_or_else(|| {
            missing.push(path.clone());
            (crate::textures::MISSING_TEXTURE_LAYER, None)
        });
        node.kind = if array {
            SgNodeKind::BakedTextureArrayAsset {
                layer,
                role,
                generation,
            }
        } else {
            SgNodeKind::BakedTextureAsset2D {
                layer,
                role,
                generation,
            }
        };
    }
    missing
}

/// Компонентов в строке страницы (vec4f) — f32 на канал.
const ROW_FLOATS: usize = 4;

/// Срез строки страницы: `row` компонент по [`ROW_FLOATS`] на строку.
fn page_row(page: &mut [f32; SG_PARAMS_PAGE_FLOATS], row: usize) -> &mut [f32] {
    let at = row * ROW_FLOATS;
    &mut page[at..at + ROW_FLOATS]
}

pub(super) fn typed_texture_parameters(
    graph: &ShaderGraph,
) -> std::collections::BTreeSet<(&str, bool)> {
    graph
        .nodes
        .iter()
        .chain(graph.subgraphs.iter().flat_map(|group| &group.nodes))
        .filter_map(|n| match &n.kind {
            SgNodeKind::ParamTexture { name, .. }
                if matches!(graph.kind, SgKind::Surface | SgKind::MaterialPass) =>
            {
                Some((name.as_str(), false))
            }
            SgNodeKind::TextureAssetParameter { name, .. } => Some((name.as_str(), false)),
            SgNodeKind::TextureArrayParameter { name } => Some((name.as_str(), true)),
            _ => None,
        })
        .collect()
}

/// Encode the same native descriptor identity in SG8 and packed storage rows.
/// Generation words are raw bits and must never be treated as numeric floats.
pub(super) fn write_texture_row(
    row: &mut [f32],
    name: &str,
    path: &str,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    texture_params: &std::collections::BTreeSet<(&str, bool)>,
    lookup: &mut dyn FnMut(u32, bool, bool) -> Option<u64>,
    capture_identity: bool,
    missing: &mut Vec<String>,
) {
    match resolve(path) {
        Some((layer, is_data)) => {
            row[0] = layer as f32;
            row[1] = if is_data { 1.0 } else { 0.0 };
            let mut typed = false;
            let mut expected = 0u64;
            let mut shape_tag = 0.375; // invalid/unresolved
            for (array, channel, ty) in [(false, 2, "Texture2D"), (true, 3, "Texture2DArray")] {
                if !texture_params.contains(&(name, array)) {
                    continue;
                }
                typed = true;
                if let Some(generation) = lookup(layer, is_data, array) {
                    expected = generation;
                    shape_tag = if array { 0.125 } else { 0.25 };
                } else {
                    row[channel] = 1.0;
                    missing.push(format!("{} (ожидался {ty})", path));
                }
            }
            if typed && capture_identity {
                // A fractional shape tag preserves the legacy (> .5) role test and
                // truncation to the integral role. .zw are raw generation bits.
                row[1] += shape_tag;
                row[2] = f32::from_bits(expected as u32);
                row[3] = f32::from_bits((expected >> 32) as u32);
            }
        }
        None => {
            missing.push(path.to_string());
            // Потерянная текстура — маджента-шахматка (слой 1),
            // не белый слой 0.
            row[0] = crate::textures::MISSING_TEXTURE_LAYER as f32;
            for (array, channel) in [(false, 2), (true, 3)] {
                if texture_params.contains(&(name, array)) {
                    row[channel] = 1.0;
                }
            }
        }
    }
}

/// Шаг 1 [`params_page`]: значения параметров (оверрайды `overrides`
/// поверх дефолтов) в строки 0..MAX_SG_PARAMS; трансформы текстурных
/// параметров — в строки SG_TEX_TRANSFORM_BASE..+i (по слоту). Возвращает
/// ненайденные текстурные пути. Слой текстуры в row.x — ВСЕГДА положительный;
/// row.y = 1.0 — карта в линейном data-массиве (`material_data_tex`),
/// 0.0 — в цветном sRGB (`material_tex`); массив выбирает кодоген
/// ParamTexture. Знак слоя (минус = data) пробовали 2026-10-26 —
/// отрицательные значения в странице ломали кадр (тени/маски гасли),
/// поэтому флаг ездит отдельным компонентом строки.
fn fill_param_rows(
    page: &mut [f32; SG_PARAMS_PAGE_FLOATS],
    params: &[SgParam],
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
    texture_params: &std::collections::BTreeSet<(&str, bool)>,
    lookup: &mut dyn FnMut(u32, bool, bool) -> Option<u64>,
    capture_identity: bool,
) -> Vec<String> {
    let mut missing = Vec::new();
    let mut row_i = 0usize;
    // Match Codegen::build_param_tables: statics are compiled literals,
    // never rows of the dynamic uniform page.
    for p in params.iter().filter(|p| !p.is_static) {
        let rows = p.count.unwrap_or(1) as usize;
        if row_i.saturating_add(rows) > MAX_SG_PARAMS {
            break;
        }
        // Массив (42f): count строк подряд — элементы из array_defaults
        // поверх оверрайдов-ключей «name[j]» (скаляры, формат .gsm/.gmat
        // не меняется). Слот = кумулятивная сумма строк предыдущих.
        if let Some(n) = p.count {
            for j in 0..n as usize {
                let key = format!("{}[{}]", p.name, j);
                let v = overrides
                    .get(&key)
                    .and_then(|v| match v {
                        SgParamValue::Scalar(x) => Some(*x),
                        _ => None,
                    })
                    .or_else(|| p.array_defaults.get(j).copied())
                    .unwrap_or(0.0);
                page_row(page, row_i + j)[0] = v;
            }
            row_i += n as usize;
            continue;
        }
        let v = overrides.get(&p.name).unwrap_or(&p.default);
        let row = page_row(page, row_i);
        match v {
            SgParamValue::Scalar(x) => row[0] = *x,
            // Целое/флаг едут в .x как f32 (чтение ParamInt — тот же слот).
            SgParamValue::Int(x) => row[0] = x.0 as f32,
            SgParamValue::Bool(b) => row[0] = if *b { 1.0 } else { 0.0 },
            SgParamValue::Vec2(c) => {
                row[0] = c[0];
                row[1] = c[1];
            }
            SgParamValue::Vec3(c) => {
                row[0] = c[0];
                row[1] = c[1];
                row[2] = c[2];
            }
            SgParamValue::Color(c) => row.copy_from_slice(c),
            SgParamValue::Texture(t) => {
                write_texture_row(
                    row,
                    &p.name,
                    &t.path,
                    resolve,
                    texture_params,
                    lookup,
                    capture_identity,
                    &mut missing,
                );
                // Трансформ UV (Tiling/Offset): строка трансформов по слоту
                // параметра — tiling в .xy, offset в .zw.
                let trow = page_row(page, crate::shader_graph::SG_TEX_TRANSFORM_BASE + row_i);
                trow[0] = t.tiling[0];
                trow[1] = t.tiling[1];
                trow[2] = t.offset[0];
                trow[3] = t.offset[1];
            }
        }
        row_i += 1;
    }
    missing
}

/// Шаг 2 [`params_page`]: константы графа (SG17a) — строки после параметров,
/// значения из самих нод.
fn fill_const_rows(
    page: &mut [f32; SG_PARAMS_PAGE_FLOATS],
    consts: &[(u64, &'static str, [f32; 4])],
) {
    for (i, (_, _, values)) in consts.iter().enumerate() {
        let row = (crate::shader_graph::SG_CONST_BASE + i) * ROW_FLOATS;
        page[row..row + ROW_FLOATS].copy_from_slice(values);
    }
}

/// Шаг 3 [`params_page`]: ключ значений страницы — FNV по битам f32;
/// группирует дро-слоты: графы с одинаковыми значениями → один draw.
fn page_key(page: &[f32; SG_PARAMS_PAGE_FLOATS]) -> u64 {
    let mut bytes = Vec::with_capacity(page.len() * 4);
    for f in page {
        bytes.extend_from_slice(&f.to_bits().to_le_bytes());
    }
    crate::hash::fnv1a(&bytes)
}

/// Страница параметров кадра (SG8): значения дефолтов (оверрайды `overrides`
/// поверх, SG9) по сортированной таблице — раскладка та же, что в кодогене.
/// Константы графа (SG17a) — строки после параметров. Текстурные пути
/// резолвятся в (слой, data-флаг) — `resolve`; нет в библиотеках — белый
/// слой 0, warn звонит вызывающий по списку ненайденных. Возвращает
/// (страница, ненайденные пути, ключ значений).
pub fn params_page(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    params_page_with_texture_shapes(graph, resolve, overrides, &mut |_, _| true)
}

pub fn params_page_with_texture_shapes(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
    is_texture_2d: &mut dyn FnMut(u32, bool) -> bool,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    params_page_with_texture_shapes_checked(graph, resolve, overrides, &mut |id, data, array| {
        !array && is_texture_2d(id, data)
    })
}

pub fn params_page_with_texture_shapes_checked(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
    shape_ok: &mut dyn FnMut(u32, bool, bool) -> bool,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    params_page_inner(
        graph,
        resolve,
        overrides,
        &mut |id, data, array| shape_ok(id, data, array).then_some(0),
        false,
    )
}

/// Snapshot a typed Blackboard resource identity. The shader must never
/// substitute a newly allocated asset that happens to reuse the same slot.
pub fn params_page_with_texture_identities(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
    lookup: &mut dyn FnMut(u32, bool, bool) -> Option<u64>,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    params_page_inner(graph, resolve, overrides, lookup, true)
}

fn params_page_inner(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    overrides: &BTreeMap<String, SgParamValue>,
    lookup: &mut dyn FnMut(u32, bool, bool) -> Option<u64>,
    capture_identity: bool,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    let mut g = graph.clone();
    g.canonicalize();
    let texture_params = typed_texture_parameters(graph);
    let mut page = [0.0f32; SG_PARAMS_PAGE_FLOATS];
    let missing = fill_param_rows(
        &mut page,
        &g.params,
        resolve,
        overrides,
        &texture_params,
        lookup,
        capture_identity,
    );
    let consts = graph.buffered_consts();
    fill_const_rows(&mut page, &consts);
    (page, missing, page_key(&page))
}

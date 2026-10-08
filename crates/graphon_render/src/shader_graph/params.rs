use super::*;
use std::collections::BTreeMap;

/// Запекание текстур (SG7a): ноды `ConstantTexture { path }` переписываются
/// в `BakedTexture { layer }` — слой библиотеки текстур становится константой
/// WGSL (новых биндингов нет). Вызывается на клоне графа при сборке кадра
/// (`World::extract`) и при запросе превью; мировая копия остаётся сырой.
/// `resolve` — ключ → слой (None — нет в библиотеке: слой 0, белый).
/// Возвращает ненайденные пути (для warn вызывающего).
pub fn bake_textures(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for n in &mut graph.nodes {
        if let SgNodeKind::ConstantTexture { path } = &mut n.kind {
            match resolve(path) {
                Some(layer) => n.kind = SgNodeKind::BakedTexture { layer },
                None => {
                    missing.push(path.clone());
                    n.kind = SgNodeKind::BakedTexture { layer: 0 };
                }
            }
        }
    }
    missing
}

/// Страница параметров кадра (SG8): значения дефолтов (оверрайды `overrides`
/// поверх, SG9) по сортированной таблице — раскладка та же, что в кодогене.
/// Константы графа (SG17a) — строки после параметров, значения берутся из
/// самих нод ([`ShaderGraph::buffered_consts`]). Текстурные пути резолвятся
/// в слои (`resolve`; нет в библиотеке — белый слой 0, warn звонит
/// вызывающий по списку ненайденных). Возвращает (страница, ненайденные
/// пути, ключ значений): ключ группирует дро-слоты — графы с одинаковыми
/// значениями → один draw.
pub fn params_page(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
    overrides: &BTreeMap<String, SgParamValue>,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    let mut g = graph.clone();
    g.canonicalize();
    let mut page = [0.0f32; SG_PARAMS_PAGE_FLOATS];
    let mut missing = Vec::new();
    for (i, p) in g.params.iter().take(MAX_SG_PARAMS).enumerate() {
        let v = overrides.get(&p.name).unwrap_or(&p.default);
        let row = &mut page[i * 4..i * 4 + 4];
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
            SgParamValue::Texture(path) => match resolve(path) {
                Some(layer) => row[0] = layer as f32,
                None => {
                    missing.push(path.clone());
                    row[0] = 0.0;
                }
            },
        }
    }
    for (i, (_, _, values)) in graph.buffered_consts().into_iter().enumerate() {
        let row = (MAX_SG_PARAMS + i) * 4;
        page[row..row + 4].copy_from_slice(&values);
    }
    let mut bytes = Vec::with_capacity(page.len() * 4);
    for f in &page {
        bytes.extend_from_slice(&f.to_bits().to_le_bytes());
    }
    (page, missing, crate::hash::fnv1a(&bytes))
}

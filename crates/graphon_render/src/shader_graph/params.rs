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

/// Компонентов в строке страницы (vec4f) — f32 на канал.
const ROW_FLOATS: usize = 4;

/// Срез строки страницы: `row` компонент по [`ROW_FLOATS`] на строку.
fn page_row(page: &mut [f32; SG_PARAMS_PAGE_FLOATS], row: usize) -> &mut [f32] {
    let at = row * ROW_FLOATS;
    &mut page[at..at + ROW_FLOATS]
}

/// Шаг 1 [`params_page`]: значения параметров (оверрайды `overrides`
/// поверх дефолтов) в строки 0..MAX_SG_PARAMS. Возвращает ненайденные
/// текстурные пути.
fn fill_param_rows(
    page: &mut [f32; SG_PARAMS_PAGE_FLOATS],
    params: &[SgParam],
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
    overrides: &BTreeMap<String, SgParamValue>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for (i, p) in params.iter().take(MAX_SG_PARAMS).enumerate() {
        let v = overrides.get(&p.name).unwrap_or(&p.default);
        let row = page_row(page, i);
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
    missing
}

/// Шаг 2 [`params_page`]: константы графа (SG17a) — строки после параметров,
/// значения из самих нод.
fn fill_const_rows(
    page: &mut [f32; SG_PARAMS_PAGE_FLOATS],
    consts: &[(u64, &'static str, [f32; 4])],
) {
    for (i, (_, _, values)) in consts.iter().enumerate() {
        let row = (MAX_SG_PARAMS + i) * ROW_FLOATS;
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
/// резолвятся в слои (`resolve`; нет в библиотеке — белый слой 0, warn
/// звонит вызывающий по списку ненайденных). Возвращает (страница,
/// ненайденные пути, ключ значений).
pub fn params_page(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
    overrides: &BTreeMap<String, SgParamValue>,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    let mut g = graph.clone();
    g.canonicalize();
    let mut page = [0.0f32; SG_PARAMS_PAGE_FLOATS];
    let missing = fill_param_rows(&mut page, &g.params, resolve, overrides);
    let consts = graph.buffered_consts();
    fill_const_rows(&mut page, &consts);
    (page, missing, page_key(&page))
}

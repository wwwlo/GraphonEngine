// Hashed Alpha Test, scaled-вариант (Wyman & McGuire, I3D'17) — порог среза
// альфы = пространственный хэш (детерминированный, стабильный между
// кадрами) вместо константы; TAA добирает остаточный шум. Координата —
// МИРОВАЯ (паттерн зафиксирован в мире; экранная поплыла бы из-за вшитого
// в матрицы TAA-джиттера, а unjitter во фрагменте недоступен; мировой домен
// же даёт бит-в-бит паритет силуэта вид↔тени — обе стороны считают этот
// модуль).
// Scaled: порог считается на ДВУХ соседних октавных масштабах сетки
// (2^k и 2^(k+1), k — непрерывный «мировой мип» из footprint фрагмента) и
// лерпуется; лерп сжимает равномерность распределения — параболический CDF
// возвращает порог к U[0,1]. Покрытие сохраняется на любой дистанции без
// mip-компенсации самой альфы (ср. базовый вариант статьи: фиксированная
// сетка 1/32 м + подъём порога ×4^mip).
//
// Модуль вынесен из common.wgsl отдельно: здесь только чистые функции без
// биндингов — безопасен для импорта в ЛЮБОЙ шейдер (common.wgsl не подходит
// теневым: его frame/post занимают g0b0/g0b5, у shadow.wgsl там свои слоты).

// Complementary dithering: the same 64x64 R8 rank tile is used by atlas,
// camera and ray queries. Channel offsets must be fixed across both phases.
// These functions have no bindings; callers can use a texture or packed ranks.
const DITHER_TILE_MASK: u32 = 63u;
const DITHER_ALPHA_CELLS_PER_METRE: f32 = 32.0;

fn dither_channel_offset(channel: u32) -> vec2u {
    return vec2u(channel * 17u, channel * 29u) & vec2u(DITHER_TILE_MASK);
}

fn dither_screen_cell(pixel: vec2i, channel: u32) -> vec2u {
    return (bitcast<vec2u>(pixel) + dither_channel_offset(channel)) & vec2u(DITHER_TILE_MASK);
}

// Works for both world and object space. Wrapping before conversion also
// handles negative coordinates. The Z slices are shifted, not independent
// 3D blue-noise volumes. A fixed scale gives raster and RT the same threshold.
fn dither_position_cell(position: vec3f, cells_per_unit: f32, channel: u32) -> vec2u {
    let grid = floor(position * cells_per_unit);
    let cell = vec3u(fract(grid / 64.0) * 64.0);
    return (cell.xy + vec2u(cell.z * 13u, cell.z * 23u)
        + dither_channel_offset(channel)) & vec2u(DITHER_TILE_MASK);
}

fn dither_complementary_threshold(rank: u32, phase: u32) -> f32 {
    let midpoint = (f32(rank & 255u) + 0.5) / 256.0;
    return select(midpoint, 1.0 - midpoint, (phase & 1u) != 0u);
}

fn dither_texture_threshold(tile: texture_2d<f32>, cell: vec2u, phase: u32) -> f32 {
    let rank = u32(round(textureLoad(tile, vec2i(cell), 0).r * 255.0));
    return dither_complementary_threshold(rank, phase);
}

// Interleaved gradient noise (Jimenez'14): пороговое поле со спектром,
// ближе к blue-noise, чем у белого PCG3D. Зерно мирового хэша СТАТИЧНО
// (паттерн прибит к миру), темпорально оно не усредняется — поэтому решает
// именно спектр: salt-and-pepper белого хэша «сыплется» вблизи, IGN при
// 1 пороге на целочисленный узел сетки (ровно наш режим) читается как
// тонкая стипль-картина при той же равномерности покрытия. Замена PCG 11-13
// по репро «зерно сидит статично и сыплется». Имя с префиксом: во
// fog_apply.wgsl живёт своя fn ign(vec3f) — коллизия имён при импорте.
fn alpha_ign(p: vec2f) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2f(0.06711056, 0.00583715))));
}

// Shared by depth, material and shadow passes. Screen-space ranks are identical
// for both meshes even when their vertices, UVs and world positions differ.
fn skin_lod_keep(code: f32, pixel: vec2f) -> bool {
    if (code >= 0.0) { return true; }
    let rank = alpha_ign(floor(pixel));
    if (code < -1.0) { return rank >= -code - 1.0; }
    return rank < -code;
}

fn hashed_alpha_hash(c: vec3f) -> f32 {
    // Целочисленные координаты ячейки → [0,1024): деление/умножение на
    // степень двойки и fract точны в f32 для любых целых c. БЕЗ wrap'а IGN
    // на больших мировых координатах (≥2^24, ulp ≥ 128) терял бы точность
    // внутреннего fract — пороговое поле деградировало бы в ступенчатую
    // константу и дальняя листва схлопывалась бы регионами. Период 1024
    // ячейки на дизер-пороге визуально не читается. Нечётные сдвиги по z
    // декоррелируют слои октавной сетки (коллизии x/y↔z безвредны —
    // равномерность покрытия от них не зависит).
    let q = fract(c / 1024.0) * 1024.0;
    return alpha_ign(vec2f(q.x + 57.0 * q.z, q.y + 113.0 * q.z));
}

// true = пиксель выжил (альфа выше порога хэша). world — позиция шейдинга;
// масштаб сетки выводится из footprint (dpdx/dpdy), mip-оценка call-site'ом
// не нужна.
fn hashed_alpha_keep(alpha: f32, world: vec3f) -> bool {
    // Footprint фрагмента в мировых единицах → непрерывный масштаб сетки
    // (мировой аналог уровня мипа).
    let max_deriv = max(length(dpdx(world)), length(dpdy(world)));
    let pix_scale = 1.0 / max(max_deriv, 1e-6);
    let log_scale = log2(pix_scale);
    // Пороги на двух соседних октавных масштабах сетки.
    let h_lo = hashed_alpha_hash(floor(exp2(floor(log_scale)) * world));
    let h_hi = hashed_alpha_hash(floor(exp2(ceil(log_scale)) * world));
    // Лерп порогов двух шкал + CDF: честная равномерность при любом t.
    let t = fract(log_scale);
    let x = (1.0 - t) * h_lo + t * h_hi;
    let a = min(t, 1.0 - t);
    let para = 2.0 * a * (1.0 - a);
    let cases = vec3f(
        (x * x) / para,
        (x - 0.5 * a) / (1.0 - a),
        1.0 - ((1.0 - x) * (1.0 - x)) / para,
    );
    // t = 0 (ровная степень двойки): параболические ветки — 0/0/inf, но
    // выбирается средняя ветка = x = h_lo.
    var threshold = select(
        cases.z,
        select(cases.y, cases.x, x < a),
        x < (1.0 - a),
    );
    threshold = clamp(threshold, 1.0e-6, 1.0);
    return alpha >= threshold;
}

// ── Alpha LOD floor: сэмпл альфы среза ─────────────────────────────────
// Минимальный LOD альфы hashed-среза: при магнификации (вблизи) поднимает
// LOD до пола — альфа мипа 0..1 усреднена, микродеталь альфы-маски не
// квантуется в статическое зерно (rgb-сэмпл резким остаётся — пол только
// у решения среза). При минимикации пол прозрачен: естественная мип-
// цепочка (= покрытие листвы на дистанции, Э3) не тронута. textureSampleBias
// тут бесполезен — bias не опускает LOD ниже 0, поэтому явный уровень.
// Дефолтные тела ВСЕХ пяти срезов (view: mesh.wgsl/mesh_forward.wgsl/
// mesh_forward_fill.wgsl; тени: shadow.wgsl/sg_shadow.wgsl) обязаны брать
// альфу среза через alpha_cut_lod при params6.y > 0.5 — иначе сглаживание
// альфы разойдётся между видом и тенью (силуэт тени против силуэта вида).
const ALPHA_CUT_MIP_FLOOR: f32 = 0.75;

fn alpha_cut_lod(uv: vec2f, texel: vec2f) -> f32 {
    let d = max(length(dpdx(uv) * texel), length(dpdy(uv) * texel));
    return max(log2(max(d, 1.0e-8)), ALPHA_CUT_MIP_FLOOR);
}

// Physical footprint of one logical material image. The low-tier indexed
// color/data pools have uniform layer size. The typed GPU descriptor backend
// specializes these calls for the selected image on capable adapters.
fn sg_material_dimensions(t: texture_2d_array<f32>, logical: i32, mip: u32) -> vec2u {
    return textureDimensions(t, mip);
}
fn sg_material_levels(t: texture_2d_array<f32>, logical: i32) -> u32 {
    return textureNumLevels(t);
}

// GRAPHON_NORMAL_DECODE_BEGIN
// Internal tangent-space normal contract: signed X = +T, signed Y = +B
// (OpenGL +Y), signed Z = +N. Normal data is linear, with no runtime Y flip.
fn graphon_tangent_unit(n: vec3f) -> vec3f {
    let len2 = dot(n, n);
    // The full 8-bit quantization cell around encoded 0.5 is indistinguishable
    // from a zero direction. Avoid diagonal normals or NaNs for invalid data.
    if ((bitcast<u32>(len2) & 0x7f800000u) == 0x7f800000u || len2 <= 0.00005) {
        return vec3f(0.0, 0.0, 1.0);
    }
    return n * inverseSqrt(len2);
}

fn graphon_tangent_decode(encoded: vec3f, bc5: bool) -> vec3f {
    var n = encoded * 2.0 - 1.0;
    if (bc5) {
        // BC5 has XY only. Reconstruct the positive hemisphere AFTER native
        // texture filtering; full RGB maps instead preserve authored signed Z.
        n.z = sqrt(max(0.0, 1.0 - dot(n.xy, n.xy)));
    }
    return graphon_tangent_unit(n);
}
// GRAPHON_NORMAL_DECODE_END

// Logical normal read on indexed-only adapters: the physical RGBA pool
// already contains a complete RGB normal (including CPU-expanded BC5).
// Native lowering specializes this semantic operation, not ordinary RG reads.
fn sg_material_normal(t: texture_2d_array<f32>, logical: i32, encoded: vec3f) -> vec3f {
    return graphon_tangent_decode(encoded, false);
}

// A slice is an index *within* one logical texture, not a material library ID.
// The native pass specializes this call to the role of the bound array.
// An indexed-only adapter cannot represent arbitrary scalar array data.
fn sg_material_sample_slice_level(t: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, slice: i32, lod: f32) -> vec4f {
    return vec4f(1.0, 0.0, 1.0, 1.0);
}

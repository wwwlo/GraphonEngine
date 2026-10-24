// Оверлей редактора (этап 3): контур выделенных объектов в стиле Unity —
// не хулл-оболочка, а поиск края маски. Шаг 1: выделенные инстансы
// заливаются в маску (R8) по готовой глубине сцены (загороженные части
// маски не дают — контур честно рвётся за геометрией). Шаг 2: fullscreen
// крест Робертса по маске (радиусы 1 и 2 → линия ~2 px) пишет оранжевый
// контур в `fogged` с мягкой альфой (вход TAA — край сглаживается).
// Постоянная толщина в пикселях на любой дистанции — главное отличие от
// прежнего инвертированного хулла с мировой шириной.
//
// Материалы инстанса НЕ трогаются — иначе каждая смена выделения
// сбрасывала бы PT/GI-накопление через прокси-материалы.
// shortcut: скин-меши и LOD>0 — в бинд-позе LOD0 (скин-буфер не биндится),
// как и у прежнего хулла; до скелетного контура.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-список) в layout есть, шейдеру не нужен: дро идёт напрямую
// на выбранный инстанс (first_instance = индекс выделения).

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
};

// common.wgsl уже определяет VsOut — имена свои (урок glass.wgsl).
struct MaskVsOut {
    @builtin(position) pos: vec4f,
};

@vertex
fn vs_selection_mask(in: VsIn, @builtin(instance_index) ii: u32) -> MaskVsOut {
    let object = instances[ii];
    let clip = frame.view_proj * object.model * vec4f(in.pos, 1.0);
    var out: MaskVsOut;
    // Та же глубина, что у меша, но другая цепочка умножений: ulp-разница
    // проигрывает LessEqual — тянем к камере (приём surface_flash).
    out.pos = vec4f(clip.xy, clip.z - clip.w * 1e-4, clip.w);
    return out;
}

@fragment
fn fs_selection_mask() -> @location(0) vec4f {
    return vec4f(1.0, 0.0, 0.0, 1.0);
}

// --- Шаг 2: контур маски -----------------------------------------------
@group(0) @binding(0) var mask_tex: texture_2d<f32>;

/// Линейный HDR-цвет: ярче 1.0, чтобы читаться после ACES на светлом фоне
/// (оранжевый выделения Unity).
const OUTLINE_COLOR = vec3f(1.0, 0.55, 0.10);
const OUTLINE_BRIGHT = 2.5;

fn mask_px(p: vec2i) -> f32 {
    return textureLoad(mask_tex, p, 0).r;
}

/// Крест Робертса со сдвигом r: |a−b| + |c−d| по диагоналям, 0 внутри
/// равномерной области, до 2 на краю маски.
fn cross_at(px: vec2i, r: i32) -> f32 {
    let a = mask_px(px);
    let b = mask_px(px + vec2i(r, r));
    let c = mask_px(px + vec2i(r, 0));
    let d = mask_px(px + vec2i(0, r));
    return abs(a - b) + abs(c - d);
}

@fragment
fn fs_outline_edge(in: VsOut) -> @location(0) vec4f {
    let dims = textureDimensions(mask_tex);
    let px = vec2i(in.uv * vec2f(dims));
    let g = max(cross_at(px, 1), cross_at(px, 2));
    // Мягкая альфа края: ALPHA_BLEND даёт сглаженный контур без отдельного
    // blur-прохода; a=0 вне края — пиксель не меняет кадр.
    let a = smoothstep(0.3, 0.9, g);
    return vec4f(OUTLINE_COLOR * OUTLINE_BRIGHT, a);
}

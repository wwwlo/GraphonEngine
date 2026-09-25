// Оверлей редактора (этап 3): подсветка выделенного объекта инвертированным
// хуллом — вершины растягиваются вдоль нормалей в мировых единицах, передние
// грани уходят под резак (cull Front), остаются задние = силуэт вокруг
// объекта. Глубина read-only: хулл честно перекрывается сценой (объект за
// стеной не подсвечивается). Материалы инстанса НЕ трогаются — иначе каждая
// смена выделения сбрасывала бы PT/GI-накопление через прокси-материалы.
//
// Ограничение: у одно-sided плоскости (земля) силуэта нет — расширенный хулл
// плоский и целиком попадает под резак; кубы/сферы подсвечиваются штатно.

#import "common.wgsl"
#import "objects.wgsl"

@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-список) в layout есть, шейдеру не нужен: дро идёт напрямую
// на выбранный инстанс (first_instance = индекс выделения).

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
};

// common.wgsl уже определяет VsOut — имя своё (урок glass.wgsl).
struct OutlineVsOut {
    @builtin(position) pos: vec4f,
};

/// Ширина силуэта в мировых единицах (не зависит от масштаба объекта).
const OUTLINE_WIDTH = 0.045;
/// Линейный HDR-цвет: ярче 1.0, чтобы читаться после ACES на светлом фоне.
const OUTLINE_COLOR = vec3f(1.0, 0.55, 0.10);
const OUTLINE_BRIGHT = 2.5;

@vertex
fn vs_outline(in: VsIn, @builtin(instance_index) ii: u32) -> OutlineVsOut {
    let object = instances[ii];
    let world = (object.model * vec4f(in.pos, 1.0)).xyz;
    // normal_mat (inverse-transpose) — корректное направление при
    // неравномерном масштабе; normalize гасит длину.
    let n = normalize((object.normal_mat * vec4f(in.normal, 0.0)).xyz);
    var out: OutlineVsOut;
    out.pos = frame.view_proj * vec4f(world + n * OUTLINE_WIDTH, 1.0);
    return out;
}

@fragment
fn fs_outline() -> @location(0) vec4f {
    return vec4f(OUTLINE_COLOR * OUTLINE_BRIGHT, 1.0);
}

// Оверлей редактора (этап 24a): сетка земли. Линии — CPU-построенный
// line-list в мировых координатах (passes/grid.rs строит кадр), глубина
// read-only: сетка честно прячется за геометрией. Стоит ДО editor_outline
// — силуэт выделения поверх; до TAA — края линий сглаживаются ею.

#import "common.wgsl"

struct VsIn {
    @location(0) pos: vec3f,
    @location(1) color: vec3f,
};

// common.wgsl уже определяет VsOut — имя своё (урок glass.wgsl).
struct GridVsOut {
    @builtin(position) pos: vec4f,
    @location(0) color: vec3f,
};

@vertex
fn vs_grid(in: VsIn) -> GridVsOut {
    var out: GridVsOut;
    out.pos = frame.view_proj * vec4f(in.pos, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_grid(in: GridVsOut) -> @location(0) vec4f {
    // HDR-цвета из passes/grid.rs: ярче 1.0 читается после ACES на
    // солнечном полу, приглушённые остаются фоновыми.
    return vec4f(in.color, 0.9);
}

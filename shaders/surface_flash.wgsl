// Вспышка полигонов поверхности (клик в «Поверхностях» инспектора):
// CPU-треугольники LOD0 поверхности в локальных координатах меша,
// поднимаются матрицей объекта из uniform кадра. Аддитив в fogged (как
// свет в LightBuffer): вспышка видна на любом альбедо. Глубина
// read-only + bias — совпадает с поверхностью меша без z-fight. До TAA
// и editor_outline — сглаживается ею же, поверх вспышки.

#import "common.wgsl"

struct Flash {
    model: mat4x4f,
    // rgb — линейный HDR-цвет, a — интенсивность (затухание 2 с).
    color: vec4f,
};

@group(1) @binding(0) var<uniform> flash: Flash;

struct VsIn {
    @location(0) pos: vec3f,
};

// common.wgsl уже определяет VsOut — имя своё (урок glass.wgsl).
struct FlashVsOut {
    @builtin(position) pos: vec4f,
};

@vertex
fn vs_surface_flash(in: VsIn) -> FlashVsOut {
    var out: FlashVsOut;
    out.pos = frame.view_proj * flash.model * vec4f(in.pos, 1.0);
    // Вершины вспышки — те же позиции меша, но другая цепочка умножений:
    // ulp-разница глубины спорит с поверхностью (LessEqual местами
    // проигрывает). Тянем к камере в клип-пространстве: WebGPU NDC z∈[0,1],
    // −w·ε ≈ δ от дальности (для float-глубины rasterizer-bias работает в
    // сырых единицах и не годится).
    out.pos.z -= out.pos.w * 1e-4;
    return out;
}

@fragment
fn fs_surface_flash(in: FlashVsOut) -> @location(0) vec4f {
    // Альфу не трогаем (бленд One/One только по rgb): TAA-веса кадра
    // остаются честными.
    return vec4f(flash.color.rgb * flash.color.a, 0.0);
}

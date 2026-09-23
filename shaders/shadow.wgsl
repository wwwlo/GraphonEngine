// Depth-only проход каскадных теней.
// Атлас 4096² = 2×2 тайла по 2048; вьюпорт задаёт стадия shadow_csm.
// GPU-driven (фаза 5): тени рисуют ВСЕ инстансы (identity-список — сам
// instance_index); куллинг против фрустума камеры некорректен для кастеров
// за кадром.
// Фильтр меша (binding 1): иначе каждый меш рисовался с матрицей КАЖДОГО
// инстанса — земля (масштаб 24) на сфер/куб-меше превращалась в невидимую
// «линзу»-блокер высотой ~0.5 над всей сценой: тени плыли и пропадали
// при движении камеры.

#import "objects.wgsl"

@group(0) @binding(0) var<uniform> cascade_vp: mat4x4f;
@group(0) @binding(1) var<uniform> mesh_sel: u32;
@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-буфер) в лейауте группы есть, но depth-only шейдеру не нужен.

@vertex
fn vs_shadow(
    @location(0) pos: vec3f,
    @builtin(instance_index) ii: u32,
) -> @builtin(position) vec4f {
    // Инстанс другого меша → вершины за клипом, треугольник вырождается.
    if (u32(instances[ii].info.x) != mesh_sel) {
        return vec4f(0.0, 0.0, 2.0, 1.0);
    }
    return cascade_vp * instances[ii].model * vec4f(pos, 1.0);
}

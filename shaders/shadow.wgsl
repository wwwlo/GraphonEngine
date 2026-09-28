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
// Палитра скиннинга (этап 13c): статичный vs_shadow её не объявляет.
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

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

// Скин-вариант (этап 13c): JOINTS/WEIGHTS второй записью, та же фильтрация
// по мешу.
@vertex
fn vs_shadow_skinned(
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(3) joints: vec4u,
    @location(4) weights: vec4f,
    @builtin(instance_index) ii: u32,
) -> @builtin(position) vec4f {
    if (u32(instances[ii].info.x) != mesh_sel) {
        return vec4f(0.0, 0.0, 2.0, 1.0);
    }
    let object = instances[ii];
    let base = u32(object.info.y);
    let skin = skin_mats[base + joints.x] * weights.x
             + skin_mats[base + joints.y] * weights.y
             + skin_mats[base + joints.z] * weights.z
             + skin_mats[base + joints.w] * weights.w;
    return cascade_vp * object.model * (skin * vec4f(pos, 1.0));
}

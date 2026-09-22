// Depth-only проход каскадных теней.
// Атлас 2048² = 2×2 тайла по 1024; вьюпорт задаёт стадия shadow_csm.
// GPU-driven (фаза 5): тени рисуют ВСЕ инстансы (identity-список — сам
// instance_index); куллинг против фрустума камеры некорректен для кастеров
// за кадром.

struct Object {
    model: mat4x4f,
    normal_mat: mat4x4f,
    prev_model: mat4x4f,
    albedo: vec4f,
    params: vec4f,
    bounds: vec4f,
    info: vec4f,
}

@group(0) @binding(0) var<uniform> cascade_vp: mat4x4f;
@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-буфер) в лейауте группы есть, но depth-only шейдеру не нужен.

@vertex
fn vs_shadow(
    @location(0) pos: vec3f,
    @builtin(instance_index) ii: u32,
) -> @builtin(position) vec4f {
    return cascade_vp * instances[ii].model * vec4f(pos, 1.0);
}

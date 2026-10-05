// Depth-only проход теневых объёмов: каскады CSM (этапы 5b/38c), с 38d ещё
// грани точечных источников в своём атласе. Атлас 4096² = 2×2 тайла по
// 2048; вьюпорт задаёт стадия shadow_csm / point_shadow.
// GPU-driven (38c): инстанс берётся КОСВЕННО из per-(объём, меш) списка
// кастеров (binding 2, динамический offset) — cs_shadow_cull отобрал их по
// фрустуму объёма и флагу cast_shadows (38a). До 38c тени рисовали ВСЕ
// инстансы identity-списком: куллинг против фрустума камеры некорректен для
// кастеров за кадром, поэтому спискам нужен именно объём тени.
// Фильтр меша (binding 1) оставлен страховкой: при корректных списках все
// инстансы уже своего меша.
// История «линз» (земля-масштаб-24 на сфер-меше) — причина и фильтра, и
// per-меш списков.

#import "objects.wgsl"

@group(0) @binding(0) var<uniform> cascade_vp: mat4x4f;
@group(0) @binding(1) var<uniform> mesh_sel: u32;
@group(0) @binding(2) var<storage, read> shadow_list: array<u32>;
@group(1) @binding(0) var<storage, read> instances: array<Object>;
// binding 1 (cull-буфер) в лейауте группы есть, но depth-only шейдеру не нужен.
// Палитра скиннинга (этап 13c): статичный vs_shadow её не объявляет.
@group(1) @binding(2) var<storage, read> skin_mats: array<mat4x4f>;

@vertex
fn vs_shadow(
    @location(0) pos: vec3f,
    @builtin(instance_index) raw: u32,
) -> @builtin(position) vec4f {
    // Косвенная выборка: raw — позиция в списке кастеров (объём, меш).
    let ii = shadow_list[raw];
    // Страховка (списки уже per-меш): инстанс другого меша → вершины за
    // клипом, треугольник вырождается.
    if (u32(instances[ii].info.x) != mesh_sel) {
        return vec4f(0.0, 0.0, 2.0, 1.0);
    }
    return cascade_vp * instances[ii].model * vec4f(pos, 1.0);
}

// Скин-вариант (этап 13c): JOINTS/WEIGHTS второй записью, та же косвенная
// выборка и фильтрация.
@vertex
fn vs_shadow_skinned(
    @location(0) pos: vec3f,
    @location(1) normal: vec3f,
    @location(2) uv: vec2f,
    @location(4) joints: vec4u,
    @location(5) weights: vec4f,
    @builtin(instance_index) raw: u32,
) -> @builtin(position) vec4f {
    let ii = shadow_list[raw];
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

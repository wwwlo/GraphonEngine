// Depth-only проход каскадных теней.
// Атлас 2048² = 2×2 тайла по 1024; вьюпорт задаёт стадия shadow_csm.

struct Object {
    model: mat4x4f,
    normal_mat: mat4x4f,
    albedo: vec4f,
    params: vec4f,
}

@group(0) @binding(0) var<uniform> cascade_vp: mat4x4f;
@group(1) @binding(0) var<uniform> object: Object;

@vertex
fn vs_shadow(
    @location(0) pos: vec3f,
) -> @builtin(position) vec4f {
    return cascade_vp * object.model * vec4f(pos, 1.0);
}

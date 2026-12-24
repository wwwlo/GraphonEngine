// Logical material ID, role, generation low/high. Naga routes these calls
// to the device-specific implementation when descriptor tables are bound.
// The unlowered authoring host has no table and must fail closed.
alias SgTexture2DRef = vec4u;
fn sg_resource_valid_2d(h: SgTexture2DRef) -> bool { return false; }
fn sg_resource_ref_2d(id: u32, role: u32) -> SgTexture2DRef { return vec4u(0); }
fn sg_resource_sample_level(h: SgTexture2DRef, s: sampler, uv: vec2f, lod: f32) -> vec4f {
    return vec4f(1, 0, 1, 1);
}
fn sg_resource_sample_grad(h: SgTexture2DRef, s: sampler, uv: vec2f, dx: vec2f, dy: vec2f) -> vec4f {
    return vec4f(1, 0, 1, 1);
}

fn sg_resource_array_level(h: SgTexture2DRef, s: sampler, uv: vec2f, index: i32, lod: f32) -> vec4f {
    return vec4f(1, 0, 1, 1);
}
fn sg_resource_array_grad(h: SgTexture2DRef, s: sampler, uv: vec2f, index: i32, dx: vec2f, dy: vec2f) -> vec4f {
    return vec4f(1, 0, 1, 1);
}
fn sg_resource_projection(x: vec4f, y: vec4f, z: vec4f, normal: vec3f, sharp: f32) -> vec4f {
    let weights = pow(abs(normal), vec3f(sharp));
    return (x * weights.x + y * weights.y + z * weights.z) / max(dot(weights, vec3f(1)), 1e-8);
}
// T points along increasing U, B along increasing V (UV0, including image
// row direction). For h(U,V), the outward +Y-basis normal is (-dh/du,
// -dh/dv,+1). This is already OpenGL signed tangent space.
// v_minus/v_plus refer to UV coordinates, not screen/world up/down.
fn sg_resource_height_normal(left: f32, right: f32, v_minus: f32, v_plus: f32, step: f32, strength: f32) -> vec3f {
    let scale = strength / (2.0 * max(step, 1e-5));
    return normalize(vec3f((left-right)*scale, (v_minus-v_plus)*scale, 1));
}

// Legacy pages have exact 0/1 roles and .zw validity flags. Production
// snapshots set the fractional role tag and capture the full generation.
fn sg_resource_parameter(row: vec4f, array_view: bool) -> SgTexture2DRef {
    let role = u32(row.y);
    let tag = fract(row.y);
    if tag != 0.0 {
        let shape_ok = tag == select(0.25, 0.125, array_view);
        return select(vec4u(0), vec4u(u32(row.x), role, bitcast<vec2u>(row.zw)), shape_ok);
    }
    let invalid = select(row.z,row.w,array_view) > 0.5;
    return select(sg_resource_ref_2d(u32(row.x), role), vec4u(0), invalid);
}

fn sg_resource_array_index(value: f32) -> i32 {
    // Reject invalid/negative inputs; do not let an integer conversion reinterpret
    // a negative fraction or NaN as the first slice.
    return select(-1, i32(floor(value)), value >= 0.0 && value < 2147483648.0);
}

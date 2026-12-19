enable wgpu_binding_array;

// Optional native GPU texture descriptor interface.
// BGL: native color records b0, native color view array b1,
// native data records b2, native data view array b3,
// slot zero belongs to the indexed physical pool, material sampler b6.
// The header record at index 0 stores the live logical texture count.

struct GpuTextureDescriptor {
    slot_plus_one: u32,
    layer: u32,
    format: u32,
    mips: u32,
};

@group(0) @binding(0) var<storage, read> native_color_desc: array<GpuTextureDescriptor>;
@group(0) @binding(1) var native_color_views: binding_array<texture_2d_array<f32>>;
@group(0) @binding(2) var<storage, read> native_data_desc: array<GpuTextureDescriptor>;
@group(0) @binding(3) var native_data_views: binding_array<texture_2d_array<f32>>;
@group(0) @binding(6) var native_material_sampler: sampler;

// Invalid logical IDs sample the engine's missing-texture layer (1), rather
// than clamping to an unrelated last live texture. Count zero is handled by
// callers before using this helper.
fn native_checked_id(logical: u32, count: u32) -> u32 {
    return select(logical, min(count - 1u, 1u), logical >= count);
}

// Works in fragment and compute. Always bounds-checks logical indices using
// the live count header to prevent retired IDs from reading old pool slots.
fn native_material_sample_level(role: u32, logical: u32, uv: vec2f, lod: f32) -> vec4f {
    if role == 0u {
        let count = native_color_desc[0].slot_plus_one;
        if count == 0u { return vec4f(1.0, 0.0, 1.0, 1.0); }
        let id = native_checked_id(logical, count);
        let desc = native_color_desc[id + 1u];
        if desc.format == 255u { return vec4f(1, 0, 1, 1); }
        let primary = textureSampleLevel(native_color_views[desc.slot_plus_one], native_material_sampler, uv, i32(desc.layer), lod);
        if (desc.format & 0x80000000u) == 0u { return primary; }
        let other = native_color_desc[1u + ((desc.format & 0x7fffff00u) >> 8u)];
        let aux = textureSampleLevel(native_color_views[other.slot_plus_one], native_material_sampler, uv, i32(other.layer), lod);
        return vec4f(primary.r, aux.r, primary.b, select(primary.a, aux.g, (desc.format & 255u) == 5u));
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let id = native_checked_id(logical, count);
    let desc = native_data_desc[id + 1u];
    if desc.format == 255u { return vec4f(1, 0, 1, 1); }
    return textureSampleLevel(native_data_views[desc.slot_plus_one], native_material_sampler, uv, i32(desc.layer), lod);
}

// Gradients must be evaluated before divergent selection in the caller.
fn native_material_sample_grad(
    role: u32, logical: u32, uv: vec2f, dx: vec2f, dy: vec2f,
) -> vec4f {
    if role == 0u {
        let count = native_color_desc[0].slot_plus_one;
        if count == 0u { return vec4f(1.0, 0.0, 1.0, 1.0); }
        let desc = native_color_desc[native_checked_id(logical, count) + 1u];
        if desc.format == 255u { return vec4f(1, 0, 1, 1); }
        let primary = textureSampleGrad(native_color_views[desc.slot_plus_one], native_material_sampler, uv, i32(desc.layer), dx, dy);
        if (desc.format & 0x80000000u) == 0u { return primary; }
        let other = native_color_desc[1u + ((desc.format & 0x7fffff00u) >> 8u)];
        let aux = textureSampleGrad(native_color_views[other.slot_plus_one], native_material_sampler, uv, i32(other.layer), dx, dy);
        return vec4f(primary.r, aux.r, primary.b, select(primary.a, aux.g, (desc.format & 255u) == 5u));
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let desc = native_data_desc[native_checked_id(logical, count) + 1u];
    if desc.format == 255u { return vec4f(1, 0, 1, 1); }
    return textureSampleGrad(native_data_views[desc.slot_plus_one], native_material_sampler, uv, i32(desc.layer), dx, dy);
}

fn native_material_dimensions(role: u32, logical: u32, mip: u32) -> vec2u {
    if role == 0u {
        let count = native_color_desc[0].slot_plus_one;
        if count == 0u { return vec2u(1u, 1u); }
        let desc = native_color_desc[native_checked_id(logical, count) + 1u];
        if desc.format == 255u { return vec2u(1); }
        return textureDimensions(native_color_views[desc.slot_plus_one], mip);
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec2u(1u, 1u); }
    let desc = native_data_desc[native_checked_id(logical, count) + 1u];
    if desc.format == 255u { return vec2u(1); }
    return textureDimensions(native_data_views[desc.slot_plus_one], mip);
}

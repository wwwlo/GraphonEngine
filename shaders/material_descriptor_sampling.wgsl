enable wgpu_binding_array;

// Optional native GPU texture descriptor interface.
// BGL: native color records b0, native color view array b1,
// native data records b2, native data view array b3,
// legacy RGBA color b4/data b5, material sampler b6.
// The header record at index 0 stores the live logical texture count.

struct GpuTextureDescriptor {
    slot_plus_one: u32,
    layer: u32,
    format: u32,
    mips: u32,
};

@group(0) @binding(0) var<storage, read> native_color_desc: array<GpuTextureDescriptor>;
@group(0) @binding(1) var native_color_views: binding_array<texture_2d_array<f32>, 4>;
@group(0) @binding(2) var<storage, read> native_data_desc: array<GpuTextureDescriptor>;
@group(0) @binding(3) var native_data_views: binding_array<texture_2d_array<f32>, 4>;
@group(0) @binding(4) var legacy_color_array: texture_2d_array<f32>;
@group(0) @binding(5) var legacy_data_array: texture_2d_array<f32>;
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
        if desc.slot_plus_one != 0u {
            let slot = desc.slot_plus_one - 1u;
            return textureSampleLevel(native_color_views[slot], native_material_sampler, uv, i32(desc.layer), lod);
        }
        return textureSampleLevel(legacy_color_array, native_material_sampler, uv, i32(desc.layer), lod);
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let id = native_checked_id(logical, count);
    let desc = native_data_desc[id + 1u];
    if desc.slot_plus_one != 0u {
        let slot = desc.slot_plus_one - 1u;
        return textureSampleLevel(native_data_views[slot], native_material_sampler, uv, i32(desc.layer), lod);
    }
    return textureSampleLevel(legacy_data_array, native_material_sampler, uv, i32(desc.layer), lod);
}

// Gradients must be evaluated before divergent selection in the caller.
fn native_material_sample_grad(
    role: u32, logical: u32, uv: vec2f, dx: vec2f, dy: vec2f,
) -> vec4f {
    if role == 0u {
        let count = native_color_desc[0].slot_plus_one;
        if count == 0u { return vec4f(1.0, 0.0, 1.0, 1.0); }
        let desc = native_color_desc[native_checked_id(logical, count) + 1u];
        if desc.slot_plus_one != 0u {
            let slot = desc.slot_plus_one - 1u;
            return textureSampleGrad(native_color_views[slot], native_material_sampler, uv, i32(desc.layer), dx, dy);
        }
        return textureSampleGrad(legacy_color_array, native_material_sampler, uv, i32(desc.layer), dx, dy);
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let desc = native_data_desc[native_checked_id(logical, count) + 1u];
    if desc.slot_plus_one != 0u {
        let slot = desc.slot_plus_one - 1u;
        return textureSampleGrad(native_data_views[slot], native_material_sampler, uv, i32(desc.layer), dx, dy);
    }
    return textureSampleGrad(legacy_data_array, native_material_sampler, uv, i32(desc.layer), dx, dy);
}

fn native_material_dimensions(role: u32, logical: u32, mip: u32) -> vec2u {
    if role == 0u {
        let count = native_color_desc[0].slot_plus_one;
        if count == 0u { return vec2u(1u, 1u); }
        let desc = native_color_desc[native_checked_id(logical, count) + 1u];
        if desc.slot_plus_one != 0u {
            return textureDimensions(native_color_views[desc.slot_plus_one - 1u], mip);
        }
        return textureDimensions(legacy_color_array, mip);
    }
    let count = native_data_desc[0].slot_plus_one;
    if count == 0u { return vec2u(1u, 1u); }
    let desc = native_data_desc[native_checked_id(logical, count) + 1u];
    if desc.slot_plus_one != 0u {
        return textureDimensions(native_data_views[desc.slot_plus_one - 1u], mip);
    }
    return textureDimensions(legacy_data_array, mip);
}

// Frame, Shadow and Post/Sky share the device-sized pool layout.
// Lines containing __SLOT__ are expanded once per physical view.
struct GraphonNativeTextureDescriptor {
    slot_plus_one: u32,
    layer: u32,
    format: u32,
    mips: u32,
};
@group(0) @binding(__C_DESC__) var<storage, read> graphon_native_color_desc: array<GraphonNativeTextureDescriptor>;
@group(0) @binding(__D_DESC__) var<storage, read> graphon_native_data_desc: array<GraphonNativeTextureDescriptor>;
@group(0) @binding(__C_VIEW__) var graphon_native_color_view___SLOT__: texture_2d_array<f32>;
@group(0) @binding(__D_VIEW__) var graphon_native_data_view___SLOT__: texture_2d_array<f32>;

fn graphon_native_descriptor(role: u32, logical: i32) -> GraphonNativeTextureDescriptor {
    let logical_u = u32(max(logical, 0));
    if role == 0u {
        let count = graphon_native_color_desc[0].slot_plus_one;
        if count == 0u { return GraphonNativeTextureDescriptor(0u, 0u, 0u, 0u); }
        let missing = min(count - 1u, 1u);
        return graphon_native_color_desc[select(logical_u, missing, logical_u >= count) + 1u];
    }
    let count = graphon_native_data_desc[0].slot_plus_one;
    if count == 0u { return GraphonNativeTextureDescriptor(0u, 0u, 0u, 0u); }
    let missing = min(count - 1u, 1u);
    return graphon_native_data_desc[select(logical_u, missing, logical_u >= count) + 1u];
}

// Only the use as a normal map gives BC5.RG a positive-hemisphere Z.
// Other BC5 reads (masks, flow, GrassGA) keep native RG01 semantics.
fn graphon_native_normal(role: u32, t: texture_2d_array<f32>, logical: i32, encoded: vec3f) -> vec3f {
    let n = encoded * 2.0 - 1.0;
    let d = graphon_native_descriptor(role, logical);
    if d.slot_plus_one != 0u && d.format == 9u { // NativeTextureFormat::Bc5 (linear UNORM)
        return vec3f(n.xy, sqrt(max(0.0, 1.0 - dot(n.xy, n.xy))));
    }
    return n;
}

fn graphon_native_load(role: u32, fallback: texture_2d_array<f32>, coord: vec2i, logical: i32, mip: i32) -> vec4f {
    let d = graphon_native_descriptor(role, logical);
    if d.format == 255u { return vec4f(1, 0, 1, 1); }
    let primary = graphon_native_load_plane(role, fallback, coord, d, mip);
    if (d.format & 0x80000000u) == 0u { return primary; }
    let other = graphon_native_color_desc[1u + ((d.format & 0x7fffff00u) >> 8u)];
    let aux = graphon_native_load_plane(role, fallback, coord, other, mip);
    return vec4f(primary.r, aux.r, primary.b, select(primary.a, aux.g, (d.format & 255u) == 5u));
}

fn graphon_native_load_plane(role: u32, fallback: texture_2d_array<f32>, coord: vec2i, d: GraphonNativeTextureDescriptor, mip: i32) -> vec4f {
    if role == 0u {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureLoad(graphon_native_color_view___SLOT__, coord, i32(d.layer), mip); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureLoad(graphon_native_data_view___SLOT__, coord, i32(d.layer), mip); }
            default: {}
        }
    }
    return textureLoad(fallback, coord, i32(d.layer), mip);
}

// Explicit gradients are calculated before divergent selection of a pool,
// so nonuniform logical texture IDs preserve implicit-LOD material sampling.
fn graphon_native_sample_grad(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, grad_x: vec2f, grad_y: vec2f) -> vec4f {
    let d = graphon_native_descriptor(role, logical);
    if d.format == 255u { return vec4f(1, 0, 1, 1); }
    let primary = graphon_native_sample_grad_plane(role, fallback, sam, uv, d, grad_x, grad_y);
    if (d.format & 0x80000000u) == 0u { return primary; }
    let other = graphon_native_color_desc[1u + ((d.format & 0x7fffff00u) >> 8u)];
    let aux = graphon_native_sample_grad_plane(role, fallback, sam, uv, other, grad_x, grad_y);
    return vec4f(primary.r, aux.r, primary.b, select(primary.a, aux.g, (d.format & 255u) == 5u));
}

fn graphon_native_sample_grad_plane(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, d: GraphonNativeTextureDescriptor, grad_x: vec2f, grad_y: vec2f) -> vec4f {
    if role == 0u {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleGrad(graphon_native_color_view___SLOT__, sam, uv, i32(d.layer), grad_x, grad_y); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleGrad(graphon_native_data_view___SLOT__, sam, uv, i32(d.layer), grad_x, grad_y); }
            default: {}
        }
    }
    return textureSampleGrad(fallback, sam, uv, i32(d.layer), grad_x, grad_y);
}

fn graphon_native_sample(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32) -> vec4f {
    let grad_x = dpdx(uv);
    let grad_y = dpdy(uv);
    return graphon_native_sample_grad(role, fallback, sam, uv, logical, grad_x, grad_y);
}

fn graphon_native_sample_bias(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, bias: f32) -> vec4f {
    let scale = exp2(bias);
    let grad_x = dpdx(uv) * scale;
    let grad_y = dpdy(uv) * scale;
    return graphon_native_sample_grad(role, fallback, sam, uv, logical, grad_x, grad_y);
}

fn graphon_native_sample_level(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, lod: f32) -> vec4f {
    let d = graphon_native_descriptor(role, logical);
    if d.format == 255u { return vec4f(1, 0, 1, 1); }
    let primary = graphon_native_sample_level_plane(role, fallback, sam, uv, d, lod);
    if (d.format & 0x80000000u) == 0u { return primary; }
    let other = graphon_native_color_desc[1u + ((d.format & 0x7fffff00u) >> 8u)];
    let aux = graphon_native_sample_level_plane(role, fallback, sam, uv, other, lod);
    return vec4f(primary.r, aux.r, primary.b, select(primary.a, aux.g, (d.format & 255u) == 5u));
}

fn graphon_native_sample_level_plane(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, d: GraphonNativeTextureDescriptor, lod: f32) -> vec4f {
    if role == 0u {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleLevel(graphon_native_color_view___SLOT__, sam, uv, i32(d.layer), lod); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleLevel(graphon_native_data_view___SLOT__, sam, uv, i32(d.layer), lod); }
            default: {}
        }
    }
    return textureSampleLevel(fallback, sam, uv, i32(d.layer), lod);
}

fn graphon_native_dimensions(role: u32, fallback: texture_2d_array<f32>, logical: i32, mip: u32) -> vec2u {
    let d = graphon_native_descriptor(role, logical);
    if d.format == 255u { return vec2u(1); }
    if role == 0u {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureDimensions(graphon_native_color_view___SLOT__, mip); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureDimensions(graphon_native_data_view___SLOT__, mip); }
            default: {}
        }
    }
    return textureDimensions(fallback, mip);
}

fn graphon_native_levels(role: u32, fallback: texture_2d_array<f32>, logical: i32) -> u32 {
    let d = graphon_native_descriptor(role, logical);
    if d.format == 255u { return 1u; }
    return select(textureNumLevels(fallback), d.mips, d.slot_plus_one != 0u);
}

// The descriptor stores the first slice and the span of this asset; never
// allow a shader-supplied frame to sample a neighbouring allocation.
fn graphon_native_sample_slice_level(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, slice: i32, lod: f32) -> vec4f {
    let d = graphon_native_descriptor(role, logical);
    let slice_count = 1u + (d.format >> 8u);
    let scalar_fmt = d.format & 255u;
    if logical < 0 || slice < 0 || u32(slice) >= slice_count || d.mips == 0u
        || (scalar_fmt != 14u && scalar_fmt != 15u) {
        return vec4f(1.0, 0.0, 1.0, 1.0);
    }
    let layer = i32(d.layer + u32(slice));
    let mip = clamp(lod, 0.0, f32(d.mips - 1u));
    if role == 0u {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleLevel(graphon_native_color_view___SLOT__, sam, uv, layer, mip); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case __INDEX__u: { return textureSampleLevel(graphon_native_data_view___SLOT__, sam, uv, layer, mip); }
            default: {}
        }
    }
    return vec4f(1.0, 0.0, 1.0, 1.0);
}

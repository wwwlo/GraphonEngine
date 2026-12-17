// Native material sampling for legacy Frame/Shadow group 0.
// Physical pools are bound as 8 separate texture_2d_array views, avoiding
// wgpu 30's restriction on binding arrays together with uniform buffers.
// __C_DESC__, __C_VIEW_0__..3 and __D_DESC__, __D_VIEW_0__..3 are
// substituted by the runtime. Shader handles use existing material samplers.
struct GraphonNativeTextureDescriptor {
    slot_plus_one: u32,
    layer: u32,
    format: u32,
    mips: u32,
};
@group(0) @binding(__C_DESC__) var<storage, read> graphon_native_color_desc: array<GraphonNativeTextureDescriptor>;
@group(0) @binding(__D_DESC__) var<storage, read> graphon_native_data_desc: array<GraphonNativeTextureDescriptor>;
@group(0) @binding(__C_VIEW_0__) var graphon_native_color_view_0: texture_2d_array<f32>;
@group(0) @binding(__C_VIEW_1__) var graphon_native_color_view_1: texture_2d_array<f32>;
@group(0) @binding(__C_VIEW_2__) var graphon_native_color_view_2: texture_2d_array<f32>;
@group(0) @binding(__C_VIEW_3__) var graphon_native_color_view_3: texture_2d_array<f32>;
@group(0) @binding(__D_VIEW_0__) var graphon_native_data_view_0: texture_2d_array<f32>;
@group(0) @binding(__D_VIEW_1__) var graphon_native_data_view_1: texture_2d_array<f32>;
@group(0) @binding(__D_VIEW_2__) var graphon_native_data_view_2: texture_2d_array<f32>;
@group(0) @binding(__D_VIEW_3__) var graphon_native_data_view_3: texture_2d_array<f32>;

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

// Explicit gradients are calculated before divergent selection of a pool,
// so nonuniform logical texture IDs preserve implicit-LOD material sampling.
fn graphon_native_sample_grad(role: u32, fallback: texture_2d_array<f32>, sam: sampler, uv: vec2f, logical: i32, grad_x: vec2f, grad_y: vec2f) -> vec4f {
    let d = graphon_native_descriptor(role, logical);
    if role == 0u {
        switch d.slot_plus_one {
            case 1u: { return textureSampleGrad(graphon_native_color_view_0, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 2u: { return textureSampleGrad(graphon_native_color_view_1, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 3u: { return textureSampleGrad(graphon_native_color_view_2, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 4u: { return textureSampleGrad(graphon_native_color_view_3, sam, uv, i32(d.layer), grad_x, grad_y); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case 1u: { return textureSampleGrad(graphon_native_data_view_0, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 2u: { return textureSampleGrad(graphon_native_data_view_1, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 3u: { return textureSampleGrad(graphon_native_data_view_2, sam, uv, i32(d.layer), grad_x, grad_y); }
            case 4u: { return textureSampleGrad(graphon_native_data_view_3, sam, uv, i32(d.layer), grad_x, grad_y); }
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
    if role == 0u {
        switch d.slot_plus_one {
            case 1u: { return textureSampleLevel(graphon_native_color_view_0, sam, uv, i32(d.layer), lod); }
            case 2u: { return textureSampleLevel(graphon_native_color_view_1, sam, uv, i32(d.layer), lod); }
            case 3u: { return textureSampleLevel(graphon_native_color_view_2, sam, uv, i32(d.layer), lod); }
            case 4u: { return textureSampleLevel(graphon_native_color_view_3, sam, uv, i32(d.layer), lod); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case 1u: { return textureSampleLevel(graphon_native_data_view_0, sam, uv, i32(d.layer), lod); }
            case 2u: { return textureSampleLevel(graphon_native_data_view_1, sam, uv, i32(d.layer), lod); }
            case 3u: { return textureSampleLevel(graphon_native_data_view_2, sam, uv, i32(d.layer), lod); }
            case 4u: { return textureSampleLevel(graphon_native_data_view_3, sam, uv, i32(d.layer), lod); }
            default: {}
        }
    }
    return textureSampleLevel(fallback, sam, uv, i32(d.layer), lod);
}

fn graphon_native_dimensions(role: u32, fallback: texture_2d_array<f32>, logical: i32, mip: u32) -> vec2u {
    let d = graphon_native_descriptor(role, logical);
    if role == 0u {
        switch d.slot_plus_one {
            case 1u: { return textureDimensions(graphon_native_color_view_0, mip); }
            case 2u: { return textureDimensions(graphon_native_color_view_1, mip); }
            case 3u: { return textureDimensions(graphon_native_color_view_2, mip); }
            case 4u: { return textureDimensions(graphon_native_color_view_3, mip); }
            default: {}
        }
    } else {
        switch d.slot_plus_one {
            case 1u: { return textureDimensions(graphon_native_data_view_0, mip); }
            case 2u: { return textureDimensions(graphon_native_data_view_1, mip); }
            case 3u: { return textureDimensions(graphon_native_data_view_2, mip); }
            case 4u: { return textureDimensions(graphon_native_data_view_3, mip); }
            default: {}
        }
    }
    return textureDimensions(fallback, mip);
}

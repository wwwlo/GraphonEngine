// Deferred decals: screen bounds cover the projector, scene depth determines
// the actual receiving surface. Local XZ = UV, local Y = projection normal.
#import "common.wgsl"

struct Decal {
    model: mat4x4f,
    inv_model: mat4x4f,
    color_alpha: vec4f,
    params: vec4f,
    layers: vec4u,
}

const F_ALBEDO: u32 = 1u;
const F_NORMAL: u32 = 2u;
const F_ROUGH: u32 = 4u;
const F_METAL: u32 = 8u;
const DECAL_MASK_BIT: u32 = 1u;

@group(1) @binding(0) var<storage, read> decals: array<Decal>;
@group(1) @binding(1) var g0_copy: texture_2d<f32>;
@group(1) @binding(2) var g1_copy: texture_2d<f32>;
@group(1) @binding(3) var g2_copy: texture_2d<f32>;
@group(1) @binding(4) var scene_depth: texture_depth_2d;
@group(1) @binding(5) var mask_copy: texture_2d<u32>;
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;

struct GBufferOut {
    @location(0) unused0: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) unused4: vec4f,
    @location(5) mask: vec4u,
}

struct VsOutDecal {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) index: u32,
}

@vertex
fn vs_decal(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOutDecal {
    let decal = decals[ii];
    // Conservative screen-space rectangle: no duplicate front/back fragments,
    // and a near-plane intersection (including camera inside) cannot clip it.
    var lo = vec2f(1.0);
    var hi = vec2f(-1.0);
    var near_clip = false;
    for (var i = 0u; i < 8u; i++) {
        let corner = vec3f(f32(i & 1u), f32((i >> 1u) & 1u),
                           f32((i >> 2u) & 1u)) - 0.5;
        let clip = frame.view_proj * decal.model * vec4f(corner, 1.0);
        if (clip.w <= 1e-6 || clip.z < 0.0) {
            near_clip = true;
        } else {
            let ndc = clip.xy / clip.w;
            lo = min(lo, ndc);
            hi = max(hi, ndc);
        }
    }
    if (near_clip) {
        lo = vec2f(-1.0);
        hi = vec2f(1.0);
    }
    lo = clamp(lo, vec2f(-1.0), vec2f(1.0));
    hi = clamp(hi, vec2f(-1.0), vec2f(1.0));
    let corners = array<vec2f, 6>(vec2f(0, 0), vec2f(1, 0), vec2f(0, 1),
                                 vec2f(0, 1), vec2f(1, 0), vec2f(1, 1));
    var out: VsOutDecal;
    out.pos = vec4f(mix(lo, hi, corners[vi]), 0.0, 1.0);
    out.index = ii;
    return out;
}

@fragment
fn fs_decal(in: VsOutDecal) -> GBufferOut {
    let decal = decals[in.index];
    let flags = decal.layers.w;
    let pix = vec2i(in.pos.xy);
    let depth = textureLoad(scene_depth, pix, 0);
    let screen_uv = in.pos.xy / vec2f(textureDimensions(scene_depth));
    // Use the exact inverse of the jittered projection that wrote scene depth.
    let ndc = vec2f(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0);
    let world_h = frame.inv_view_proj * vec4f(ndc, depth, 1.0);
    let world = world_h.xyz / max(world_h.w, 1e-8);
    let local = (decal.inv_model * vec4f(world, 1.0)).xyz;
    let uv = local.xz + 0.5;
    // Derivatives must be evaluated before divergent discard.
    let uv_dx = dpdx(uv);
    let uv_dy = dpdy(uv);
    if (depth >= 1.0 || any(abs(local) > vec3f(0.5)) || flags == 0u) {
        discard;
    }

    let orig0 = textureLoad(g0_copy, pix, 0);
    let orig1 = textureLoad(g1_copy, pix, 0);
    let orig2 = textureLoad(g2_copy, pix, 0);
    let orig_normal = g1_normal_world(orig1);
    // Inverse-transpose normal of the projector, including nonuniform scale.
    let projector_normal = normalize(vec3f(decal.inv_model[0].y,
        decal.inv_model[1].y, decal.inv_model[2].y));
    let angle = smoothstep(0.0, 0.2, dot(orig_normal, projector_normal));

    let albedo_layer = i32(decal.layers.x);
    let has_tex = albedo_layer > 0;
    let radial = clamp(1.0 - length(local.xz) * 2.0, 0.0, 1.0);
    var tex = vec4f(1.0);
    if (has_tex) {
        tex = textureSampleGrad(material_tex, material_sampler, uv, albedo_layer, uv_dx, uv_dy);
    }
    let opacity = clamp(decal.color_alpha.a * select(radial, tex.a, has_tex) * angle, 0.0, 1.0);
    if (opacity <= 0.0) {
        discard;
    }

    let stain_rgb = select(decal.color_alpha.rgb, tex.rgb * decal.color_alpha.rgb, has_tex);
    let albedo = select(orig0.rgb, mix(orig0.rgb, stain_rgb, opacity), (flags & F_ALBEDO) != 0u);

    var mr = vec4f(1.0, 1.0, 0.0, 1.0);
    let mr_layer = i32(decal.layers.z);
    if (mr_layer > 0) {
        mr = textureSampleGrad(material_data_tex, material_sampler, uv, mr_layer, uv_dx, uv_dy);
    }

    var n_out = orig1;
    if ((flags & F_NORMAL) != 0u) {
        let n_layer = i32(decal.layers.y);
        var target_normal = projector_normal;
        if (n_layer > 0) {
            let map_n = textureSampleGrad(material_data_tex, material_sampler, uv,
                n_layer, uv_dx, uv_dy).rgb * 2.0 - 1.0;
            // Tangent is projector +X projected onto the receiver. Map Z
            // points along the receiver normal; map Y follows projector +Z.
            let axis_x = normalize(decal.model[0].xyz);
            let tangent_raw = axis_x - orig_normal * dot(axis_x, orig_normal);
            let tangent = tangent_raw / max(length(tangent_raw), 1e-6);
            let bitangent_raw = cross(tangent, orig_normal);
            let bitangent = bitangent_raw * select(-1.0, 1.0,
                dot(bitangent_raw, decal.model[2].xyz) >= 0.0);
            let mapped = tangent * map_n.x + bitangent * map_n.y + orig_normal * map_n.z;
            if (dot(mapped, mapped) > 1e-8 && dot(tangent_raw, tangent_raw) > 1e-8) {
                target_normal = normalize(mapped);
            } else {
                target_normal = orig_normal;
            }
        }
        let mixed = mix(orig_normal, target_normal, opacity);
        let normal = select(orig_normal, mixed / max(length(mixed), 1e-6), dot(mixed, mixed) > 1e-8);
        let n_view = normalize((frame.view * vec4f(normal, 0.0)).xyz);
        let packed = pack_gbuffer1(n_view, 0.0, in.pos.xy);
        n_out = select(vec4f(packed.xy, orig1.z, orig1.a), vec4f(packed.rgb, orig1.a),
                       frame.normals.x > 1.5);
    }

    let rough_src = select(orig1.z, orig0.a, frame.normals.x > 0.5);
    let rough = clamp(decal.params.x * mr.g, 0.045, 1.0);
    let rough_out = select(rough_src, mix(rough_src, rough, opacity), (flags & F_ROUGH) != 0u);
    let metal = clamp(select(decal.params.y, mr.b, mr_layer > 0), 0.0, 1.0);
    let metal_out = select(orig2.r, mix(orig2.r, metal, opacity), (flags & F_METAL) != 0u);

    var out: GBufferOut;
    out.gbuffer0 = vec4f(albedo, select(orig0.a, rough_out, frame.normals.x > 0.5));
    out.gbuffer1 = select(vec4f(n_out.xy, rough_out, n_out.a), n_out, frame.normals.x > 0.5);
    out.gbuffer2 = vec4f(metal_out, orig2.g, orig2.b, orig2.a);
    out.mask = vec4u(textureLoad(mask_copy, pix, 0).r | DECAL_MASK_BIT);
    return out;
}

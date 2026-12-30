// Deferred decals: one fragment per covered pixel, ordered composition of
// the projectors binned into its screen tile. No intermediate GBuffer writes.
#import "common.wgsl"

const MAX_DECALS: u32 = 256u;
const TILE_SIZE: u32 = 32u;
const TILE_WORDS: u32 = MAX_DECALS / 32u;

struct Decal {
    model: mat4x4f,
    inv_model: mat4x4f,
    color_alpha: vec4f,
    params: vec4f,
    layers: vec4u,
    prev_model: mat4x4f,
}

const SG_PAGE_ROWS: u32 = 272u;
struct SgParams { data: array<vec4f, SG_PAGE_ROWS>, }
struct DecalIn { pos: vec4f, uv: vec2f, world: vec3f, local: vec3f, normal: vec3f, }
struct DecalObject { albedo: vec4f, params: vec4f, info: vec4f, params3: vec4f, }
struct DecalGraphSample {
    valid: bool, albedo: vec3f, opacity: f32, normal: vec3f,
    normal_strength: f32, roughness: f32, metallic: f32,
    angle_fade: f32, depth_fade: f32,
}
struct DecalFrame {
    records: array<Decal, MAX_DECALS>,
    pages: array<SgParams, MAX_DECALS>,
    // Bit i is the i-th (already sorted) projector. One mask per tile.
    tiles: array<array<u32, TILE_WORDS>>,
}

const F_ALBEDO: u32 = 1u;
const F_NORMAL: u32 = 2u;
const F_ROUGH: u32 = 4u;
const F_METAL: u32 = 8u;
const DECAL_MASK_BIT: u32 = 1u;

@group(1) @binding(0) var<storage, read> decal_frame: DecalFrame;
@group(1) @binding(1) var g0_copy: texture_2d<f32>;
@group(1) @binding(2) var g1_copy: texture_2d<f32>;
@group(1) @binding(3) var g2_copy: texture_2d<f32>;
@group(1) @binding(4) var g_depth: texture_depth_2d;
@group(1) @binding(5) var mask_copy: texture_2d<u32>;
@group(1) @binding(6) var velocity_copy: texture_2d<f32>;
@group(0) @binding(3) var material_tex: texture_2d_array<f32>;
@group(0) @binding(4) var material_sampler: sampler;
@group(0) @binding(6) var material_data_tex: texture_2d_array<f32>;
@group(0) @binding(7) var material_sampler_clamp: sampler;

// A divergent graph cannot use native implicit derivatives. Replay its
// inputs one screen pixel along X/Y to measure the actual transformed UVs.
// Replay samples use the projector footprint; the final samples use the
// measured coordinates. Match both call site and execution index (branches).
const DECAL_REPLAY_CAP: u32 = 64u;
struct DecalReplayUv { site_x: u32, site_y: u32, uv_x: vec2f, uv_y: vec2f, }
var<private> decal_replay: array<DecalReplayUv, DECAL_REPLAY_CAP>;
var<private> decal_phase: u32;
var<private> decal_cursor: u32;
var<private> decal_count_x: u32;
var<private> decal_count_y: u32;
var<private> decal_fallback_dx: vec2f;
var<private> decal_fallback_dy: vec2f;

fn decal_sample(site: u32, tex: texture_2d_array<f32>, smp: sampler,
                uv: vec2f, layer: i32) -> vec4f {
    let slot = decal_cursor;
    decal_cursor += 1u;
    var dx = decal_fallback_dx;
    var dy = decal_fallback_dy;
    if (slot < DECAL_REPLAY_CAP) {
        if (decal_phase == 0u) {
            decal_replay[slot].site_x = site;
            decal_replay[slot].uv_x = uv;
        } else if (decal_phase == 1u) {
            decal_replay[slot].site_y = site;
            decal_replay[slot].uv_y = uv;
        } else {
            if (slot < decal_count_x && decal_replay[slot].site_x == site) {
                dx = decal_replay[slot].uv_x - uv;
            }
            if (slot < decal_count_y && decal_replay[slot].site_y == site) {
                dy = decal_replay[slot].uv_y - uv;
            }
        }
    }
    return textureSampleGrad(tex, smp, uv, layer, dx, dy);
}

//%DECAL_GRAPH_FUNCTIONS%

fn evaluate_decal_graph(id: u32, in: DecalIn, in_x: DecalIn, in_y: DecalIn, sg_params: SgParams, object: DecalObject) -> DecalGraphSample {
    switch id {
        //%DECAL_GRAPH_CASES%
        default: { return DecalGraphSample(false, vec3f(1.0), 1.0, vec3f(0.0, 0.0, 1.0), 1.0, 0.5, 0.0, 0.2, 0.0); }
    }
}

struct GBufferOut {
    @location(0) receiver_blend: vec4f,
    @location(1) gbuffer0: vec4f,
    @location(2) gbuffer1: vec4f,
    @location(3) gbuffer2: vec4f,
    @location(4) velocity: vec4f,
    @location(5) mask: vec4u,
}

struct VsOutDecal {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) tile: u32,
}

@vertex
fn vs_decal(@builtin(vertex_index) vi: u32, @builtin(instance_index) ii: u32) -> VsOutDecal {
    var out: VsOutDecal;
    out.tile = ii;
    // Empty tiles generate degenerate triangles, so they have no fragment cost.
    var occupied = 0u;
    for (var word = 0u; word < TILE_WORDS; word++) {
        occupied |= decal_frame.tiles[ii][word];
    }
    if (occupied == 0u) {
        out.pos = vec4f(-1.0, -1.0, 0.0, 1.0);
        return out;
    }
    let size = vec2u(frame.viewport.xy);
    let columns = (size.x + TILE_SIZE - 1u) / TILE_SIZE;
    let lo = vec2u(ii % columns, ii / columns) * TILE_SIZE;
    let hi = min(lo + vec2u(TILE_SIZE), size);
    let corners = array<vec2f, 6>(vec2f(0, 0), vec2f(1, 0), vec2f(0, 1),
                                 vec2f(0, 1), vec2f(1, 0), vec2f(1, 1));
    let uv = mix(vec2f(lo), vec2f(hi), corners[vi]) / vec2f(size);
    out.pos = vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return out;
}

struct SurfaceAccum {
    albedo: vec3f,
    normal: vec3f,
    roughness: f32,
    metallic: f32,
    normal_changed: bool,
    applied: bool,
    velocity: vec2f,
    receiver_velocity: vec2f,
    remaining: vec3f, // fractions of the original albedo, roughness and metallic still visible
}

fn decal_normal(decal: Decal, normal: vec3f, projector: vec3f,
                uv: vec2f, dx: vec2f, dy: vec2f) -> vec3f {
    let layer = i32(decal.layers.y);
    if (layer <= 0) {
        return projector;
    }
    let map_n = sg_material_normal(material_data_tex, layer,
        textureSampleGrad(material_data_tex, material_sampler, uv, layer, dx, dy).rgb);
    return decal_tangent_normal(decal, normal, map_n);
}

fn decal_tangent_normal(decal: Decal, normal: vec3f, map_n: vec3f) -> vec3f {
    let axis_x = normalize(decal.model[0].xyz);
    let tangent_raw = axis_x - normal * dot(axis_x, normal);
    let tangent = tangent_raw / max(length(tangent_raw), 1e-6);
    let bitangent_raw = cross(tangent, normal);
    let bitangent = bitangent_raw * select(-1.0, 1.0,
        dot(bitangent_raw, decal.model[2].xyz) >= 0.0);
    let mapped = tangent * map_n.x + bitangent * map_n.y + normal * map_n.z;
    if (dot(mapped, mapped) > 1e-8 && dot(tangent_raw, tangent_raw) > 1e-8) {
        return normalize(mapped);
    }
    return normal;
}

// Same projector-local point in the previous frame, using the exact
// jittered view-projection matrices (NDC current minus previous).
fn decal_motion(decal: Decal, local: vec3f, receiver: vec2f) -> vec2f {
    if (decal.prev_model[3].w == 0.0) { return receiver; }
    let current = frame.view_proj * decal.model * vec4f(local, 1.0);
    let previous = frame.prev_view_proj * decal.prev_model * vec4f(local, 1.0);
    if (current.w <= 1e-6 || previous.w <= 1e-6) { return receiver; }
    return current.xy / current.w - previous.xy / previous.w;
}

struct DecalDerivatives {
    world_dx: vec3f, world_dy: vec3f,
    normal_dx: vec3f, normal_dy: vec3f,
    depth_dx: f32, depth_dy: f32,
}

fn apply_decal(decal: Decal, world: vec3f, deriv: DecalDerivatives,
               receiver_normal: vec3f, screen_pos: vec4f, input: SurfaceAccum) -> SurfaceAccum {
    let flags = decal.layers.w;
    let local = (decal.inv_model * vec4f(world, 1.0)).xyz;
    if (any(abs(local) > vec3f(0.5)) || flags == 0u) {
        return input;
    }
    let uv = local.xz + 0.5;
    let local_dx = (decal.inv_model * vec4f(deriv.world_dx, 0.0)).xyz;
    let local_dy = (decal.inv_model * vec4f(deriv.world_dy, 0.0)).xyz;
    let uv_dx = local_dx.xz;
    let uv_dy = local_dy.xz;
    let projector = normalize(vec3f(decal.inv_model[0].y,
        decal.inv_model[1].y, decal.inv_model[2].y));
    let graph_id = u32(decal.params.z);
    let page_id = u32(decal.params.w);
    if (graph_id > 0u && graph_id <= MAX_DECALS && page_id > 0u && page_id <= MAX_DECALS) {
        let object = DecalObject(decal.color_alpha, decal.params,
            vec4f(0.0, 0.0, 0.0, f32(decal.layers.x)),
            vec4f(f32(decal.layers.y), f32(decal.layers.z), 0.0, 0.0));
        let sample = evaluate_decal_graph(graph_id,
            DecalIn(screen_pos, uv, world, local, receiver_normal),
            DecalIn(screen_pos + vec4f(1.0, 0.0, deriv.depth_dx, 0.0),
                uv + uv_dx, world + deriv.world_dx, local + local_dx, receiver_normal + deriv.normal_dx),
            DecalIn(screen_pos + vec4f(0.0, 1.0, deriv.depth_dy, 0.0),
                uv + uv_dy, world + deriv.world_dy, local + local_dy, receiver_normal + deriv.normal_dy),
            decal_frame.pages[page_id - 1u], object);
        if (sample.valid) {
            return blend_graph_decal(decal, sample, local, receiver_normal, projector, input);
        }
    }
    // Coverage depends on the receiver, not on normal maps of earlier decals.
    let angle = smoothstep(0.0, 0.2, dot(receiver_normal, projector));
    if (angle <= 0.0) {
        return input;
    }
    let albedo_layer = i32(decal.layers.x);
    let has_tex = albedo_layer > 0;
    let radial = clamp(1.0 - length(local.xz) * 2.0, 0.0, 1.0);
    var tex = vec4f(1.0);
    if (has_tex) {
        tex = textureSampleGrad(material_tex, material_sampler, uv, albedo_layer, uv_dx, uv_dy);
    }
    let opacity = clamp(decal.color_alpha.a * select(radial, tex.a, has_tex) * angle, 0.0, 1.0);
    if (opacity <= 0.0) {
        return input;
    }

    var acc = input;
    acc.remaining *= select(vec3f(1.0), vec3f(1.0-opacity), (vec3u(flags) & vec3u(F_ALBEDO, F_ROUGH, F_METAL)) != vec3u(0u));
    if ((flags & F_ALBEDO) != 0u) {
        let stain = select(decal.color_alpha.rgb, tex.rgb * decal.color_alpha.rgb, has_tex);
        acc.albedo = mix(acc.albedo, stain, opacity);
    }
    if ((flags & F_NORMAL) != 0u) {
        let target_normal = decal_normal(decal, acc.normal, projector, uv, uv_dx, uv_dy);
        let mixed = mix(acc.normal, target_normal, opacity);
        if (dot(mixed, mixed) > 1e-8) {
            acc.normal = normalize(mixed);
            acc.normal_changed = true;
        }
    }
    if ((flags & (F_ROUGH | F_METAL)) != 0u) {
        var mr = vec4f(1.0, 1.0, 0.0, 1.0);
        let mr_layer = i32(decal.layers.z);
        if (mr_layer > 0) {
            mr = textureSampleGrad(material_data_tex, material_sampler, uv, mr_layer, uv_dx, uv_dy);
        }
        if ((flags & F_ROUGH) != 0u) {
            acc.roughness = mix(acc.roughness, clamp(decal.params.x * mr.g, 0.045, 1.0), opacity);
        }
        if ((flags & F_METAL) != 0u) {
            let metal = clamp(select(decal.params.y, mr.b, mr_layer > 0), 0.0, 1.0);
            acc.metallic = mix(acc.metallic, metal, opacity);
        }
    }
    acc.velocity = mix(acc.velocity, decal_motion(decal, local, acc.receiver_velocity), opacity);
    acc.applied = true;
    return acc;
}

// Graph output is a contribution, not a second render pass. It blends in
// exactly the same order as fixed-function decal materials.
fn blend_graph_decal(decal: Decal, sample: DecalGraphSample, local: vec3f,
                    receiver: vec3f, projector: vec3f, input: SurfaceAccum) -> SurfaceAccum {
    let alignment = dot(receiver, projector);
    let angle = smoothstep(0.0, max(clamp(sample.angle_fade, 0.0, 1.0), 1e-5), alignment);
    let edge = 0.5 - abs(local.y);
    let depth_fade = select(1.0, smoothstep(0.0, max(sample.depth_fade, 1e-5), edge), sample.depth_fade > 0.0);
    let opacity = clamp(decal.color_alpha.a * sample.opacity * angle * depth_fade, 0.0, 1.0);
    if (opacity <= 0.0) { return input; }
    var acc = input;
    let flags = decal.layers.w;
    acc.remaining *= select(vec3f(1.0), vec3f(1.0-opacity), (vec3u(flags) & vec3u(F_ALBEDO, F_ROUGH, F_METAL)) != vec3u(0u));
    if ((flags & F_ALBEDO) != 0u) {
        acc.albedo = mix(acc.albedo, sample.albedo * decal.color_alpha.rgb, opacity);
    }
    if ((flags & F_NORMAL) != 0u && sample.normal_strength > 0.0) {
        let strength = sample.normal_strength;
        let tangent = vec3f(sample.normal.xy * strength, sample.normal.z);
        let graph_normal = decal_tangent_normal(decal, acc.normal, tangent);
        let mixed = mix(acc.normal, graph_normal, opacity);
        if (dot(mixed, mixed) > 1e-8) {
            acc.normal = normalize(mixed);
            acc.normal_changed = true;
        }
    }
    if ((flags & F_ROUGH) != 0u) {
        acc.roughness = mix(acc.roughness, clamp(sample.roughness, 0.045, 1.0), opacity);
    }
    if ((flags & F_METAL) != 0u) {
        acc.metallic = mix(acc.metallic, clamp(sample.metallic, 0.0, 1.0), opacity);
    }
    acc.velocity = mix(acc.velocity, decal_motion(decal, local, acc.receiver_velocity), opacity);
    acc.applied = true;
    return acc;
}

@fragment
fn fs_decal(in: VsOutDecal) -> GBufferOut {
    let pix = vec2i(in.pos.xy);
    let depth = textureLoad(g_depth, pix, 0);
    let screen_uv = in.pos.xy / vec2f(textureDimensions(g_depth));
    let ndc = vec2f(screen_uv.x * 2.0 - 1.0, 1.0 - screen_uv.y * 2.0);
    let world_h = frame.inv_view_proj * vec4f(ndc, depth, 1.0);
    let world = world_h.xyz / max(world_h.w, 1e-8);
    // Evaluate derivatives before divergence, then transform per decal.
    let orig1 = textureLoad(g1_copy, pix, 0);
    let receiver_normal = g1_normal_world(orig1);
    let deriv = DecalDerivatives(dpdx(world), dpdy(world),
        dpdx(receiver_normal), dpdy(receiver_normal), dpdx(depth), dpdy(depth));
    if (depth >= 1.0) {
        discard;
    }

    let orig0 = textureLoad(g0_copy, pix, 0);
    let orig2 = textureLoad(g2_copy, pix, 0);
    let rough_src = select(orig1.z, orig0.a, frame.normals.x > 0.5);
    let receiver_velocity = textureLoad(velocity_copy, pix, 0).xy;
    var acc = SurfaceAccum(orig0.rgb, receiver_normal, rough_src, orig2.r, false, false,
        receiver_velocity, receiver_velocity, vec3f(1.0));

    // Ascending bit indices preserve the snapshot's back-to-front order.
    for (var word = 0u; word < TILE_WORDS; word++) {
        var bits = decal_frame.tiles[in.tile][word];
        while (bits != 0u) {
            let bit = firstTrailingBit(bits);
            let index = word * 32u + bit;
            acc = apply_decal(decal_frame.records[index], world, deriv, receiver_normal, vec4f(in.pos.xy, depth, 1.0), acc);
            bits &= bits - 1u;
        }
    }
    if (!acc.applied) {
        discard;
    }

    var n_out = orig1;
    if (acc.normal_changed) {
        let n_view = normalize((frame.view * vec4f(acc.normal, 0.0)).xyz);
        let packed = pack_gbuffer1(n_view, 0.0, in.pos.xy);
        n_out = select(vec4f(packed.xy, orig1.z, orig1.a), vec4f(packed.rgb, orig1.a),
                       frame.normals.x > 1.5);
    }

    var out: GBufferOut;
    // Coverage is multiplicative for ordered source-over decals. Keep the two
    // original UNORM8 scalar channels exactly, independent of the G1 format.
    // The alpha payload uses only finite, normal binary16 values (no NaNs,
    // subnormals, or zero). Two signs carry normal_changed and bit 15.
    let original_rm = pack4x8unorm(vec4f(rough_src, orig2.r, 0.0, 0.0));
    let payload = ((original_rm & 0x3fffu) + 0x400u) | ((original_rm & 0x4000u) << 1u);
    out.receiver_blend = vec4f(
        select(acc.remaining.x, -1.0-acc.remaining.x, acc.normal_changed),
        acc.remaining.y, select(acc.remaining.z, -1.0-acc.remaining.z, (original_rm & 0x8000u) != 0u),
        unpack2x16float(payload).x);
    out.gbuffer0 = vec4f(acc.albedo, select(orig0.a, acc.roughness, frame.normals.x > 0.5));
    out.gbuffer1 = select(vec4f(n_out.xy, acc.roughness, n_out.a), n_out, frame.normals.x > 0.5);
    out.gbuffer2 = vec4f(acc.metallic, orig2.g, orig2.b, orig2.a);
    out.velocity = vec4f(acc.velocity, 0.0, 1.0);
    out.mask = vec4u(textureLoad(mask_copy, pix, 0).r | DECAL_MASK_BIT);
    return out;
}

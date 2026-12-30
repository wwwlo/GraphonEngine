// Material modifications from the decal pass apply only to its winning Forward receiver.
// Fill and auxiliary cameras bind neutral textures, never the main-camera attachments.
@group(1) @binding(0) var forward_receiver_g0: texture_2d<f32>;
@group(1) @binding(1) var forward_receiver_g1: texture_2d<f32>;
@group(1) @binding(2) var forward_receiver_g2: texture_2d<f32>;
@group(1) @binding(3) var forward_receiver_mask: texture_2d<u32>;
@group(1) @binding(20) var forward_receiver_original: texture_2d<f32>;
@group(1) @binding(21) var forward_receiver_blend: texture_2d<f32>;
struct ForwardDecalMaterial { albedo: vec3f, normal: vec3f, roughness: f32, metallic: f32, }

fn forward_surface_mask(pixel: vec2i) -> u32 {
    if any(vec2u(pixel) >= textureDimensions(forward_receiver_mask)) { return 0u; }
    return textureLoad(forward_receiver_mask, pixel, 0).r;
}
fn forward_matches_receiver(mask: u32, object_id: u32) -> bool {
    return (mask & MASK_BIT_FORWARD) != 0u && ((mask >> 1u) & 0x00ffffffu) == (object_id & 0x00ffffffu);
}
fn forward_has_decal(mask: u32, object_id: u32) -> bool {
    // The alternate alpha guide borrows bit zero for stochastic coverage.
    return frame.dither.z < 0.5 && (mask & 1u) != 0u && forward_matches_receiver(mask,object_id);
}
// The base draw uses the same actually projected material and normal as Deferred.
fn forward_decal_material(pixel: vec2i, mask: u32, object_id: u32, source: ForwardDecalMaterial) -> ForwardDecalMaterial {
    if !forward_has_decal(mask,object_id) { return source; }
    let g0 = textureLoad(forward_receiver_g0,pixel,0);
    let g1 = textureLoad(forward_receiver_g1,pixel,0);
    return ForwardDecalMaterial(g0.rgb,g1_normal_world(g1),g1_rough(g0,g1),textureLoad(forward_receiver_g2,pixel,0).r);
}
// Only the late SG specialization can change material attributes after the Fill.
fn forward_live_decal_material(pixel: vec2i, mask: u32, object_id: u32, source: ForwardDecalMaterial) -> ForwardDecalMaterial {
    if !forward_has_decal(mask,object_id) { return source; }
    let g0 = textureLoad(forward_receiver_g0, pixel, 0);
    let g1 = textureLoad(forward_receiver_g1, pixel, 0);
    let blend = textureLoad(forward_receiver_blend, pixel, 0);
    let remaining_a = select(blend.x, -1.0 - blend.x, blend.x < 0.0);
    let remaining_m = select(blend.z, -1.0 - blend.z, blend.z < 0.0);
    let payload = pack2x16float(vec2f(blend.w, 0.0));
    let original_rm = unpack4x8unorm(((payload & 0x7fffu) - 0x400u) |
        ((payload & 0x8000u) >> 1u) | select(0u, 0x8000u, blend.z < 0.0));
    // applied(original) + (live-original) * remaining == applied(live).
    // An untouched channel never takes a trip through the packed G-buffer.
    var result = source;
    if remaining_a < 1.0 {
        let original = textureLoad(forward_receiver_original, pixel, 0).rgb;
        result.albedo = g0.rgb + (source.albedo - original)*remaining_a;
    }
    if blend.x < 0.0 { result.normal = g1_normal_world(g1); }
    if blend.y < 1.0 {
        result.roughness = g1_rough(g0, g1) + (source.roughness-original_rm.x)*blend.y;
    }
    if remaining_m < 1.0 {
        result.metallic = textureLoad(forward_receiver_g2,pixel,0).r + (source.metallic-original_rm.y)*remaining_m;
    }
    return result;
}

// Camera coverage resolve. History is always the previous raw HDR frame.
#import "common.wgsl"
#import "denoise_common.wgsl"
@group(1) @binding(0) var current_hdr: texture_2d<f32>;
@group(1) @binding(1) var previous_raw: texture_2d<f32>;
@group(1) @binding(2) var current_mask: texture_2d<u32>;
@group(1) @binding(3) var previous_mask: texture_2d<u32>;
@group(1) @binding(4) var front_mask: texture_2d<u32>;
@group(1) @binding(5) var old_front_mask: texture_2d<u32>;
@group(1) @binding(6) var front_depth: texture_depth_2d;
@group(1) @binding(7) var old_front_depth: texture_depth_2d;
@group(1) @binding(8) var front_normal: texture_2d<f32>;
@group(1) @binding(9) var old_front_normal: texture_2d<f32>;
@group(1) @binding(10) var front_motion: texture_2d<f32>;
@group(1) @binding(11) var back_mask: texture_2d<u32>;
@group(1) @binding(12) var old_back_mask: texture_2d<u32>;
@group(1) @binding(13) var back_depth: texture_depth_2d;
@group(1) @binding(14) var old_back_depth: texture_depth_2d;
@group(1) @binding(15) var actual_depth: texture_depth_2d;

const GUIDE_ID_MASK: u32 = 0xc1fffffeu;
fn guide_id(mask: u32) -> u32 { return mask & GUIDE_ID_MASK; }
fn hashed(mask: u32) -> bool { return (mask & MASK_BIT_ALPHA_HASH) != 0u; }
fn coverage(mask: u32) -> f32 {
    return select(1.0, f32((mask >> 25u) & 31u) / 31.0, hashed(mask));
}
fn visible_front(mask: u32) -> bool { return !hashed(mask) || (mask & 1u) != 0u; }
fn depth_matches(a: f32, b: f32) -> bool {
    if a >= 1.0 || b >= 1.0 { return a >= 1.0 && b >= 1.0; }
    let za = linear_depth(a);
    let zb = linear_depth(b);
    return abs(za-zb) <= max(0.025, 0.02 * max(za,zb));
}
fn previous_clip(uv: vec2f, depth: f32) -> vec4f {
    let clip = vec4f(uv * vec2f(2.0,-2.0) + vec2f(-1.0,1.0), depth, 1.0);
    let world_h = frame.inv_view_proj * clip;
    return frame.prev_view_proj * world_h;
}
fn clip_uv(clip: vec4f) -> vec2f {
    return clip.xy / clip.w * vec2f(0.5,-0.5) + vec2f(0.5);
}
fn inside(uv: vec2f) -> bool {
    return all(uv >= vec2f(0.0)) && all(uv < vec2f(1.0));
}
struct ResolveOut {
    @location(0) color: vec4f,
    @location(1) diagnostics: vec4f, // coverage variance, confidence, reactive, coverage
    @location(2) pair: vec4f, // current/previous raw luminance, binary decisions
}

@fragment
fn fs_dither_camera(in: VsOut) -> ResolveOut {
    let dims = vec2f(textureDimensions(current_hdr));
    let p = vec2i(in.pos.xy);
    let uv = (vec2f(p) + 0.5) / dims;
    let cur = textureLoad(current_hdr, p, 0);
    let f = textureLoad(front_mask, p, 0).x;
    let b = textureLoad(back_mask, p, 0).x;
    let a = coverage(f);
    var out: ResolveOut;
    out.color = cur;
    let luma = clamp(denoise_luma(cur.rgb),0.0,65504.0);
    let covered = f32(visible_front(f));
    out.pair = vec4f(luma,luma,covered,covered);
    out.diagnostics = vec4f(denoise_coverage_variance(a,false), 0.0, 1.0, a);
    if frame.dither.w < 2.5 { return out; }
    let fd = textureLoad(front_depth, p, 0);
    let fc = previous_clip(uv, fd);
    if fc.w <= 1e-6 { return out; }
    let velocity = textureLoad(front_motion, p, 0).xy;
    let prev_uv = select(clip_uv(fc), uv - velocity * vec2f(0.5,-0.5), fd < 1.0);
    if !inside(prev_uv) { return out; }
    let q = vec2i(prev_uv * dims);
    let pf = textureLoad(old_front_mask, q, 0).x;
    if guide_id(f) != guide_id(pf) || abs(a-coverage(pf)) > 1.0/31.0+1e-5 {
        return out;
    }
    if !depth_matches(fc.z/fc.w, textureLoad(old_front_depth,q,0)) { return out; }
    if fd < 1.0 {
        let n = g1_normal(textureLoad(front_normal,p,0));
        let pn = g1_normal(textureLoad(old_front_normal,q,0));
        if dot(n,pn) < 0.85 { return out; }
    }
    let take_front = visible_front(f);
    let prev_take_front = visible_front(pf);
    let pb = textureLoad(old_back_mask,q,0).x;
    let expected = select(b,f,take_front);
    let old_expected = select(pb,pf,prev_take_front);
    let actual = textureLoad(current_mask,p,0).x;
    let old_actual = textureLoad(previous_mask,q,0).x;
    // Unrepresented layers (other hashed surfaces, particles, etc.) must
    // not borrow an unrelated foreground/background sample.
    if guide_id(actual) != guide_id(expected) || guide_id(old_actual) != guide_id(old_expected) ||
       ((actual ^ old_actual) & 1u) != 0u { return out; }
    let bd = textureLoad(back_depth,p,0);
    if !depth_matches(textureLoad(actual_depth,p,0),select(bd,fd,take_front)) { return out; }
    if !take_front || !prev_take_front {
        if guide_id(b) != guide_id(pb) { return out; }
        let bc = previous_clip(uv,bd);
        if bc.w <= 1e-6 { return out; }
        // Background and foreground must agree on reprojection. Reject
        // parallax rather than blending a background from another ray.
        if length((clip_uv(bc)-prev_uv)*dims) > 1.0 ||
           !depth_matches(bc.z/bc.w,textureLoad(old_back_depth,q,0)) { return out; }
    }
    let old = textureLoad(previous_raw,q,0);
    let delta = dot(cur.rgb-old.rgb,vec3f(0.2126,0.7152,0.0722));
    let flipped = take_front != prev_take_front;
    let luminance = max(dot(max(cur.rgb,old.rgb),vec3f(0.2126,0.7152,0.0722)),0.01);
    if !flipped && abs(delta) > max(0.05,0.35*luminance) { return out; }
    out.color = vec4f((cur.rgb+old.rgb)*0.5,cur.a);
    out.pair = vec4f(luma,clamp(denoise_luma(old.rgb),0.0,65504.0),covered,f32(prev_take_front));
    out.diagnostics = vec4f(denoise_coverage_variance(a,true),1.0,0.0,a);
    return out;
}


// Stable strict resolve: the alpha rank is fixed and only the visible surface
// is reprojected. No hidden-layer reconstruction is claimed. The third MRT
// is the coverage fallback (invalid/zero sample count), not paired luminance.
@fragment
fn fs_dither_stable(in: VsOut) -> ResolveOut {
    let dims = vec2f(textureDimensions(current_hdr));
    let p = vec2i(in.pos.xy);
    let uv = (vec2f(p) + 0.5) / dims;
    let cur = textureLoad(current_hdr, p, 0);
    var out: ResolveOut;
    out.color = cur;
    out.diagnostics = vec4f(0.0, 0.0, 1.0, 1.0);
    out.pair = vec4f(1.0, 1.0, 0.0, 0.0);
    if frame.dither.w < 2.5 { return out; }
    let depth = textureLoad(actual_depth, p, 0);
    let clip = previous_clip(uv, depth);
    if clip.w <= 1e-6 { return out; }
    let velocity = textureLoad(front_motion, p, 0).xy;
    let prev_uv = select(clip_uv(clip), uv - velocity * vec2f(0.5,-0.5), depth < 1.0);
    if !inside(prev_uv) { return out; }
    let q = vec2i(prev_uv * dims);
    if textureLoad(current_mask, p, 0).x != textureLoad(previous_mask, q, 0).x {
        return out;
    }
    if !depth_matches(clip.z/clip.w, textureLoad(old_front_depth,q,0)) {
        return out;
    }
    let old = textureLoad(previous_raw, q, 0);
    let delta = abs(dot(cur.rgb-old.rgb,vec3f(0.2126,0.7152,0.0722)));
    let luminance = max(dot(max(cur.rgb,old.rgb),vec3f(0.2126,0.7152,0.0722)),0.01);
    if delta > max(0.05,0.35*luminance) { return out; }
    out.color = vec4f((cur.rgb+old.rgb)*0.5,cur.a);
    out.diagnostics = vec4f(0.0,1.0,0.0,1.0);
    return out;
}

// A volume segment describes an affine operator on the *current* background:
// outgoing RGB = L + (1 - opacity) * background. Never cache composited scene RGB.
struct VolumeSegmentRecord {
    @location(0) transport: vec4f,
    @location(1) witness: vec2u,
}
@group(2) @binding(0) var<uniform> segment_epoch: vec4u;
@group(2) @binding(1) var segment_transport: texture_2d<f32>;
@group(2) @binding(2) var segment_witness: texture_2d<u32>;

// The depth texture is WebGPU's ascending [0,1] opaque depth; 1 is sky in
// volume_clipped_end. Normalized nonnegative float bits need only 30 bits.
// A partial interval is exact; only a proven empty/full segment gets a bound.
const VOLUME_DEPTH_MASK: u32 = 0x3fffffffu;
const VOLUME_AT_LEAST: u32 = 0x40000000u;
const VOLUME_AT_MOST: u32 = 0x80000000u;
const VOLUME_ALWAYS: u32 = 0xc0000000u;
const VOLUME_NEVER: u32 = 0xffffffffu;
fn volume_depth_witness(ray: VolumeRay, d: f32) -> u32 {
    let bits = bitcast<u32>(d);
    if (bits > 0x3f800000u) { return VOLUME_NEVER; }
    // Perspective linear_depth is monotone: positive product divided by a
    // non-increasing positive denominator. Sky can only increase the clamped end.
    // Avoid assuming anything about rounding in ortho mix(), reversed Z, an
    // infinite far plane or a malformed projection: those get exact bits only.
    if (!(frame.gi_accum.w < 0.5 && frame.misc.x >= 1e-5 && frame.misc.y > frame.misc.x
          && frame.misc.x * frame.misc.y < 3.4e38 && ray.scale > 0.0
          && frame.misc.y * ray.scale < 3.4e38 && abs(ray.limit) < 3.4e38
          && abs(ray.start) < 3.4e38)) { return bits; }
    if (ray.limit <= ray.start) { return VOLUME_ALWAYS; }
    let end = volume_clipped_end(ray.limit, ray.scale, d);
    let full = end == ray.limit;
    if (!full && !(end <= ray.start)) { return bits; }
    // Keep an endpoint which we have actually evaluated and certified. Twelve
    // iterations only tighten coverage; fewer iterations cannot create a hit.
    var lo = select(d, 0.0, full);
    var hi = select(1.0, d, full);
    for (var i = 0; i < 12; i++) {
        let middle = (lo + hi) * 0.5;
        let clipped = volume_clipped_end(ray.limit, ray.scale, middle);
        if (select(clipped <= ray.start, clipped < ray.limit, full)) {
            lo = middle;
        } else {
            hi = middle;
        }
    }
    return select(VOLUME_AT_MOST | bitcast<u32>(lo), VOLUME_AT_LEAST | bitcast<u32>(hi), full);
}
fn volume_depth_matches(w: u32, d: f32) -> bool {
    let bits = bitcast<u32>(d);
    if (bits > 0x3f800000u) { return false; }
    let bound = w & VOLUME_DEPTH_MASK;
    switch w >> 30u {
        case 0u: { return bits == bound; }
        case 1u: { return bits >= bound; }
        case 2u: { return bits <= bound; }
        default: { return w == VOLUME_ALWAYS; }
    }
}

@fragment
fn fs_segment_record(in: VsOut) -> VolumeSegmentRecord {
    let pix = vec2i(in.pos.xy);
    let depth = textureLoad(g_depth, pix, 0);
    let ray = volume_ray(in);
    return VolumeSegmentRecord(volume_integrate(in, pix, depth, ray).color,
                               vec2u(volume_depth_witness(ray,depth), segment_epoch.x));
}

@fragment
fn fs_segment_apply(in: VsOut) -> VolumeOut {
    let pix = vec2i(in.pos.xy);
    let depth = textureLoad(g_depth, pix, 0);
    let witness = textureLoad(segment_witness, pix, 0).xy;
    if (witness.y == segment_epoch.x && volume_depth_matches(witness.x,depth)) {
        let v = textureLoad(segment_transport, pix, 0);
        return VolumeOut(v, v.a);
    }
    return volume_integrate(in, pix, depth, volume_ray(in));
}

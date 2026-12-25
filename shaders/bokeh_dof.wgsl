// Cinematic thin-lens DoF, in linear HDR. All radii are full-resolution pixels.
// A foreground footprint is not a request to blur the background behind it.
struct Lens {
    optics: vec4f, // signed CoC multiplier in px, focus m, max radius px, sample count
    clips: vec4f,  // near m, far m, orthographic, last pyramid mip
    taps: array<vec4f, 64>, // (reversed aperture.xy, normalized radius, unused)
}
@group(0) @binding(0) var<uniform> lens: Lens;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var depth: texture_depth_2d;
@group(0) @binding(3) var near_layer: texture_2d<f32>;
@group(0) @binding(4) var far_layer: texture_2d<f32>;
@group(0) @binding(5) var radii: texture_2d<f32>;
@group(0) @binding(6) var tiles: texture_2d<f32>;
@group(0) @binding(7) var linear_sampler: sampler;

@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}
fn signed_coc(pixel: vec2i) -> f32 {
    let z = textureLoad(depth, pixel, 0);
    let n = lens.clips.x;
    let f = lens.clips.y;
    // Calculate inverse view depth directly to avoid cancellation at the far clip.
    var inv_z = mix(1.0 / n, 1.0 / f, z);
    if lens.clips.z > 0.5 { inv_z = 1.0 / mix(n, f, z); }
    return clamp(lens.optics.x * (1.0 - lens.optics.y * inv_z), -lens.optics.z, lens.optics.z);
}
struct Layers {
    @location(0) near: vec4f,
    @location(1) far: vec4f,
    @location(2) radii: vec4f,
}
@fragment fn fs_classify(@builtin(position) pos: vec4f) -> Layers {
    let p = vec2i(pos.xy) * 2;
    let size = vec2i(textureDimensions(source));
    var a = vec4f(0); var b = vec4f(0); var r = vec4f(0); var count = 0.0;
    for (var y=0; y<2; y++) { for (var x=0; x<2; x++) {
        let q = p + vec2i(x,y);
        if any(q >= size) { continue; }
        let c = vec4f(textureLoad(source, q, 0).rgb, 1);
        let s = signed_coc(q);
        let near_w = smoothstep(0.5, 1.5, -s);
        a += c * near_w; b += c * (1.-near_w);
        r = vec4f(max(r.xy, vec2f(-s,s)), r.zw + vec2f(max(-s,0.) * near_w, max(s,0.) * (1.-near_w)));
        count += 1.0;
    }}
    return Layers(a/count, b/count, vec4f(r.xy,r.zw/count));
}
// Low-pass the shape-separated HDR colors. Minification footprints in a wide
// aperture therefore integrate an isolated HDR emitter rather than sparsely alias it.
@fragment fn fs_down(@builtin(position) pos: vec4f) -> Layers {
    let p = vec2i(pos.xy) * 2;
    let n = vec2i(textureDimensions(radii));
    let out_size = max(n / 2, vec2i(1));
    // The final mip pixel absorbs the odd source row/column.
    let stop = select(p+2, n, vec2i(pos.xy) == out_size-1);
    var a = vec4f(0); var b = vec4f(0); var r = vec4f(0);
    for (var y=p.y; y<stop.y; y++) { for (var x=p.x; x<stop.x; x++) {
        let q = vec2i(x,y);
        a += textureLoad(near_layer,q,0); b += textureLoad(far_layer,q,0);
        let m = textureLoad(radii,q,0);
        r = vec4f(max(r.xy,m.xy),r.zw+m.zw);
    }}
    let area = f32((stop.x-p.x)*(stop.y-p.y));
    return Layers(a/area, b/area, vec4f(r.xy,r.zw/area));
}
// Conservative reach of the near field per 16x16 full-resolution tile.
// Blocks whose nearest edge cannot reach this tile do not expand its search.
@fragment fn fs_tiles(@builtin(position) pos: vec4f) -> @location(0) vec2f {
    let block = 2 << u32(lens.clips.w);
    let n = vec2i(textureDimensions(radii));
    let lo = vec2i(pos.xy) * 16;
    let hi = lo + 16;
    let pad = i32(ceil(lens.optics.z)) + 2;
    let start = clamp((lo-pad) / block-1, vec2i(0), n-1);
    let end = clamp((hi+pad) / block, vec2i(0), n-1);
    var max_r = 0.0; var has_back = 0.0;
    for (var y=start.y; y<=end.y; y++) { for (var x=start.x; x<=end.x; x++) {
        let q = vec2i(x,y);
        let a = q*block;
        let b = a+block+select(vec2i(0),vec2i(block),q==n-1);
        let offset = vec2f(max(max(lo-b, a-hi),vec2i(0)));
        has_back = max(has_back,textureLoad(far_layer,q,0).a);
        let r = textureLoad(radii,q,0).r;
        if dot(offset,offset) <= (r+2.0)*(r+2.0) { max_r = max(max_r,r); }
    }}
    return vec2f(max_r,has_back);
}
struct Gather { @location(0) near: vec4f, @location(1) far: vec4f, }
@fragment fn fs_gather(@builtin(position) pos: vec4f) -> Gather {
    let size = vec2f(textureDimensions(radii));
    let uv = pos.xy / size;
    let px = vec2i(pos.xy);
    let tile = textureLoad(tiles, px / 8, 0).rg;
    let bound = tile.x;
    let local = textureLoad(radii,px,0).rg;
    let step_uv = 0.5 / size;
    let count = u32(lens.optics.w);
    let step_px = 0.5 / sqrt(f32(count));
    let near_lod = clamp(log2(max(1.0,bound*step_px)),0.0,lens.clips.w);
    // Fill the disoccluded background behind a thin foreground silhouette,
    // from available non-near samples. Hidden geometry cannot be recovered.
    let fill_back = local.x > 0.5 && tile.y > 0.0;
    let far_radius = max(local.y,select(0.0,local.x,fill_back));
    let far_lod = clamp(log2(max(1.0,far_radius*step_px)),0.0,lens.clips.w);
    var near_sum = vec4f(0); var far_sum = vec4f(0);
    if bound > 0.5 {
        for (var i=0u; i<count; i++) {
            let tap = lens.taps[i]; let coord = uv + tap.xy * bound * step_uv;
            let layer = textureSampleLevel(near_layer,linear_sampler,coord,near_lod);
            let source_r = textureSampleLevel(radii,linear_sampler,coord,near_lod).b / max(layer.a,1e-6);
            let aperture = smoothstep(-0.75,0.75,source_r-tap.z*bound);
            let area = bound/max(source_r,1.0);
            let weight = aperture * min(area*area, f32(count));
            near_sum += layer*weight;
        }
    }
    if far_radius > 0.5 {
        for (var i=0u; i<count; i++) {
            let tap = lens.taps[i]; let coord = uv + tap.xy * far_radius * step_uv;
            let layer = textureSampleLevel(far_layer,linear_sampler,coord,far_lod);
            var weight = 1.0;
            if !fill_back {
                let source_r = textureSampleLevel(radii,linear_sampler,coord,far_lod).a / max(layer.a,1e-6);
                weight = smoothstep(-0.75,0.75,source_r-tap.z*far_radius);
            }
            far_sum += layer*weight;
        }
    }
    // Premultiplied layers are bilinearly reconstructed at full resolution.
    let opacity = clamp(near_sum.a/f32(count),0.0,1.0);
    return Gather(vec4f(near_sum.rgb * (opacity/max(near_sum.a,1e-6)),opacity),
                  far_sum / f32(count));
}
@fragment fn fs_resolve(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy); let s = signed_coc(p);
    let original = textureLoad(source,p,0);
    // Match position of the 2x2 classifier (including a partial last block).
    let uv = pos.xy * (0.5 / vec2f(textureDimensions(near_layer)));
    let far = textureSampleLevel(far_layer,linear_sampler,uv,0);
    let near = textureSampleLevel(near_layer,linear_sampler,uv,0);
    var base = original.rgb;
    if far.a > 1e-5 {
        base = mix(base,far.rgb/far.a,smoothstep(0.5,2.0,abs(s)));
    }
    return vec4f(base*(1.0-near.a)+near.rgb,original.a);
}

// UI atlas + per-quad GlassPanel. GlassPanel samples the already sharpened
// LDR scene; no framebuffer readback, no feedback from ui_overlay.
// Premultiplied-alpha output matches ui_overlay / final blit.
struct UiVertOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) extra: vec2f,
    @location(3) effect: vec4f,
    @location(4) scene_uv: vec2f,
}

@vertex
fn vs_ui(
    @location(0) pos: vec2f,
    @location(1) uv: vec2f,
    @location(2) color: vec4f,
    @location(3) extra: vec2f,
    @location(4) effect: vec4f,
) -> UiVertOut {
    var out: UiVertOut;
    out.pos = vec4f(pos, 0.0, 1.0);
    out.uv = uv;
    out.color = color;
    out.extra = extra;
    out.effect = effect;
    // Vertex pos has already been transformed to NDC by the upload stage.
    out.scene_uv = vec2f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5);
    return out;
}

@group(0) @binding(0) var atlas_tex: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;
// Same image as blit_to_swapchain: manual sRGB-encoded Rgba8Unorm sharpened.
@group(0) @binding(2) var scene_tex: texture_2d<f32>;

fn median3(a: f32, b: f32, c: f32) -> f32 {
    return max(min(a, b), min(max(a, b), c));
}

fn srgb_to_linear(c: vec3f) -> vec3f {
    let v = clamp(c, vec3f(0.0), vec3f(1.0));
    let lo = v / 12.92;
    let hi = pow((v + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(lo, hi, v > vec3f(0.04045));
}

fn glass_scene(uv: vec2f) -> vec3f {
    return srgb_to_linear(textureSampleLevel(
        scene_tex, atlas_sampler, clamp(uv, vec2f(0.0), vec2f(1.0)), 0.0
    ).rgb);
}

// Analytic SDF for a rounded rectangle. All distances are in screen pixels;
// derivatives translate local 0..1 UVs to the actual rect size (including
// UI designer zoom).
fn rounded_distance(local_uv: vec2f, dimensions: vec2f, radius: f32) -> f32 {
    let half_dim = dimensions * 0.5;
    let r = clamp(radius, 0.0, min(half_dim.x, half_dim.y));
    let q = abs((local_uv - vec2f(0.5)) * dimensions) - (half_dim - vec2f(r));
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_ui(in: UiVertOut) -> @location(0) vec4f {
    // Derivatives must be evaluated before the non-uniform glass branch.
    let local_scale = vec2f(
        1.0 / max(length(vec2f(dpdx(in.uv.x), dpdy(in.uv.x))), 1e-6),
        1.0 / max(length(vec2f(dpdx(in.uv.y), dpdy(in.uv.y))), 1e-6)
    );
    let pixel_uv = vec2f(
        max(length(vec2f(dpdx(in.scene_uv.x), dpdy(in.scene_uv.x))), 1e-6),
        max(length(vec2f(dpdx(in.scene_uv.y), dpdy(in.scene_uv.y))), 1e-6)
    );
    if (in.extra.x > 1.5) {
        // effect: [corner radius, refract px, border width px, border alpha]
        // extra:  [2, blur radius px]. Color alpha = tint strength.
        let distance = rounded_distance(in.uv, local_scale, in.effect.x);
        let outer = clamp(0.5 - distance, 0.0, 1.0);
        let inner = clamp(0.5 - distance - clamp(in.effect.z, 0.0, 8.0), 0.0, 1.0);
        let border = (outer - inner) * clamp(in.effect.w, 0.0, 1.0);
        let glass_normal = (in.uv - vec2f(0.5)) * 2.0;
        let displaced_uv = in.scene_uv
            + glass_normal * (clamp(in.effect.y, 0.0, 8.0) * pixel_uv);
        let blur_px = clamp(in.extra.y, 0.0, 32.0);
        var backdrop = glass_scene(displaced_uv);
        if (blur_px > 0.25) {
            // Fixed 5x5 Gaussian kernel, weights sum to one. No temporally
            // accumulated data: changes to the underlying scene are immediate.
            let kernel = array<f32, 5>(0.0625, 0.25, 0.375, 0.25, 0.0625);
            let tap_uv = pixel_uv * blur_px * 0.5;
            var sum = vec3f(0.0);
            for (var y: i32 = -2; y <= 2; y = y + 1) {
                for (var x: i32 = -2; x <= 2; x = x + 1) {
                    let sample_uv = displaced_uv + vec2f(f32(x), f32(y)) * tap_uv;
                    sum += glass_scene(sample_uv) * kernel[u32(x + 2)] * kernel[u32(y + 2)];
                }
            }
            backdrop = sum;
        }
        let tinted = mix(backdrop, clamp(in.color.rgb, vec3f(0.0), vec3f(1.0)),
                         clamp(in.color.a, 0.0, 1.0));
        // Thin light catching rim. Coverage is premultiplied for AA.
        let final_color = mix(tinted, vec3f(1.0), border);
        return vec4f(final_color * outer, outer);
    }

    let t = textureSampleLevel(atlas_tex, atlas_sampler, in.uv, 0.0);
    var a: f32;
    var rgb: vec3f;
    if (in.extra.x > 0.5) {
        let m = median3(t.r, t.g, t.b);
        a = clamp((m - 0.5) * in.extra.y + 0.5, 0.0, 1.0) * in.color.a;
        rgb = in.color.rgb;
    } else {
        a = t.a * in.color.a;
        rgb = t.rgb * in.color.rgb;
    }
    return vec4f(rgb * a, a);
}

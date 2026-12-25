struct Controls {
    // strength, shadows, highlights, detail retention
    control: vec4f,
    // maximum EV, safe representable channel maximum
    limits: vec4f,
}
@group(0) @binding(0) var hdr: texture_2d<f32>;
@group(0) @binding(1) var<storage, read> guide: array<vec4f>;
@group(0) @binding(2) var<storage, read> reference: array<f32>;
@group(0) @binding(3) var<uniform> params: Controls;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let v = array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3));
    return vec4f(v[i], 0, 1);
}

@fragment
fn resolve(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let size = textureDimensions(hdr);
    let p = vec2u(pos.xy);
    let color = textureLoad(hdr, p, 0);
    let luma = dot(max(color.rgb, vec3f(0)), vec3f(0.2126,0.7152,0.0722));
    let y = log2(clamp(luma, 0.0000152587890625, 65504.0));
    let dim = (size + 31u) / 32u;
    let grid = pos.xy / 32.0 - 0.5;
    let origin = vec2i(floor(grid));
    let f = fract(grid);
    // Joint bilateral upsample; range weights keep a sharp radiance edge
    // independent of its position relative to the 32-pixel grid.
    var sum = 0.0;
    var weight = 0.0;
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let at = vec2u(clamp(origin + vec2i(i,j), vec2i(0), vec2i(dim)-1));
            let tile = guide[at.y * dim.x + at.x];
            let diff = tile.xy - y;
            let w = exp2(-1.5 * diff * diff) * vec2f(1.0-tile.z, tile.z)
                * select(1.0-f.x, f.x, i==1) * select(1.0-f.y, f.y, j==1);
            sum += dot(w, tile.xy);
            weight += w.x + w.y;
        }
    }
    // A subpixel highlight with no matching population uses its own guide.
    // The tiny continuous center weight avoids an unstable 0/0 branch.
    let base = (sum + 0.0001 * y) / (weight + 0.0001);
    let delta = reference[0] - base;
    let c = params.control;
    let compression = delta * select(c.z, c.y, delta >= 0.0);
    let stops = clamp(c.x * (compression + (c.w-1.0)*(y-base)), -params.limits.x, params.limits.x);
    // Algebraically neutral flat frames must also be bit-exact on FP16 targets
    // whose render conversion can truncate a sub-ULP negative correction.
    if abs(stops) < 0.00004 { return color; }
    let peak = max(color.r, max(color.g, color.b));
    let gain = min(exp2(stops), max(1.0, params.limits.y / max(peak, 0.0000152587890625)));
    return vec4f(color.rgb * gain, color.a);
}
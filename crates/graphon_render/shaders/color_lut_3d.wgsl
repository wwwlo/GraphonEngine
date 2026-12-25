// Both display textures contain already encoded values. No additional transfer curve.
@group(0) @binding(0) var source : texture_2d<f32>;
@group(0) @binding(1) var cube : texture_3d<f32>;
@group(0) @binding(2) var linear_clamp : sampler;
struct Params {
    domain_min_amount : vec4f,
    inv_span : vec4f,
}
@group(0) @binding(3) var<uniform> params : Params;

@vertex fn vs_fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = array<vec2f,3>(vec2f(-1., -1.), vec2f(3., -1.), vec2f(-1., 3.));
    return vec4f(p[i], 0., 1.);
}
@fragment fn fs_grade(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let src = textureLoad(source, vec2i(pos.xy), 0);
    let coord = clamp((src.rgb - params.domain_min_amount.xyz) * params.inv_span.xyz,
                      vec3f(0.), vec3f(1.));
    let n = vec3f(textureDimensions(cube));
    // Lattice endpoints are the centers of the first/last voxels, not their outer edges.
    let lattice = coord * (n - 1.);
    var color : vec3f;
    if n.x <= 8. {
        // GPU filtering weights can have only eight fractional bits. On a
        // small grading lattice that distorts even an RGB swizzle by several
        // 10-bit display codes. Use float weights for these tiny tables.
        let a = vec3i(floor(lattice));
        let b = min(a + vec3i(1), vec3i(n) - vec3i(1));
        let t = fract(lattice);
        let z0 = mix(mix(textureLoad(cube,a,0).rgb,
                         textureLoad(cube,vec3i(b.x,a.y,a.z),0).rgb,t.x),
                     mix(textureLoad(cube,vec3i(a.x,b.y,a.z),0).rgb,
                         textureLoad(cube,vec3i(b.x,b.y,a.z),0).rgb,t.x),t.y);
        let z1 = mix(mix(textureLoad(cube,vec3i(a.x,a.y,b.z),0).rgb,
                         textureLoad(cube,vec3i(b.x,a.y,b.z),0).rgb,t.x),
                     mix(textureLoad(cube,vec3i(a.x,b.y,b.z),0).rgb,
                         textureLoad(cube,b,0).rgb,t.x),t.y);
        color = mix(z0,z1,t.z);
    } else {
        color = textureSampleLevel(cube, linear_clamp, (lattice + .5) / n, 0.).rgb;
    }
    return vec4f(mix(src.rgb, color, params.domain_min_amount.w), src.a);
}

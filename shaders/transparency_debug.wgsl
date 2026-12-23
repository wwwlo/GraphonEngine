// Renderer-owned inspection of the data produced by forward transparency.
struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) @interpolate(flat) kind: u32,
}

@vertex fn vs_fullscreen(@builtin(vertex_index) ix:u32, @builtin(instance_index) kind:u32) -> Vertex {
    let uv = vec2f(f32((ix << 1u) & 2u), f32(ix & 2u));
    return Vertex(vec4f(uv * 2.0 - 1.0, 0.0, 1.0), kind);
}
@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var opaque: texture_depth_2d;
@group(0) @binding(2) var transparent: texture_depth_2d;
@group(0) @binding(3) var before_layer: texture_2d<f32>;

fn display_hdr(linear: vec3f) -> vec3f {
    let x = max(linear, vec3f(0.0));
    let mapped = x / (1.0 + x);
    return select(1.055 * pow(mapped, vec3f(1.0 / 2.4)) - 0.055, 12.92 * mapped, mapped <= vec3f(0.0031308));
}
@fragment fn fs_present(in: Vertex) -> @location(0) vec4f {
    let p = vec2i(in.position.xy);
    let s = textureLoad(source, p, 0);
    var rgb: vec3f;
    switch in.kind {
        case 0u: { rgb = vec3f(clamp(s.a, 0.0, 1.0)); }
        case 1u: {
            let t = textureLoad(transparent, p, 0);
            let d = textureLoad(opaque, p, 0);
            if t < 1.0 {
                rgb = select(vec3f(1.0,0.0,0.0), vec3f(0.0,1.0,0.0), t < d);
                if abs(t-d) <= 0.0000001 { rgb = vec3f(1.0,1.0,0.0); }
            }
        }
        case 2u: { rgb = vec3f(1.0,0.45,0.0) * clamp(s.a, 0.0, 1.0); }
        case 3u: { rgb = vec3f(0.0,0.8,1.0) * clamp(s.a, 0.0, 1.0); }
        default: { rgb = display_hdr(s.rgb); }
    }
    return vec4f(rgb, 1.0);
}
@fragment fn fs_difference(in: Vertex) -> @location(0) vec4f {
    let p = vec2i(in.position.xy);
    return vec4f(abs(textureLoad(source,p,0).rgb - textureLoad(before_layer,p,0).rgb), 0.0);
}

@fragment fn fs_path_hybrid(in: Vertex) -> @location(0) vec4f {
    let a=clamp(textureLoad(source,vec2i(in.position.xy),0).a,0.0,1.0);
    return vec4f(vec3f(0.65,0.25,1.0)*a,1.0);
}
@fragment fn fs_path_overflow(in: Vertex) -> @location(0) vec4f {
    let a=clamp(textureLoad(source,vec2i(in.position.xy),0).a,0.0,1.0);
    return vec4f(vec3f(1.0,0.1,0.2)*a,1.0);
}

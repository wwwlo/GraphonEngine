// Padded power-of-two hierarchy: empty cells are (1,0); sky is not an occluder.
@group(0) @binding(0) var source_depth: texture_depth_2d;
@group(0) @binding(1) var seed_out: texture_storage_2d<rg32float, write>;
@group(0) @binding(2) var previous: texture_2d<f32>;
@group(0) @binding(3) var down_out: texture_storage_2d<rg32float, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_seed(@builtin(global_invocation_id) gid: vec3u) {
    if (any(gid.xy >= textureDimensions(seed_out))) { return; }
    var bounds = vec2f(1.0, 0.0);
    if (all(gid.xy < textureDimensions(source_depth))) {
        let d = textureLoad(source_depth, gid.xy, 0);
        if (d < 1.0) { bounds = vec2f(d); }
    }
    textureStore(seed_out, gid.xy, vec4f(bounds, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_down(@builtin(global_invocation_id) gid: vec3u) {
    if (any(gid.xy >= textureDimensions(down_out))) { return; }
    let size = textureDimensions(previous);
    var bounds = vec2f(1.0, 0.0);
    for (var y = 0u; y < 2u; y += 1u) {
        for (var x = 0u; x < 2u; x += 1u) {
            let at = gid.xy * 2u + vec2u(x, y);
            if (all(at < size)) {
                let b = textureLoad(previous, at, 0).rg;
                if (b.x <= b.y) {
                    bounds = vec2f(min(bounds.x, b.x), max(bounds.y, b.y));
                }
            }
        }
    }
    textureStore(down_out, gid.xy, vec4f(bounds, 0.0, 0.0));
}

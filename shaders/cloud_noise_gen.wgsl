// Periodic cloud noise generation keyed by seed. Runs once per seed change.
// @group(0) b0 = seed params, b1 = 64^3 shape texture, b2 = 256^2 coverage texture.

struct NoiseParams {
    seed: vec4u,
};

@group(0) @binding(0) var<uniform> nparams: NoiseParams;
@group(0) @binding(1) var dst3d: texture_storage_3d<rgba8unorm, write>;
@group(0) @binding(2) var dst2d: texture_storage_2d<rgba8unorm, write>;

fn n_hash_u(x: u32) -> u32 {
    var v = x * 747796405u + 2891336453u;
    v = ((v >> ((v >> 28u) + 4u)) ^ v) * 277803737u;
    return (v >> 22u) ^ v;
}

fn n_hash3(x: i32, y: i32, z: i32, seed: u32) -> f32 {
    let h = n_hash_u((bitcast<u32>(x) * 73856093u) ^ (bitcast<u32>(y) * 19349663u) ^ (bitcast<u32>(z) * 83492791u) ^ (seed * 2654435761u));
    return f32(h & 0xFFFFFFu) / 16777216.0;
}

fn n_wrap(v: i32, p: i32) -> i32 {
    return ((v % p) + p) % p;
}

// Periodic 3D value noise: `period` integer cells per tile -> seamless Repeat.
fn n_value3(p: vec3f, period: i32, seed: u32) -> f32 {
    let i = vec3i(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let x0 = n_wrap(i.x, period);
    let x1 = n_wrap(i.x + 1, period);
    let y0 = n_wrap(i.y, period);
    let y1 = n_wrap(i.y + 1, period);
    let z0 = n_wrap(i.z, period);
    let z1 = n_wrap(i.z + 1, period);
    let c000 = n_hash3(x0, y0, z0, seed);
    let c100 = n_hash3(x1, y0, z0, seed);
    let c010 = n_hash3(x0, y1, z0, seed);
    let c110 = n_hash3(x1, y1, z0, seed);
    let c001 = n_hash3(x0, y0, z1, seed);
    let c101 = n_hash3(x1, y0, z1, seed);
    let c011 = n_hash3(x0, y1, z1, seed);
    let c111 = n_hash3(x1, y1, z1, seed);
    let a = mix(mix(c000, c100, u.x), mix(c010, c110, u.x), u.y);
    let b = mix(mix(c001, c101, u.x), mix(c011, c111, u.x), u.y);
    return mix(a, b, u.z);
}

fn n_hash2(x: i32, y: i32, seed: u32) -> f32 {
    return n_hash3(x, y, 19, seed);
}

fn n_value2(p: vec2f, period: i32, seed: u32) -> f32 {
    let i = vec2i(floor(p));
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let x0 = n_wrap(i.x, period);
    let x1 = n_wrap(i.x + 1, period);
    let y0 = n_wrap(i.y, period);
    let y1 = n_wrap(i.y + 1, period);
    let a = mix(n_hash2(x0, y0, seed), n_hash2(x1, y0, seed), u.x);
    let b = mix(n_hash2(x0, y1, seed), n_hash2(x1, y1, seed), u.x);
    return mix(a, b, u.y);
}

@compute @workgroup_size(8, 8)
fn cs_cloud_shape3d(@builtin(global_invocation_id) id: vec3u) {
    if any(id >= vec3u(64u, 64u, 64u)) {
        return;
    }
    let uvw = (vec3f(id) + 0.5) / 64.0;
    let s = nparams.seed.x;
    let r = n_value3(uvw * 4.0, 4, s + 1u);
    let g = n_value3(uvw * 8.0, 8, s + 101u);
    let b = n_value3(uvw * 16.0, 16, s + 211u);
    let a = n_value3(uvw * 32.0, 32, s + 307u);
    textureStore(dst3d, id, vec4f(r, g, b, a));
}

@compute @workgroup_size(8, 8)
fn cs_cloud_cov2d(@builtin(global_invocation_id) id: vec3u) {
    if any(id.xy >= vec2u(256u, 256u)) {
        return;
    }
    let uv = (vec2f(id.xy) + 0.5) / 256.0;
    let s = nparams.seed.x + 977u;
    let n = 0.5 * n_value2(uv * 4.0, 4, s)
          + 0.25 * n_value2(uv * 8.0, 8, s + 3u)
          + 0.125 * n_value2(uv * 16.0, 16, s + 7u)
          + 0.0625 * n_value2(uv * 32.0, 32, s + 13u)
          + 0.0625 * n_value2(uv * 64.0, 64, s + 29u);
    textureStore(dst2d, vec2i(id.xy), vec4f(n, n, n, 1.0));
}

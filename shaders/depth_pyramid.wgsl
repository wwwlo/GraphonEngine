// Пирамида глубины (этап 34b, debug DepthPyramid; с 34f — источник GTAO):
// сид уровня 0 из главной глубины, дальше MIN-даунсемпл 2×2 (ближайшая
// глубина окна — сохраняет окклюдеры для горизонтов GTAO; для debug-вида
// это «ближайшая поверхность»). R32Float, потому что r16float — не
// storage-формат WebGPU; нефильтруемость не мешает: читается textureLoad'ом
// фиксированного мипа. Биндинги 0/1 — сид, 2/3 — даунсемпл (разные типы
// источника: texture_depth_2d vs texture_2d<f32> — два лейаута, два
// пайплайна).

@group(0) @binding(0) var seed_src: texture_depth_2d;
@group(0) @binding(1) var seed_dst: texture_storage_2d<r32float, write>;

@group(0) @binding(2) var down_src: texture_2d<f32>;
@group(0) @binding(3) var down_dst: texture_storage_2d<r32float, write>;

@compute @workgroup_size(8, 8, 1)
fn cs_seed(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(seed_dst);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    let d = textureLoad(seed_src, gid.xy, 0);
    textureStore(seed_dst, gid.xy, vec4f(d, 0.0, 0.0, 0.0));
}

@compute @workgroup_size(8, 8, 1)
fn cs_downsample(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(down_dst);
    if (gid.x >= dims.x || gid.y >= dims.y) {
        return;
    }
    // 2×2 окна предыдущего мипа; OOB-тапы (нечётные размеры) дают 1.0 (небо)
    // и честно проигрывают минимуму.
    let base = gid.xy * 2u;
    var d = textureLoad(down_src, base, 0);
    d = min(d, textureLoad(down_src, base + vec2u(1u, 0u), 0));
    d = min(d, textureLoad(down_src, base + vec2u(0u, 1u), 0));
    d = min(d, textureLoad(down_src, base + vec2u(1u, 1u), 0));
    textureStore(down_dst, gid.xy, d);
}

// Separate occlusion hierarchy: MAX preserves holes and background. The
// last destination texel folds an odd source tail into its footprint.
@compute @workgroup_size(8, 8, 1)
fn cs_downsample_max(@builtin(global_invocation_id) gid: vec3u) {
    let dst = textureDimensions(down_dst);
    if (any(gid.xy >= dst)) { return; }
    let src = textureDimensions(down_src);
    let lo = gid.xy * 2u;
    var hi = min(lo + vec2u(2u), src);
    if (gid.x + 1u == dst.x) { hi.x = src.x; }
    if (gid.y + 1u == dst.y) { hi.y = src.y; }
    var d = 0.0;
    for (var y = lo.y; y < hi.y; y += 1u) {
        for (var x = lo.x; x < hi.x; x += 1u) {
            d = max(d, textureLoad(down_src, vec2u(x, y), 0).x);
        }
    }
    textureStore(down_dst, gid.xy, vec4f(d, 0.0, 0.0, 0.0));
}

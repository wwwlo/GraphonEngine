// GGX-конволюция reflection-проб (Этап 4 плана «аналог HDRP»): сырой захват
// граней (mip0 слоя куб-array) → префильтрованные мипы 1..PROBE_CUBE_MIPS
// того же слоя. Estimator — тот же, что у env_spec_bake.wgsl (Hammersley +
// importance GGX по Karis, rough мипа = mip/(MIPS−1)), чтобы проба стыковалась
// с префильтрованным IBL неба. mip0 НЕ пишется — это сырой захват; чтение
// (sampled-вью mip0) и запись (storage-вью мипов 1..) идут по непересекающимся
// подресурсам одной текстуры — валидатор wgpu это разрешает.
// Константы PROBE_CUBE_* — зеркало констант на Rust (resources/layout.rs).
// textureSampleLevel (явный LOD) допустим в ветвлении — деривативы не нужны.

const PROBE_CUBE_SIZE: u32 = 128u;
const PROBE_CUBE_MIPS: u32 = 8u;
// Гладким мипам нужно больше выборок: малая мишень (солнце/лампы) при 64
// выборках систематически промахивает мимо диска (паритет env_spec).
const SAMPLES_SMOOTH: u32 = 256u;
const SAMPLES_ROUGH: u32 = 64u;

@group(0) @binding(0) var probe_src: texture_cube<f32>;
@group(0) @binding(1) var src_sampler: sampler;
@group(0) @binding(2) var out1: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(3) var out2: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(4) var out3: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(5) var out4: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(6) var out5: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(7) var out6: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(8) var out7: texture_storage_2d_array<rgba16float, write>;

// Направление из (face, uv ∈ [-1,1]²) — таблица кубмап WebGPU (v вниз):
// +X:(-z,-y), -X:(z,-y), +Y:(x,z), -Y:(x,-z), +Z:(x,-y), -Z:(-x,-y).
// Паритет с hardware-сэмплингом cube-array проверяется смоком коридора
// (отражение в полу должно совпадать с прямым видом).
fn cube_dir(face: u32, f: vec2f) -> vec3f {
    switch face {
        case 0u: { return vec3f(1.0, -f.y, -f.x); }
        case 1u: { return vec3f(-1.0, -f.y, f.x); }
        case 2u: { return vec3f(f.x, 1.0, f.y); }
        case 3u: { return vec3f(f.x, -1.0, -f.y); }
        case 4u: { return vec3f(f.x, -f.y, 1.0); }
        default: { return vec3f(-f.x, -f.y, -1.0); }
    }
}

fn hammersley(i: u32, n: u32) -> vec2f {
    var bits = i;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return vec2f(f32(i) / f32(n), f32(bits) * 2.3283064365386963e-10);
}

// Зеркало g1_smith/importance_ggx из env_spec_bake.wgsl — общий хелпер не
// выносим ради одного пасса (прецедент там же).
fn g1_smith(n_dot_x: f32, a2: f32) -> f32 {
    return 2.0 * n_dot_x / (n_dot_x + sqrt(a2 + (1.0 - a2) * n_dot_x * n_dot_x));
}

fn importance_ggx(xi: vec2f, n: vec3f, a2: f32) -> vec3f {
    let phi = 6.28318530718 * xi.x;
    let cos_th = sqrt((1.0 - xi.y) / (1.0 + (a2 - 1.0) * xi.y));
    let sin_th = sqrt(max(0.0, 1.0 - cos_th * cos_th));
    let h_local = vec3f(sin_th * cos(phi), sin_th * sin(phi), cos_th);
    let t = normalize(cross(select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.999), n));
    let b = cross(n, t);
    return t * h_local.x + b * h_local.y + n * h_local.z;
}

@compute @workgroup_size(8, 8, 1)
fn cs_probe_prefilter(@builtin(global_invocation_id) gid: vec3u) {
    let mip = gid.z / 6u;
    let face = gid.z % 6u;
    if (mip == 0u || mip >= PROBE_CUBE_MIPS) {
        return;
    }
    let size = PROBE_CUBE_SIZE >> mip;
    if (gid.x >= size || gid.y >= size) {
        return;
    }
    let f = (vec2f(gid.xy) + vec2f(0.5)) / f32(size) * 2.0 - vec2f(1.0);
    let dir = normalize(cube_dir(face, f));
    let rough = f32(mip) / f32(PROBE_CUBE_MIPS - 1u);
    let a2 = pow(max(rough, 0.045), 4.0);
    let n_samples = select(SAMPLES_SMOOTH, SAMPLES_ROUGH, mip >= 3u);

    // V = N = dir: префильтр «как видит зеркало в этом направлении»;
    // вес n·l (UE4) — как у env_spec, F/G уходит в BRDF LUT шейдинга.
    var acc = vec3f(0.0);
    var weight = 0.0;
    for (var i = 0u; i < n_samples; i++) {
        let h = importance_ggx(hammersley(i, n_samples), dir, a2);
        let l = 2.0 * dot(dir, h) * h - dir;
        let n_dot_l = dot(dir, l);
        if (n_dot_l > 0.0) {
            acc += textureSampleLevel(probe_src, src_sampler, l, 0.0).rgb * n_dot_l;
            weight += n_dot_l;
        }
    }
    let color = acc / max(weight, 1e-5);
    let pos = vec2i(gid.xy);
    switch mip {
        case 1u: { textureStore(out1, pos, i32(face), vec4f(color, 1.0)); }
        case 2u: { textureStore(out2, pos, i32(face), vec4f(color, 1.0)); }
        case 3u: { textureStore(out3, pos, i32(face), vec4f(color, 1.0)); }
        case 4u: { textureStore(out4, pos, i32(face), vec4f(color, 1.0)); }
        case 5u: { textureStore(out5, pos, i32(face), vec4f(color, 1.0)); }
        case 6u: { textureStore(out6, pos, i32(face), vec4f(color, 1.0)); }
        default: { textureStore(out7, pos, i32(face), vec4f(color, 1.0)); }
    }
}

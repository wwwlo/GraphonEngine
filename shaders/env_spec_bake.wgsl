// Спекулярный IBL (план отражений, Этап 1): бейк префильтрованной кубмапы
// окружения + BRDF LUT (split-sum, Brian Karis). Термин в шейдинге:
//   spec = env_sample(R, lod=f(rough)) * (f0*brdf.x + brdf.y) * ao
//
// Источник радианса — тот же выбор, что в sky.wgsl: equirect (HDRI или бейк
// sky-графа) при frame.sky.x > 0, иначе процедурное небо sky_radiance из
// common.wgsl — единый источник правды о цвете неба (без CPU-порта).
//
// Перебейк — только по смене хэша параметров неба (пасс env_spec на Rust);
// анимированный sky-граф живьём НЕ добейкивается (shortcut: апгрейд —
// ребейк N раз/сек, пока rough-отражения графа статичны это не заметно).
// В режиме sky-графа пасс идёт до deferred_light, т.е. читает бейк
// ПРОШЛОГО кадра — лаг один кадр, на старте графа — один кадр мусора.
//
// Константы ENV_SPEC_* — зеркало констант на Rust (dispatch/BGL); менять
// в обоих местах. Запись по мипам: storage-текстура биндит один уровень,
// поэтому каждый мип — отдельный биндинг (b2..b9), вью собираются на Rust.

#import "common.wgsl"

// Сторона кубмапы, текселей. 8 мипов: 128..1.
const ENV_SPEC_SIZE: u32 = 128u;
const ENV_SPEC_MIPS: u32 = 8u;
// Гладким мипам нужно больше выборок: солнечный диск (pow 420 в sky_radiance)
// — крошечная мишень, при 64 выборках гладкое префильтрованное зеркало
// систематически промахивает мимо диска и темнеет рядом с честным небом.
const SAMPLES_SMOOTH: u32 = 256u;
const SAMPLES_ROUGH: u32 = 64u;

// Сторона BRDF LUT (x = n·v, y = roughness; xy = A/B интеграла Karis).
const BRDF_LUT_SIZE: u32 = 64u;
const BRDF_LUT_SAMPLES: u32 = 1024u;

@group(1) @binding(0) var env_src: texture_2d<f32>;
@group(1) @binding(1) var src_sampler: sampler;
@group(1) @binding(2) var env_out0: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(3) var env_out1: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(4) var env_out2: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(5) var env_out3: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(6) var env_out4: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(7) var env_out5: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(8) var env_out6: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(9) var env_out7: texture_storage_2d_array<rgba16float, write>;
@group(1) @binding(10) var brdf_out: texture_storage_2d<rgba16float, write>;

// Направление из (face, uv ∈ [-1,1]²) — таблица кубмап WebGPU (v вниз,
// как у обычных текстур): +X:(-z,-y), -X:(z,-y), +Y:(x,z), -Y:(x,-z),
// +Z:(x,-y), -Z:(-x,-y) — u,v до нормировки в [0,1]. Паритет с hardware-
// сэмплингом кубмапы проверяется смоком металлических сфер: рассветка
// солнца в отражении должна совпадать с позицией светила на небе.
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

// Радианс источника по направлению (ветвление — как в sky.wgsl).
fn source_radiance(dir: vec3f) -> vec3f {
    if (frame.sky.x > 0.0) {
        let az = atan2(dir.z, dir.x) / 6.28318530718 + 0.5;
        let polar = acos(clamp(dir.y, -1.0, 1.0)) / 3.14159265359;
        return textureSampleLevel(env_src, src_sampler, vec2f(az, polar), 0.0).rgb
            * frame.sky.y;
    }
    // sun_scale 1.0 — как у видимого неба (sky.wgsl).
    return sky_radiance(dir, 1.0);
}

// GGX importance sampling (Karis, UE4). a2 = (rough²)².
fn hammersley(i: u32, n: u32) -> vec2f {
    var bits = i;
    bits = (bits << 16u) | (bits >> 16u);
    bits = ((bits & 0x55555555u) << 1u) | ((bits & 0xAAAAAAAAu) >> 1u);
    bits = ((bits & 0x33333333u) << 2u) | ((bits & 0xCCCCCCCCu) >> 2u);
    bits = ((bits & 0x0F0F0F0Fu) << 4u) | ((bits & 0xF0F0F0F0u) >> 4u);
    bits = ((bits & 0x00FF00FFu) << 8u) | ((bits & 0xFF00FF00u) >> 8u);
    return vec2f(f32(i) / f32(n), f32(bits) * 2.3283064365386963e-10);
}

// Зеркало g1_smith из shading.wgsl — общий хелпер в common.wgsl не выносим
// ради одного пасса (перенос тронет все импортёры shading.wgsl).
fn g1_smith(n_dot_x: f32, a2: f32) -> f32 {
    return 2.0 * n_dot_x / (n_dot_x + sqrt(a2 + (1.0 - a2) * n_dot_x * n_dot_x));
}

fn importance_ggx(xi: vec2f, n: vec3f, a2: f32) -> vec3f {
    let phi = 6.28318530718 * xi.x;
    let cos_th = sqrt((1.0 - xi.y) / (1.0 + (a2 - 1.0) * xi.y));
    let sin_th = sqrt(max(0.0, 1.0 - cos_th * cos_th));
    let h_local = vec3f(sin_th * cos(phi), sin_th * sin(phi), cos_th);
    // Тангенциальный базис вокруг n (n гарантированно ненулевой — из cube_dir
    // или константы (0,0,1) в LUT-бейке).
    let t = normalize(cross(select(vec3f(0.0, 1.0, 0.0), vec3f(1.0, 0.0, 0.0), abs(n.y) > 0.999), n));
    let b = cross(n, t);
    return t * h_local.x + b * h_local.y + n * h_local.z;
}

@compute @workgroup_size(8, 8, 1)
fn cs_env_spec(@builtin(global_invocation_id) gid: vec3u) {
    let mip = gid.z / 6u;
    let face = gid.z % 6u;
    if (mip >= ENV_SPEC_MIPS) {
        return;
    }
    let size = ENV_SPEC_SIZE >> mip;
    if (gid.x >= size || gid.y >= size) {
        return;
    }
    let f = (vec2f(gid.xy) + vec2f(0.5)) / f32(size) * 2.0 - vec2f(1.0);
    let dir = normalize(cube_dir(face, f));
    let rough = f32(mip) / f32(ENV_SPEC_MIPS - 1u);
    let a2 = pow(max(rough, 0.045), 4.0);
    let n_samples = select(SAMPLES_SMOOTH, SAMPLES_ROUGH, mip >= 3u);

    // V = N = dir: префильтр «как видит зеркало в этом направлении».
    // Вес n·l (UE4) — простой и устойчивый; F/G уходит в BRDF LUT.
    var acc = vec3f(0.0);
    var weight = 0.0;
    for (var i = 0u; i < n_samples; i++) {
        let h = importance_ggx(hammersley(i, n_samples), dir, a2);
        let l = 2.0 * dot(dir, h) * h - dir;
        let n_dot_l = dot(dir, l);
        if (n_dot_l > 0.0) {
            acc += source_radiance(l) * n_dot_l;
            weight += n_dot_l;
        }
    }
    let color = acc / max(weight, 1e-5);
    let pos = vec2i(gid.xy);
    switch mip {
        case 0u: { textureStore(env_out0, pos, i32(face), vec4f(color, 1.0)); }
        case 1u: { textureStore(env_out1, pos, i32(face), vec4f(color, 1.0)); }
        case 2u: { textureStore(env_out2, pos, i32(face), vec4f(color, 1.0)); }
        case 3u: { textureStore(env_out3, pos, i32(face), vec4f(color, 1.0)); }
        case 4u: { textureStore(env_out4, pos, i32(face), vec4f(color, 1.0)); }
        case 5u: { textureStore(env_out5, pos, i32(face), vec4f(color, 1.0)); }
        case 6u: { textureStore(env_out6, pos, i32(face), vec4f(color, 1.0)); }
        default: { textureStore(env_out7, pos, i32(face), vec4f(color, 1.0)); }
    }
}

// BRDF LUT: A = ∫(1−V·h)⁵·G·V·h/(N·h·N·v), B = ∫G·V·h/(N·h·N·v) —
// скалярная часть Френеля выносится сюда, f0 применяется в шейдинге.
@compute @workgroup_size(8, 8, 1)
fn cs_brdf_lut(@builtin(global_invocation_id) gid: vec3u) {
    if (gid.x >= BRDF_LUT_SIZE || gid.y >= BRDF_LUT_SIZE) {
        return;
    }
    let n_dot_v = (f32(gid.x) + 0.5) / f32(BRDF_LUT_SIZE);
    let rough = (f32(gid.y) + 0.5) / f32(BRDF_LUT_SIZE);
    let n = vec3f(0.0, 0.0, 1.0);
    let v = vec3f(sqrt(max(0.0, 1.0 - n_dot_v * n_dot_v)), 0.0, n_dot_v);
    let a2 = pow(max(rough, 0.045), 4.0);

    var a_acc = 0.0;
    var b_acc = 0.0;
    for (var i = 0u; i < BRDF_LUT_SAMPLES; i++) {
        let h = importance_ggx(hammersley(i, BRDF_LUT_SAMPLES), n, a2);
        let v_dot_h = clamp(dot(v, h), 0.0, 1.0);
        let l = normalize(2.0 * v_dot_h * h - v);
        let n_dot_l = clamp(l.z, 0.0, 1.0);
        let n_dot_h = clamp(h.z, 1e-5, 1.0);
        if (n_dot_l > 0.0) {
            let g = g1_smith(n_dot_l, a2) * g1_smith(n_dot_v, a2);
            let g_vis = g * v_dot_h / (n_dot_h * n_dot_v);
            a_acc += pow(1.0 - v_dot_h, 5.0) * g_vis;
            b_acc += g_vis;
        }
    }
    let inv = 1.0 / f32(BRDF_LUT_SAMPLES);
    textureStore(brdf_out, vec2i(gid.xy), vec4f(a_acc * inv, b_acc * inv, 0.0, 1.0));
}

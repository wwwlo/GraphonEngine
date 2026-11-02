// Запечённые объёмы световых проб (APV этап 1): SH L2 + трилинейная
// выборка. Декларации буферов живут тут (group(1) binding 10/11) —
// импортируют свет/GI-пассы; раскладка meta — 48 Б uniform, SH — storage
// f32 (probe_count × 27). Конвенция коэффициентов — probes/bake.rs:
// косинусное ядро свёрнуто в бейке (Ramamoorthi: l0 π, l1 2π/3, l2 π/4),
// выборка приводит иррадианс E(n) = 4π·Σ c_i·Y_i(n) — фактор ниже.
// Порядок 9 коэффициентов: [Y00, Y1-1(y), Y10(z), Y11(x), Y2-2(xy),
// Y2-1(yz), Y20(3z²-1), Y21(xz), Y22(x²-y²)].

struct ProbeMeta {
    dims: vec4f,    // xyz = число проб по осям, w = есть-ли-объём (1/0)
    origin: vec4f,  // xyz = позиция пробы (0,0,0)
    spacing: vec4f, // xyz = шаг сетки
};

@group(1) @binding(10) var<uniform> probe_meta: ProbeMeta;
@group(1) @binding(11) var<storage, read> probe_sh: array<f32>;

// 4π — компенсация дискретной проекции (1/N)·Σ против интеграла по сфере.
const PROBE_EVAL_4PI: f32 = 12.5663706;

fn probe_has_volume() -> bool {
    return probe_meta.dims.w > 0.5;
}

// Точка внутри сетки проб (граничные пробы покрывают край).
fn probe_contains(world: vec3f) -> bool {
    let g = (world - probe_meta.origin.xyz) / probe_meta.spacing.xyz;
    return all(g >= vec3f(0.0)) && all(g <= probe_meta.dims.xyz - vec3f(1.0));
}

fn probe_corner_offset(o: vec3u, nx: u32, nxy: u32) -> u32 {
    return (o.x + o.y * nx + o.z * nxy) * 27u;
}

// Иррадианс одной пробы по нормали (выборка из 27 f32 проби).
fn probe_sh2_eval(base: u32, n: vec3f) -> vec3f {
    let x = n.x;
    let y = n.y;
    let z = n.z;
    var acc = vec3f(0.0);
    acc += vec3f(probe_sh[base], probe_sh[base + 1u], probe_sh[base + 2u]) * 0.282095;
    acc += vec3f(probe_sh[base + 3u], probe_sh[base + 4u], probe_sh[base + 5u]) * (0.488603 * y);
    acc += vec3f(probe_sh[base + 6u], probe_sh[base + 7u], probe_sh[base + 8u]) * (0.488603 * z);
    acc += vec3f(probe_sh[base + 9u], probe_sh[base + 10u], probe_sh[base + 11u]) * (0.488603 * x);
    acc += vec3f(probe_sh[base + 12u], probe_sh[base + 13u], probe_sh[base + 14u]) * (1.092548 * x * y);
    acc += vec3f(probe_sh[base + 15u], probe_sh[base + 16u], probe_sh[base + 17u]) * (1.092548 * y * z);
    acc += vec3f(probe_sh[base + 18u], probe_sh[base + 19u], probe_sh[base + 20u]) * (0.315392 * (3.0 * z * z - 1.0));
    acc += vec3f(probe_sh[base + 21u], probe_sh[base + 22u], probe_sh[base + 23u]) * (1.092548 * x * z);
    acc += vec3f(probe_sh[base + 24u], probe_sh[base + 25u], probe_sh[base + 26u]) * (0.546274 * (x * x - y * y));
    return acc * PROBE_EVAL_4PI;
}

// Трилинейная выборка объёма проб: 8 углов ячейки, веса по сетке.
// Снаружи объёма — ноль (вызывающий фолбэкается на hemi-ambient).
fn probe_irradiance(world: vec3f, n: vec3f) -> vec3f {
    if (!probe_has_volume()) {
        return vec3f(0.0);
    }
    let dims = probe_meta.dims.xyz;
    let g = (world - probe_meta.origin.xyz) / probe_meta.spacing.xyz;
    if (any(g < vec3f(0.0)) || any(g > dims - vec3f(1.0))) {
        return vec3f(0.0);
    }
    let base = clamp(floor(g), vec3f(0.0), dims - vec3f(2.0));
    let f = g - base;
    let nx = u32(dims.x + 0.5);
    let nxy = nx * u32(dims.y + 0.5);
    let b = vec3u(u32(base.x + 0.5), u32(base.y + 0.5), u32(base.z + 0.5));

    let c000 = probe_sh2_eval(probe_corner_offset(b, nx, nxy), n);
    let c100 = probe_sh2_eval(probe_corner_offset(b + vec3u(1u, 0u, 0u), nx, nxy), n);
    let c010 = probe_sh2_eval(probe_corner_offset(b + vec3u(0u, 1u, 0u), nx, nxy), n);
    let c110 = probe_sh2_eval(probe_corner_offset(b + vec3u(1u, 1u, 0u), nx, nxy), n);
    let c001 = probe_sh2_eval(probe_corner_offset(b + vec3u(0u, 0u, 1u), nx, nxy), n);
    let c101 = probe_sh2_eval(probe_corner_offset(b + vec3u(1u, 0u, 1u), nx, nxy), n);
    let c011 = probe_sh2_eval(probe_corner_offset(b + vec3u(0u, 1u, 1u), nx, nxy), n);
    let c111 = probe_sh2_eval(probe_corner_offset(b + vec3u(1u, 1u, 1u), nx, nxy), n);

    let x00 = mix(c000, c100, f.x);
    let x10 = mix(c010, c110, f.x);
    let x01 = mix(c001, c101, f.x);
    let x11 = mix(c011, c111, f.x);
    let y0 = mix(x00, x10, f.y);
    let y1 = mix(x01, x11, f.y);
    return mix(y0, y1, f.z);
}

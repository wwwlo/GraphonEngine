// Запечённые объёмы световых проб (APV этап 2, мультивольюмы): SH L2 +
// трилинейная выборка с кроссфейдом на стыках боксов. Декларации буферов
// живят тут (group(1) binding 10/11) — импортируют свет/GI-пассы.
// Таблица meta — uniform (шапка + до PROBE_MAX_ENTRIES записей по 16 f32);
// shortcut: перебор записей на сэмпл — при росте сцен (сотни кирпичей)
// делать spatial hash/indirection-таблицу.
// SH всех вольюмов конкатенированы в один storage-буфер f32, у записи meta
// sh_offset — офсет первой пробы вольюма в атласе. Раскладка таблицы —
// PROBE_TABLE_BYTES в crates/graphon_render/src/probe.rs; пишется в
// stage.rs (upload_scene_assets). Конвенция коэффициентов — probes/bake.rs:
// косинусное ядро свёрнуто в бейке (Ramamoorthi: l0 π, l1 2π/3, l2 π/4),
// выборка приводит иррадианс E(n) = 4π·Σ c_i·Y_i(n) — фактор ниже.
// Порядок 9 коэффициентов: [Y00, Y1-1(y), Y10(z), Y11(x), Y2-2(xy),
// Y2-1(yz), Y20(3z²-1), Y21(xz), Y22(x²-y²)].

const PROBE_MAX_ENTRIES: u32 = 64u;

struct ProbeVolumeMeta {
    dims: vec4f,      // xyz = число проб по осям, w = 1 (запись активна)
    origin: vec4f,    // xyz = позиция пробы (0,0,0)
    spacing: vec4f,   // xyz = шаг сетки
    sh_offset: vec4f, // x = офсет первой пробы в SH-атласе (в f32)
}

struct ProbeTable {
    count: vec4f, // x = число активных вольюмов
    items: array<ProbeVolumeMeta, 64>,
}

@group(1) @binding(10) var<uniform> probe_table: ProbeTable;
@group(1) @binding(11) var<storage, read> probe_sh: array<f32>;

// 4π — компенсация дискретной проекции (1/N)·Σ против интеграла по сфере.
const PROBE_EVAL_4PI: f32 = 12.5663706;

// Ширина кроссфейда на стыке вольюмов (м): вес линейно 0→1 от ближайшей
// грани бокса внутрь. Зеркало PROBE_FADE_METERS в probe.rs.
const PROBE_FADE: f32 = 1.0;

fn probe_volume_count() -> u32 {
    return u32(probe_table.count.x + 0.5);
}

fn probe_has_volume() -> bool {
    return probe_volume_count() > 0u;
}

// Точка внутри сетки бокса мета-записи (граничные пробы покрывают край).
fn volume_contains(m: ProbeVolumeMeta, world: vec3f) -> bool {
    let g = (world - m.origin.xyz) / m.spacing.xyz;
    return all(g >= vec3f(0.0)) && all(g <= m.dims.xyz - vec3f(1.0));
}

// Точка внутри ХОТЯ БЫ ОДНОГО вольюма (ambient-ветка свет-пасса гейтит
// подмешивание проб, вне всех боксов — hemi fallback).
fn probe_contains(world: vec3f) -> bool {
    let count = probe_volume_count();
    for (var vi = 0u; vi < PROBE_MAX_ENTRIES; vi++) {
        if (vi >= count) {
            break;
        }
        if (volume_contains(probe_table.items[vi], world)) {
            return true;
        }
    }
    return false;
}

// Смещение угловой пробы в SH-атласе: (sh_offset + индекс проби) × 27.
fn probe_corner_offset(sh_offset: u32, o: vec3u, nx: u32, nxy: u32) -> u32 {
    return (sh_offset + o.x + o.y * nx + o.z * nxy) * 27u;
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

// Трилинейная выборка ОДНОГО вольюма: 8 углов ячейки, веса по сетке.
fn volume_irradiance(m: ProbeVolumeMeta, world: vec3f, n: vec3f) -> vec3f {
    let dims = m.dims.xyz;
    let g = (world - m.origin.xyz) / m.spacing.xyz;
    let base = clamp(floor(g), vec3f(0.0), dims - vec3f(2.0));
    let f = g - base;
    let nx = u32(dims.x + 0.5);
    let nxy = nx * u32(dims.y + 0.5);
    let b = vec3u(u32(base.x + 0.5), u32(base.y + 0.5), u32(base.z + 0.5));
    let sh0 = u32(m.sh_offset.x + 0.5);

    let c000 = probe_sh2_eval(probe_corner_offset(sh0, b, nx, nxy), n);
    let c100 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(1u, 0u, 0u), nx, nxy), n);
    let c010 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(0u, 1u, 0u), nx, nxy), n);
    let c110 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(1u, 1u, 0u), nx, nxy), n);
    let c001 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(0u, 0u, 1u), nx, nxy), n);
    let c101 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(1u, 0u, 1u), nx, nxy), n);
    let c011 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(0u, 1u, 1u), nx, nxy), n);
    let c111 = probe_sh2_eval(probe_corner_offset(sh0, b + vec3u(1u, 1u, 1u), nx, nxy), n);

    let x00 = mix(c000, c100, f.x);
    let x10 = mix(c010, c110, f.x);
    let x01 = mix(c001, c101, f.x);
    let x11 = mix(c011, c111, f.x);
    let y0 = mix(x00, x10, f.y);
    let y1 = mix(x01, x11, f.y);
    return mix(y0, y1, f.z);
}

// Иррадианс по ВСЕМ вольюмам, содержащим точку. Вес каждого — кроссфейд
// от расстояния до ближайшей грани его бокса (0 на границе → линейно до 1
// на глубине PROBE_FADE); сумма нормируется — у одиночного вольюма вес
// смывается делением, глубоко внутри любого = полная выборка. Перекрытие
// соседних боксов даёт плавный шов. Ни один не содержит точку — ноль
// (вызывающий фолбэкается на hemi-ambient).
fn probe_irradiance(world: vec3f, n: vec3f) -> vec3f {
    let count = probe_volume_count();
    if (count == 0u) {
        return vec3f(0.0);
    }
    var acc = vec3f(0.0);
    var wsum = 0.0;
    for (var vi = 0u; vi < PROBE_MAX_ENTRIES; vi++) {
        if (vi >= count) {
            break;
        }
        let m = probe_table.items[vi];
        let dims = m.dims.xyz;
        let g = (world - m.origin.xyz) / m.spacing.xyz;
        if (any(g < vec3f(0.0)) || any(g > dims - vec3f(1.0))) {
            continue;
        }
        // Метры до ближайшей грани бокса по осям (0 на границе).
        let inside = min(g, dims - vec3f(1.0) - g) * m.spacing.xyz;
        let w = clamp(min(inside.x, min(inside.y, inside.z)) / PROBE_FADE, 0.0, 1.0);
        if (w <= 0.0) {
            continue;
        }
        acc += volume_irradiance(m, world, n) * w;
        wsum += w;
    }
    if (wsum <= 0.0) {
        return vec3f(0.0);
    }
    return acc / wsum;
}

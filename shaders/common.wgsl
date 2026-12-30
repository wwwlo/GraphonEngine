// Общий модуль шейдеров GraphonEngine — подключается директивой
//   #import "common.wgsl"
// (раскрытие — resolve_imports в resources.rs; include-once).
// Единый источник Frame-uniform, фуллскрин-треугольника, упаковки нормалей,
// реконструкции позиций из глубины, каскадов теней, процедурного неба и хэшей.
//
// Конвенции движка (docs/RENDER_PIPELINE.md):
//   • мир Y-up, правая тройка; view-пространство смотрит вдоль −Z;
//   • NDC z ∈ [0,1] (WebGPU) — GL-ремап depth*2-1 запрещён: ломает
//     реконструкцию мира (SSAO/SSR/GI/тени);
//   • uv текстурные: origin сверху-слева, v вниз; NDC xy = (2u−1, 1−2v).

struct Frame {
    view_proj: mat4x4f,
    inv_view_proj: mat4x4f,
    view: mat4x4f,
    inv_view: mat4x4f,
    camera_pos: vec4f,  // xyz = eye; w = SSR ray limit in metres (0 = legacy)
    params: vec4f,      // time, debug_view, exposure, num_point_lights
    misc: vec4f,        // near, far, aspect, shadow_debug
    sun_dir: vec4f,     // xyz = к солнцу (to-light), w = интенсивность
    sun_color: vec4f,
    ambient_sky: vec4f, // w = geometric horizon cosine in Atmosphere mode
    ambient_ground: vec4f,
    csm_splits: vec4f,  // дальние границы каскадов ×4
    csm_radii: vec4f,   // полурадиусы каскадов (размер текселя в мире)
    csm: array<mat4x4f, 4>,
    prev_view_proj: mat4x4f,
    taa: vec4f,         // x = alpha смешения, yz = масштаб EASU (in/out),
                        // w = вес истории shadow TAA (0.15 обычно, 1.0 — первый кадр)
    fog: vec4f,         // density, height_falloff, верт. полуразмер вида
                        // (tan(fov/2) перспектива / ortho_size ортокамеры),
                        // render_scale
    post: vec4f,        // cas (натив), ssr, gi, rcas (апскейл, стопы)
    shadows: vec4f,     // x = сила тени (1 = норма, 0 = выкл — фототест A/B);
                        // y = номер кадра (сид RNG трассировщика), z = reset PT
    pt_temporal: vec4f, // временной накопитель webray (структура Unigine):
                        // x = max_frames (кап истории), y = depth_threshold
                        // (information lost → сброс пикселя), z = velocity_px
                        // (порог «быстрого» пикселя), w = число сигм
                        // статистического теста несовместимости истории
                        // (SVGF-style variance-guided rejection, 0 = выкл);
                        // x <= 0 → temporal выключен (старый reset-на-движении)
    sky: vec4f,         // x = HDRI-небо (1 = equirect env в sky-пассе,
                        // 0 = процедурный градиент), y = множитель яркости,
                        // z = подсветка forward-пикселей в композите
                        // (Э3 v2: чекбокс ленты «Вид», MASK_BIT_FORWARD),
                        // w = спекулярный IBL окружения (1/0, план отражений
                        // Этап 1: бейк env_spec_bake.wgsl, шейдинг —
                        // shading.wgsl env_specular)
    gi_accum: vec4f,    // временнóе накопление SSRTGI: x = вкл (1/0),
                        // y = полный сброс (смена сцены/камеры/режима),
                        // z = ProbeVolume (GI из запечённых проб),
                        // w = ортографическая проекция камеры (1/0) —
                        // реконструкция позиций (linear_depth,
                        // frustum_origin_view) и fog_scatter ветвятся по нему
    shadow_params: vec4f, // тени солнца: x = число каскадов (1..4),
                          // y = дальность теней (view-дистанция, фейд у
                          // границы), z = размер источника (tan углового
                          // радиуса, 0 = жёстко), w = радиус blur (px)
    gtao: vec4f,          // SSAO (GTAO) из узла «Мир»: x = вкл (0 — карта
                          // открыта, ранний выход cs_main), y = радиус, м,
                          // z = сила окклюзии (0 = без затемнения),
                          // w = степень кривой значения
    sao: vec4f,           // SAO (GShade AO_SAO, второй AO поверх GTAO):
                          // x = вкл, y = радиус, м (fSAORadius),
                          // z = bias (fSAOBias), w = сила (fSAOIntensity)
    viewport: vec4f,      // xy = размер внутреннего таргета (пиксели, для
                          // нормализации @builtin(position) нодой «Экран UV»),
                          // zw = 1/xy
    globals: array<vec4f, 4>, // 42e: глобальные параметры проекта (нода
                          // «Глобальный параметр»; лимит 16 слов —
                          // размер Frame фиксируется тестом wgsl_struct_sizes)
    shadow_extra: vec4f,  // тени узла «Мир»: x = normal-offset приёмника
                          // (теневые тексели), y = slope-порог марша
                          // (тексели), z = мягкие тени (1/0), w = сторона
                          // тайла-каскада, px (тексель = 2·radius/w)
    debug_extra: vec4f,   // x/y = диапазон глубины вида атласа теней
                          // (mode 47): яркость = (depth−x)/(y−x); z = planar shadow, w = disable APV hybrid
    normals: vec4f,       // y = GI rays, z = GI distance, w = GI intensity; x = режим кодирования нормалей GBuffer1
                          // (0 = RGBA8 oct, 1 = RG16 oct, 2 = RGB10A2 XYZ;
                          // в режимах 1/2 шероховатость живёт в GBuffer0.a) —
                          // выбор в настройках редактора, для игры константа
    output: vec4f,        // вывод кадра: x = ручной sRGB-энкод финального
                          // блита (1 = свопчейн не-sRGB, Rgb10a2Unorm 10 бит;
                          // 0 = sRGB8 — аппаратный sRGB-view кодирует сам);
                          // y = кадр фототеста (финальный блит без оверлея UI);
                          // z = порог roughness трассировки SSR/BVH
                          // (выше — только env/probes), w = directional SH resolve главной камеры
    dither: vec4f,        // phase, mode (0 legacy/1 complementary/2 strict), guide mode, camera ready + history valid
    dither_ranks: array<vec4u, 256>, // 64x64 R8, four ranks per u32
    ssrtgi_trace: vec4f, // screen distance, thickness, coarse steps, refinement steps
    ssrtgi_quality: vec4f, // rays, fallback limit (0 off), intensity, radius multiplier
    ssrtgi_filter: vec4f, // depth tolerance, normal power, mode (0 legacy/1 RGB/2 YCoCg/3 YCoCg static VP), world flags (1 exact Proxy cache, 2 Ambient Cube)
}

struct PointLight {
    pos_radius: vec4f,  // xyz позиция, w радиус
    color: vec4f,       // rgb = цвет × интенсивность, w = contact strength
    dir_kind: vec4f,    // xyz ось конуса (прожектор), w = 0 точечный / 1 прожектор
    cone: vec4f,        // x = cos(внешнего), y = cos(внутреннего),
                        // z = база тайлов точечных теней (38d: 1 + tile_base,
                        // 0 = огонь без тени), w = contact ray-length multiplier
}

// === Тени точечных источников (38d) =========================================

// Атлас 4096², тайлы 512² (сетка 8×8), до 6 огней × 6 граней куба. Глубина —
// ЛИНЕЙНАЯ дистанция/радиус (vs_point_shadow пишет ту же величину), CPU-VP
// граней — csm.rs point_face_vp; базы граней (s,u,f) совпадают с
// POINT_FACE_AXES — юнит-тест point_face_uv_matches_view_projection держит
// пары CPU/формула согласованными. Расхождение формул = выборка мимо тайла.
const POINT_ATLAS_TILES: u32 = 8u;   // граней по стороне атласа
const POINT_ATLAS_STEP: f32 = 0.125; // 512 / 4096 — доля тайла в uv атласа

// Теневой фактор огня: 0 — в тени, 1 — светит. world — позиция шейдинга,
// n — нормаль (normal-offset против self-shadow acne).
fn point_shadow_factor(
    world: vec3f,
    n: vec3f,
    pl: PointLight,
    atlas: texture_depth_2d,
    cmp_sampler: sampler_comparison,
) -> f32 {
    let tile1 = pl.cone.z;
    if (tile1 < 0.5 || frame.shadows.x < 0.5) {
        return 1.0;
    }
    let base = u32(tile1) - 1u;
    let to_light = pl.pos_radius.xyz;
    // Смещение вдоль нормали: масштаб в мире ~ тексель тайла (радиус/512),
    // без него self-shadow acne на гладких поверхностях.
    let texel_world = pl.pos_radius.w / 512.0;
    let p = world + n * texel_world * 1.5;
    let dp = p - to_light;
    let dist_p = length(dp);
    let dir_p = dp / max(dist_p, 1e-4);

    let a = abs(dir_p);
    var face = 0u;
    if (a.x >= a.y && a.x >= a.z) {
        face = select(1u, 0u, dir_p.x > 0.0);
    } else if (a.y >= a.z) {
        face = select(3u, 2u, dir_p.y > 0.0);
    } else {
        face = select(5u, 4u, dir_p.z > 0.0);
    }
    // Базы граней: s/u/f — см. POINT_FACE_AXES в csm.rs.
    var s = vec3f(0.0, 0.0, 1.0);
    var u = vec3f(0.0, 1.0, 0.0);
    var fwd = vec3f(1.0, 0.0, 0.0);
    if (face == 1u) {
        s = vec3f(0.0, 0.0, -1.0); fwd = vec3f(-1.0, 0.0, 0.0);
    } else if (face == 2u) {
        s = vec3f(1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, 1.0, 0.0);
    } else if (face == 3u) {
        s = vec3f(-1.0, 0.0, 0.0); u = vec3f(0.0, 0.0, 1.0); fwd = vec3f(0.0, -1.0, 0.0);
    } else if (face == 4u) {
        s = vec3f(-1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, 1.0);
    } else if (face == 5u) {
        s = vec3f(1.0, 0.0, 0.0); fwd = vec3f(0.0, 0.0, -1.0);
    }
    let df = max(dot(dir_p, fwd), 1e-4);
    let ndc = vec2f(dot(dir_p, s), dot(dir_p, u)) / df;
    // Конвенция атласа (v-flip): v = 0.5 − 0.5·ndc.y.
    let local = vec2f(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
    let tile = base + face;
    let origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES));
    let atlas_uv = (origin + local) * POINT_ATLAS_STEP;

    let z_ref = dist_p / pl.pos_radius.w - 0.004; // bias в нормированной дистанции
    // PCF 4 тапа крестом (±0.75 текселя тайла), каждый зажат в СВОЙ тайл:
    // без клампа тапы у границы читают соседний тайл — там глубина чужой
    // грани/огня, вердикт ломается прямыми линиями вдоль границ тайлов.
    let t = POINT_ATLAS_STEP / 512.0;
    let uv_origin = vec2f(f32(tile % POINT_ATLAS_TILES), f32(tile / POINT_ATLAS_TILES))
        * POINT_ATLAS_STEP;
    let uv_lo = uv_origin + vec2f(0.5) * t;
    let uv_hi = uv_origin + POINT_ATLAS_STEP - vec2f(0.5) * t;
    var sum = 0.0;
    sum += textureSampleCompareLevel(atlas, cmp_sampler, clamp(atlas_uv + vec2f(-0.75, 0.0) * t, uv_lo, uv_hi), z_ref);
    sum += textureSampleCompareLevel(atlas, cmp_sampler, clamp(atlas_uv + vec2f(0.75, 0.0) * t, uv_lo, uv_hi), z_ref);
    sum += textureSampleCompareLevel(atlas, cmp_sampler, clamp(atlas_uv + vec2f(0.0, -0.75) * t, uv_lo, uv_hi), z_ref);
    sum += textureSampleCompareLevel(atlas, cmp_sampler, clamp(atlas_uv + vec2f(0.0, 0.75) * t, uv_lo, uv_hi), z_ref);
    return clamp(sum * 0.25, 0.0, 1.0);
}

// Параметры пост-стека (Beautify-каталог): единый буфер всех пост-пассов
// (bloom/DoF/композит/fog scatter). Побайтно зеркалит build_post_params в
// stage.rs (17 × vec4 = 272 Б); импортёры НЕ переобъявляют (как frame).
// Не путать с frame.post — там силы CAS/SSR/GI/RCAS.
struct PostParams {
    bloom: vec4f,        // threshold, knee, intensity, spread
    anamorphic: vec4f,   // legacy intensity/threshold, modern streaks published
    flare: vec4f,        // intensity, ghosts, halo, occlusion
    dirt: vec4f,         // strength
    dof: vec4f,          // focus_dist, range, max_coc, radius
    exposure: vec4f,     // auto(0/1), key, metering_center
    adapt: vec4f,        // min, max, speed_up, speed_down
    grade: vec4f,        // saturation, contrast, temperature
    optics: vec4f,       // ca, grain_intensity, grain_size, pixelate
    vignette: vec4f,     // strength, roundness, softness
    vignette_col: vec4f, // r, g, b
    creative: vec4f,     // purkinje, purkinje_threshold, daltonize
    fx: vec4f,           // bands, nightvision, thermal, frame_width
    godrays: vec4f,      // strength, fog_volume_count
    dlaa: vec4f,         // DLAA (порт GShade DLAA.fx): x = сила (0 = выкл,
                         // < 0 — debug-маска рёбер), y = lambda (3.0),
                         // z = epsilon (0.1), w = порог маски (0.2)
    smaa: vec4f,         // SMAA 1x (порт SMAA.h v2.8): x = порог (0 = выкл,
                         // < 0 — debug-визуализация весов), y = corner
                         // rounding (0..100, дефолт 25), z = не-каноническая
                         // сила бленда (0..2, 1.0 = канонический SMAA);
                         // пресет Ultra: поиск 32/16 шагов — константы шейдера
    sharpen_deblur: vec4f, // mode, strength, radius in output pixels, encoded-luma noise floor
}

@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(5) var<uniform> post: PostParams;

// === Фуллскрин-треугольник ==================================================

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f, // текстурные (v вниз)
};

@vertex
fn vs_fullscreen(@builtin(vertex_index) vi: u32) -> VsOut {
    var p = array<vec2f, 3>(vec2f(-1.0, -3.0), vec2f(3.0, 1.0), vec2f(-1.0, 1.0));
    let xy = p[vi];
    var out: VsOut;
    out.pos = vec4f(xy, 0.0, 1.0);
    out.uv = vec2f(xy.x * 0.5 + 0.5, 0.5 - xy.y * 0.5);
    return out;
}

fn usable_surface_normal(value: vec3f) -> bool {
    let len_sq = dot(value, value);
    let finite = (bitcast<u32>(len_sq) & 0x7f800000u) != 0x7f800000u;
    return finite && len_sq > 1e-20;
}

// A tangent is a surface direction, not a normal covector. A world reflection
// reverses handedness exactly once (independently of a mirrored UV island).
fn surface_transform_handedness(model: mat4x4f) -> f32 {
    return sign(dot(cross(model[0].xyz, model[1].xyz), model[2].xyz));
}

fn surface_world_tangent(model: mat4x4f, local: vec3f, handedness: f32) -> vec4f {
    let v = (model * vec4f(local, 0.0)).xyz;
    if (!usable_surface_normal(v)) { return vec4f(0.0); }
    return vec4f(normalize(v), handedness * surface_transform_handedness(model));
}

struct SurfaceTangentFrame {
    t: vec3f,
    b: vec3f,
    geom: vec3f,
}

// Derivatives are evaluated before any varying branch or alpha discard.
// The imported MikkTSpace tangent belongs to mesh UV0; changing the sample
// coordinates alone does not change the tangent-space convention of a material.
fn surface_tangent_frame(geom: vec3f, mesh_n: vec3f, tangent: vec4f,
                         p: vec3f, uv: vec2f) -> SurfaceTangentFrame {
    let dx = dpdx(p);
    let dy = dpdy(p);
    let ux = dpdx(uv);
    let uy = dpdy(uv);
    var result: SurfaceTangentFrame;
    result.geom = vec3f(0.0, 1.0, 0.0);
    if (!usable_surface_normal(geom)) { return result; }
    result.geom = geom;
    let n = normalize(geom);
    // A mesh can contain a welded vertex shared by opposite UV charts.
    // The per-corner Mikk handedness then cannot fit in one vertex. Recover
    // this fragment's chart (also covers stale/bad vertex tangents).
    let uv_scale = max(max(abs(ux.x), abs(ux.y)), max(abs(uy.x), abs(uy.y)));
    if (!(uv_scale > 0.0)) { return result; }
    let u = ux / uv_scale;
    let v = uy / uv_scale;
    let det = u.x * v.y - u.y * v.x;
    if (!(abs(det) > 1e-6 * length(u) * length(v))) { return result; }
    let chart_sign = sign(dot(cross(dx, dy), mesh_n)) * sign(det);
    var t = tangent.xyz - n * dot(tangent.xyz, n);
    var h = sign(tangent.w);
    let valid_mikk = usable_surface_normal(t) && abs(abs(tangent.w) - 1.0) < 1e-4
        && h == chart_sign;
    if (!valid_mikk) {
        // dP/du and dP/dv are cofactors DIVIDED by det. Their lengths
        // cancel on normalization but the sign of det must never be dropped.
        let du = (dx * v.y - dy * u.y) * sign(det);
        let dv = (dy * u.x - dx * v.x) * sign(det);
        t = du - n * dot(du, n);
        if (!usable_surface_normal(t) || !usable_surface_normal(dv)) { return result; }
        // Establish UV handedness relative to the original mesh normal.
        // On backfaces N and B flip, exactly as with a vertex Mikk tangent.
        let orientation = dot(cross(normalize(mesh_n), normalize(t)), normalize(dv));
        if (!(abs(orientation) > 1e-6)) { return result; }
        h = sign(orientation);
    }
    result.t = normalize(t);
    result.b = cross(n, result.t) * h;
    return result;
}

fn surface_normal_to_world(basis: SurfaceTangentFrame, map_n: vec3f) -> vec3f {
    // Preserve the exact geometric normal for a neutral map (including no
    // normal texture), a zero sample, or an undefined UV frame.
    if (all(map_n == vec3f(0.0, 0.0, 1.0)) || all(basis.t == vec3f(0.0))) {
        return basis.geom;
    }
    let mapped = basis.t * map_n.x + basis.b * map_n.y + normalize(basis.geom) * map_n.z;
    if (!usable_surface_normal(mapped)) { return basis.geom; }
    return normalize(mapped);
}

// Compatibility ABI for custom shaders generated before the unified frame.
// Built-in PBR, Forward, G-buffer and new graphs go through surface_tangent_frame.
fn resolve_surface_normal(geom_n: vec3f, tangent: vec3f, bitangent: vec3f, map_n: vec3f) -> vec3f {
    if (!usable_surface_normal(geom_n)) { return vec3f(0.0, 1.0, 0.0); }
    return surface_normal_to_world(SurfaceTangentFrame(tangent, bitangent, geom_n), map_n);
}

// === Октаэдральная упаковка нормалей (Unigine-style) ========================

// Нормаль → [0,1]² (GBuffer1.rg).
fn oct_encode(v: vec3f) -> vec2f {
    let l1 = abs(v.x) + abs(v.y) + abs(v.z);
    let p = v / vec3f(l1);
    var xy = p.xy;
    if (p.z < 0.0) {
        xy = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return xy * 0.5 + 0.5;
}

// [0,1]² → нормаль.
fn oct_decode(enc: vec2f) -> vec3f {
    var p = enc * 2.0 - 1.0;
    var z = 1.0 - abs(p.x) - abs(p.y);
    if (z < 0.0) {
        p = (vec2f(1.0) - abs(vec2f(p.y, p.x)))
            * vec2f(select(1.0, -1.0, p.x < 0.0), select(1.0, -1.0, p.y < 0.0));
    }
    return normalize(vec3f(p, z));
}

// Нормаль из GBuffer1.rg сразу в мир (частый паттерн эффектов).
fn oct_normal_world(enc: vec2f) -> vec3f {
    return normalize((frame.inv_view * vec4f(oct_decode(enc), 0.0)).xyz);
}

// === Режимы кодирования нормалей GBuffer1 ====================================
// frame.normals.x: 0 = RGBA8 oct (дефолт), 1 = RG16Float oct, 2 = Rgb10A2Unorm
// XYZ·0.5+0.5. В режимах 1/2 у GBuffer1 нет 8-битного канала под шероховатость
// (у Rg16 нет b/a, у RGB10A2 канал b занят z) — она пишется в GBuffer0.a;
// g0.a в режиме 0 зарезервирован под запечённый AO (пишется 1.0).

// Декод нормали из GBuffer1 (view-space, нормированная).
fn g1_normal(g1: vec4f) -> vec3f {
    if (frame.normals.x > 1.5) {
        return normalize(g1.rgb * 2.0 - 1.0);
    }
    return oct_decode(g1.xy);
}

// Нормаль из GBuffer1 сразу в мир (частый паттерн эффектов).
fn g1_normal_world(g1: vec4f) -> vec3f {
    return normalize((frame.inv_view * vec4f(g1_normal(g1), 0.0)).xyz);
}

// Шероховатость: режим 0 — GBuffer1.b, режимы 1/2 — GBuffer0.a.
fn g1_rough(g0: vec4f, g1: vec4f) -> f32 {
    if (frame.normals.x > 0.5) {
        return clamp(g0.a, 0.045, 1.0);
    }
    return clamp(g1.z, 0.045, 1.0);
}

// Упаковка GBuffer1 для писателей (mesh.wgsl и форвард-заливка): кодирование
// нормали из view-пространства + дизер ±½LSB формата по координатам фрагмента
// (тот же приём, что у текущего RGBA8-пути — превращает ступени квантования
// в мелкий шум; делитель = амплитуда 1 LSB канала). pix — @builtin(position)
// фрагмента. rough нужен только в режиме 0 (иначе живёт в GBuffer0.a);
// в режиме 1 каналы b/a у таргета отсутствуют — записанные 0 отбрасываются.
fn pack_gbuffer1(n_view: vec3f, rough: f32, pix: vec2f) -> vec4f {
    if (frame.normals.x > 1.5) {
        let d3 = vec3f(hash12(pix), hash12(pix + vec2f(17.0, 29.0)),
                       hash12(pix + vec2f(41.0, 11.0)));
        return vec4f(normalize(n_view) * 0.5 + vec3f(0.5) + (d3 - vec3f(0.5)) / 1023.0, 1.0);
    }
    let enc = oct_encode(normalize(n_view));
    let scale = select(255.0, 65535.0, frame.normals.x > 0.5);
    let dith = (vec2f(hash12(pix), hash12(pix + vec2f(17.0, 29.0))) - vec2f(0.5)) / scale;
    return vec4f(enc + dith, rough, 1.0);
}

// === Глубина и реконструкция позиций ========================================

// Линейная view-глубина из буфера глубины. Ортокамера: буфер линеен сам
// по себе — mix(near, far, d). Перспектива: near·far/(far−d·(far−near)).
fn linear_depth(d: f32) -> f32 {
    if (frame.gi_accum.w > 0.5) {
        return mix(frame.misc.x, frame.misc.y, d);
    }
    return frame.misc.x * frame.misc.y
        / max(frame.misc.y - d * (frame.misc.y - frame.misc.x), 1e-5);
}

// Луч пикселя в пространстве камеры (приём CryEngine). НЕ нормализован:
// z-компонента равна −1, поэтому умножение на линейную вью-глубину даёт
// позицию напрямую. Зависит только от uv и констант проекции
// (полуразмер = frame.fog.z, aspect = frame.misc.z) — от буфера глубины не
// зависит, точен на любом расстоянии. Ортокамера: параллельный луч (0,0,−1) —
// экранный сдвиг даёт frustum_origin_view.
fn frustum_ray_view(uv: vec2f) -> vec3f {
    if (frame.gi_accum.w > 0.5) {
        return vec3f(0.0, 0.0, -1.0);
    }
    return vec3f(
        (uv.x * 2.0 - 1.0) * frame.fog.z * frame.misc.z,
        (1.0 - uv.y * 2.0) * frame.fog.z,
        -1.0,
    );
}

// Начало луча пикселя в view-пространстве: перспектива — все лучи из начала
// координат (0); ортография — из точки near-плоскости под пикселем
// (±полуразмер·aspect, ±полуразмер). view_pos = origin + ray·depth.
fn frustum_origin_view(uv: vec2f) -> vec3f {
    if (frame.gi_accum.w > 0.5) {
        return vec3f(
            (uv.x * 2.0 - 1.0) * frame.fog.z * frame.misc.z,
            (1.0 - uv.y * 2.0) * frame.fog.z,
            0.0,
        );
    }
    return vec3f(0.0);
}

// View-позиция пикселя (−Z вперёд): origin + луч × линейная вью-глубина.
// Раньше — inv_view_proj·ndc/w: матрица тащила квантование Depth32Float
// и суб-пиксельный TAA-джиттер (вшит в inv_view_proj) с делением на w.
fn view_pos(uv: vec2f, depth: f32) -> vec3f {
    return frustum_origin_view(uv) + frustum_ray_view(uv) * linear_depth(depth);
}

// Мировая позиция пикселя по текстурному uv и глубине:
// камера + поворот view-позиции (inv_view — чистый поворот).
fn world_pos(uv: vec2f, depth: f32) -> vec3f {
    let vp = view_pos(uv, depth);
    return frame.camera_pos.xyz + (frame.inv_view * vec4f(vp, 0.0)).xyz;
}

// Проекция view-точки в текстурные uv (обратна view_pos): ndc = xy/(−z),
// затем деление на tanY/aspect. НЕ view_proj — он содержит вид (P·V), а
// точка уже в пространстве камеры: повторное применение вида закручивало
// сэмплы GTAO/SSR/GI вокруг камеры на повёрнутых ракурсах (AO на Sponza
// вырождалось в белое поле; осевые камеры маскировали баг).
fn project_to_uv(view_p: vec3f) -> vec2f {
    let ndc = view_p.xy / max(-view_p.z, 1e-6);
    return vec2f(
        ndc.x / (frame.fog.z * frame.misc.z) * 0.5 + 0.5,
        0.5 - ndc.y / frame.fog.z * 0.5,
    );
}

// Затухание сэмплов к краям экрана: промахи за кадром дают швы.
fn edge_fade(uv: vec2f, k: f32) -> f32 {
    return clamp(min(min(uv.x, 1.0 - uv.x), min(uv.y, 1.0 - uv.y)) * k, 0.0, 1.0);
}

// === Каскадные тени =========================================================

// Индекс каскада по view-дистанции (0 ближний … 3 дальний). Число активных
// каскадов — frame.shadow_params.x (рисуются первые N тайлов 2×2): за
// пределами дальности сплиты заполняет far последнего каскада, кламп страхует
// выбор пустого тайла.
fn cascade_index(view_dist: f32) -> u32 {
    var k = 3u;
    if (view_dist <= frame.csm_splits.x) { k = 0u; }
    else if (view_dist <= frame.csm_splits.y) { k = 1u; }
    else if (view_dist <= frame.csm_splits.z) { k = 2u; }
    return min(k, u32(frame.shadow_params.x) - 1u);
}

// Смещение тайла каскада в атласе 2×2.
fn cascade_tile(k: u32) -> vec2f {
    return vec2f(f32(k % 2u), f32(k / 2u)) * 0.5;
}

// Дальняя/ближняя граница интервала каскада k в view-дистанции.
// Ближняя граница нулевого каскада — near камеры; все дальние границы,
// включая четвёртую, уже записаны Rust в csm_splits с учётом max_distance.
fn cascade_split_far(k: u32) -> f32 {
    if (k == 0u) { return frame.csm_splits.x; }
    if (k == 1u) { return frame.csm_splits.y; }
    if (k == 2u) { return frame.csm_splits.z; }
    return frame.csm_splits.w;
}
fn cascade_split_near(k: u32) -> f32 {
    if (k == 0u) { return frame.misc.x; }
    if (k == 1u) { return frame.csm_splits.x; }
    if (k == 2u) { return frame.csm_splits.y; }
    return frame.csm_splits.z;
}

// === Свет ===================================================================

// Квадратичное затухание точечного света внутри радиуса.
fn point_light_falloff(dist: f32, radius: f32) -> f32 {
    let x = 1.0 - (dist / radius) * (dist / radius);
    return x * x;
}

// Угловой фактор прожектора (этап 36): 1 внутри внутреннего конуса, плавный
// спад к кромке внешнего; точечный (dir_kind.w = 0) не ослабляется.
// l — единичное направление К свету; cone.y страхуется от вырождения
// smoothstep (CPU уже гарантирует cos(внутреннего) > cos(внешнего)).
fn spot_factor(pl: PointLight, l: vec3f) -> f32 {
    if (pl.dir_kind.w < 0.5) {
        return 1.0;
    }
    // The authored spot axis points from the source into the scene, whereas
    // lighting callers pass the direction from the sample to the source.
    let cd = dot(normalize(pl.dir_kind.xyz), -l);
    let inner = max(pl.cone.y, pl.cone.x + 1e-5);
    return smoothstep(pl.cone.x, inner, cd);
}

// Френель Шлика.
// Split-sum single-scattering GGX: LUT stores the F0 and Schlick-bias
// coefficients separately. All prefiltered radiance uses the same lookup.
fn ibl_brdf_weight(lut: texture_2d<f32>, n_dot_v: f32, rough: f32, f0: vec3f) -> vec3f {
    let dims = textureDimensions(lut);
    let uv = clamp(vec2f(n_dot_v, rough), vec2f(0.0), vec2f(1.0));
    let brdf = textureLoad(lut, vec2i(uv * vec2f(dims - vec2u(1u)) + vec2f(0.5)), 0).rg;
    return f0 * brdf.x + brdf.y;
}

// Lambert reflectance for indirect irradiance (ambient, RGB/YCoCg and SH).
fn indirect_diffuse_reflectance(albedo: vec3f, metal: f32) -> vec3f {
    return albedo * (0.96 * (1.0 - clamp(metal, 0.0, 1.0)));
}

fn fresnel_schlick(cos_theta: f32, f0: vec3f) -> vec3f {
    return f0 + (vec3f(1.0) - f0) * pow(1.0 - cos_theta, 5.0);
}

// === Небо ===================================================================

#import "sky_radiance.wgsl"

// Analytical primitive for the Sky Graph node. Never sample its own bake.
fn sky_radiance(dir: vec3f, disk_weight: f32) -> vec3f {
    let base = sky_gradient(dir);
    let tangent_radius = frame.sun_color.w;
    if disk_weight <= 0.0 || frame.sun_dir.w <= 0.0 || tangent_radius <= 0.0 { return base; }
    let towards = normalize(frame.sun_dir.xyz);
    // Compare tangent-space chord distances rather than 1-cos(radius):
    // the latter loses precision for very small angular sources.
    let cos_theta = dot(dir, towards);
    let radial = length(cross(dir, towards));
    let radius = max(0.0, cos_theta) * tangent_radius;
    let disk = (1.0 - smoothstep(0.9 * radius, max(radius, 1e-8), radial)) * select(0.0, 1.0, cos_theta > 0.0);
    return base + frame.sun_color.rgb * (disk * frame.sun_dir.w * disk_weight);
}

// Source modes: negative = explicitly unavailable, zero = procedural,
// positive = HDRI or freshly baked graph. Authored texels are never augmented.
fn resolved_sky(tex: texture_2d<f32>, smp: sampler, dir: vec3f, disk_weight: f32) -> vec3f {
    if frame.sky.x < 0.0 { return vec3f(0.0); }
    if frame.sky.x > 1.5 {
        let air = sky_texel(tex, smp, dir);
        let disk = sky_radiance(dir, disk_weight) - sky_gradient(dir);
        return air.rgb + select(vec3f(0.), air.a * disk, dir.y >= frame.ambient_sky.w);
    }
    if frame.sky.x > 0.0 { return sky_sample_source(tex, smp, dir, frame.sky.y); }
    return sky_radiance(dir, disk_weight);
}

// === Тонмап и грейд (SG13e: перенос из composite.wgsl — шейдер-графовые
// ноды AcesTonemap/Grade/Vignette зовут те же функции, что и композит) =====

// ACES fitted (Stephen Hill, fit for RRT+ODT). Аргументы mat3x3f — столбцы
// GLSL-листинга Hill: сумма столбцов = (1,1,1), серое остаётся серым на всех
// уровнях. Транспонированная запись давала белый → маджента («картинка розовит»).
const ACES_IN = mat3x3f(
    vec3f(0.59719, 0.07600, 0.02840),
    vec3f(0.35458, 0.90834, 0.01566),
    vec3f(0.04823, 0.01566, 0.83777),
);
const ACES_OUT = mat3x3f(
    vec3f(1.60475, -0.10208, -0.00327),
    vec3f(-0.53108, 1.10813, -0.07276),
    vec3f(-0.07367, -0.00605, 1.07602),
);

fn rrt_odt_fit(v: vec3f) -> vec3f {
    let a = v * (v + 0.0245786) - 0.000090537;
    let b = v * (0.983729 * v + 0.4329510) + 0.238081;
    return a / b;
}

fn tonemap_aces(color: vec3f) -> vec3f {
    var c = ACES_IN * color;
    c = rrt_odt_fit(c);
    return clamp(ACES_OUT * c, vec3f(0.0), vec3f(1.0));
}

// === sRGB-EOTF (ручная замена аппаратного sRGB-view) ========================
// 10-битный вывод (Rgb10a2Unorm) не имеет sRGB-варианта формата: записывающие
// пассы кодируют перед store (encode), читающие — после textureSample
// (decode). Формулы — точный IEC 61966-2.1, как у аппаратного sRGB-view.

fn srgb_encode(c: vec3f) -> vec3f {
    let lo = c * 12.92;
    let hi = 1.055 * pow(c, vec3f(1.0 / 2.4)) - vec3f(0.055);
    return select(hi, lo, c <= vec3f(0.0031308));
}

fn srgb_decode(c: vec3f) -> vec3f {
    let lo = c / 12.92;
    let hi = pow((c + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(hi, lo, c <= vec3f(0.04045));
}

// Грейд после тонмапа (нейтраль sat=1, contrast=1, temp=0 — без изменений).
fn apply_grade(color: vec3f) -> vec3f {
    let luma = dot(color, vec3f(0.2126, 0.7152, 0.0722));
    var c = mix(vec3f(luma), color, post.grade.x);
    c = clamp((c - 0.5) * post.grade.y + 0.5, vec3f(0.0), vec3f(1.0));
    c *= vec3f(1.0 + post.grade.z * 0.1, 1.0, 1.0 - post.grade.z * 0.1);
    return c;
}

// Виньетка (дефолты 0.22/0.85/0 = прежний хардкод 1 − 0.22·r², цвет чёрный).
fn apply_vignette(color: vec3f, uv: vec2f) -> vec3f {
    let r = length((uv - 0.5) * vec2f(1.0, post.vignette.y));
    let f = clamp(1.0 - post.vignette.x * pow(r, 2.0 + post.vignette.z * 2.0), 0.0, 1.0);
    return color * f + post.vignette_col.rgb * (1.0 - f);
}

// === Хэши ===================================================================

// Бит 31 gbuffer-mask: пиксель принадлежит forward-проходу (непрозрачный
// forward, Э3 v2). Ставит masked-заливка forward-региона; читает композит
// (подсветка по чекбоксу ленты «Вид», frame.sky.z). TAA не ломает: id маски
// лежит в битах 1..30, бит сдвигается вместе с id (>> 1u) и сравнение
// истории остаётся корректным.
// G2.g historically stores unused constant 0.04; only the explicit opt-out uses 1.0.
fn ssr_receiver_enabled(g2: vec4f) -> bool {
    return g2.g < 0.99;
}

const MASK_BIT_FORWARD: u32 = 0x80000000u;

// Бит 30 gbuffer-mask: пиксель принадлежит hashed-альфа материалу (Wyman'17
// scaled, «Hashed-альфа» → params6.y). Ставят mesh.wgsl / mesh_forward_fill
// на выживших hashed-фрагментах; читает TAA (taa.wgsl) — покрытие силуэта
// флипает от кадра к кадру, и строгая дисокклюзионная валидация по id/
// глубине/нормали сбрасывала бы историю на каждом флипе (мерцание вблизи);
// по биту валидация релаксится, историю впитывает кламп 3×3. Как и у
// MASK_BIT_FORWARD, id-извлечение `>> 1u` корректно: бит «съезжает» вместе
// со сравнением. id обязаны влезать в биты 1..29.
const MASK_BIT_ALPHA_HASH: u32 = 0x40000000u;

// Биты 25..29 gbuffer-mask: код reflection-пробы объекта (этап Г плана
// «отражения объектами сцены»; Unity ReflectionProbeUsage у MeshRenderer):
// 0 — Blend (авто: gi_apply перебирает пробы по весу объёма), 1 — Off
// (пробы на объекте выключены; ssr_fallback не гасит небо), 2+n —
// Simple (только слот n активного списка кадра). Пишут mesh.wgsl и
// mesh_forward_fill.wgsl из object.params6.w; читают gi_apply.wgsl и
// ssr_fallback.wgsl. id объекта после этого урезан до 24 бит (биты 1..24;
// читатели сравнивают равенство через >> 1u — консистентно).
const MASK_PROBE_SHIFT: u32 = 25u;
const MASK_PROBE_MASK: u32 = 0x1Fu;

// hash12 Дэйва Хоскинса: float-хэш без sin — стабилен на этих диапазонах
// координат (для per-frame дизеринга/вращения шума).
fn hash12(p: vec2f) -> f32 {
    var p3 = fract(vec3f(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// === Hashed Alpha Test (Wyman & McGuire, I3D'17) ============================
// Хэш-порог среза альфы — в отдельном модуле alpha_hash.wgsl (чистые функции
// без биндингов): common импортировать в теневые шейдеры нельзя — его
// frame/post занимают g0b0/g0b5, там у shadow.wgsl свои слоты.
#import "alpha_hash.wgsl"

// Packed copy of the atlas rank tile: no extra sampled-texture binding
// in the already full Forward/RT layouts.
fn frame_dither_threshold(cell: vec2u) -> f32 {
    let index = cell.y * 64u + cell.x;
    let word = frame.dither_ranks[index >> 4u][(index >> 2u) & 3u];
    let rank = (word >> ((index & 3u) * 8u)) & 255u;
    return dither_complementary_threshold(rank, u32(frame.dither.x));
}

fn frame_dither_screen_threshold(pixel: vec2i, channel: u32) -> f32 {
    return frame_dither_threshold(dither_screen_cell(pixel, channel));
}

fn frame_dither_position_threshold(position: vec3f, cells_per_unit: f32, channel: u32) -> f32 {
    return frame_dither_threshold(dither_position_cell(position, cells_per_unit, channel));
}

// Graph nodes use the existing packed rank tile and explicit coordinates.
// Legacy mode keeps a stable spatial hash rather than reading a zero tile.
fn sg_blue_noise_cell(cell: vec2u) -> f32 {
    if frame.dither.y > 0.5 {
        return frame_dither_threshold(cell);
    }
    return alpha_ign(vec2f(cell));
}
fn sg_blue_noise_screen(uv: vec2f, channel: f32) -> f32 {
    let pixel = vec2i(floor(clamp(uv,vec2f(-32768.0),vec2f(32768.0)) * frame.viewport.xy));
    return sg_blue_noise_cell(dither_screen_cell(pixel,u32(clamp(channel,0.0,65535.0))));
}
fn sg_blue_noise_position(position: vec3f, scale: f32, channel: f32) -> f32 {
    return sg_blue_noise_cell(dither_position_cell(position,clamp(scale,0.001,65536.0),u32(clamp(channel,0.0,65535.0))));
}

// Guide replay uses the same material alpha and geometry, but writes the
// nearest potential foreground (1) or opaque background (2).
fn guide_alpha_keep(alpha: f32, world: vec3f) -> bool {
    if frame.dither.z > 1.5 { return alpha >= 1.0; }
    if frame.dither.z > 0.5 { return alpha > 0.0; }
    return frame_hashed_alpha_keep(alpha, world);
}

// Incident relief direction is independent of pixel position in an orthographic
// camera. Testing the projection's homogeneous Z coefficient also handles the
// jittered/oblique perspective matrices used for probes and planar reflections.
fn sg_surface_to_eye(world: vec3f) -> vec3f {
    let camera_z = frame.inv_view[2];
    let ortho = abs((frame.view_proj * camera_z).w) < 1e-6;
    return select(frame.camera_pos.xyz - world, camera_z.xyz, ortho);
}

// Shared coverage ramp for Forward SG fill, base and late resolve.
fn forward_mesh_fade(depth_map: texture_depth_2d, fd: f32, frag_pos: vec4f) -> f32 {
    if (fd <= 0.0) {
        return 1.0;
    }
    let d = textureLoad(depth_map, vec2i(frag_pos.xy), 0);
    if (d >= 1.0) {
        return 1.0;
    }
    return clamp((linear_depth(d) - linear_depth(frag_pos.z)) / fd, 0.0, 1.0);
}

fn dither_guide_mask(mask: u32, alpha: f32, world: vec3f) -> u32 {
    if frame.dither.z < 0.5 { return mask; }
    var result = mask & 0xc1fffffeu;
    if (mask & MASK_BIT_ALPHA_HASH) != 0u {
        // Reflection-probe bits are not needed in a guide. Store coverage
        // in five bits and the actual binary test in bit zero.
        let coverage = u32(round(clamp(alpha, 0.0, 1.0) * 31.0));
        result |= coverage << 25u;
        if frame_hashed_alpha_keep(alpha, world) { result |= 1u; }
    }
    return result;
}

fn dither_guide_normal(n_view: vec3f) -> vec3f {
    if frame.dither.z > 0.5 {
        return normalize((frame.inv_view * vec4f(n_view, 0.0)).xyz);
    }
    return n_view;
}

fn frame_hashed_alpha_keep(alpha: f32, world: vec3f) -> bool {
    if frame.dither.y > 0.5 {
        return alpha >= frame_dither_position_threshold(world, DITHER_ALPHA_CELLS_PER_METRE, 0u);
    }
    return hashed_alpha_keep(alpha, world);
}

// === SDF-формы (SG45) =======================================================

// Знаковое расстояние правильного N-угольника (нода Polygon шейдер-графа):
// p — от центра, n — число сторон (кламп ≥3), r — радиус описанной
// окружности, rounding — скругление углов (сжатие + расширение
// Минковского, точное для выпуклых). Формула сектора — iq (www.iquilezles.org).
fn sg_poly_sdf(p: vec2f, n: f32, r: f32, rounding: f32) -> f32 {
    let an = 6.283185307179586 / max(n, 3.0);
    // Поворот в первый сектор: углы сектора от -an/2 до an/2.
    let q = vec2f(-p.y, p.x);
    let bn = an * floor((atan2(q.y, q.x) + 0.5 * an) / an);
    let cs = vec2f(cos(bn), sin(bn));
    let p2 = mat2x2f(cs.x, -cs.y, cs.y, cs.x) * q;
    // Сжатие на rounding, расширение обратно — углы на радиус rounding.
    let rr = max(r - rounding, 1e-5);
    let he = rr * tan(0.5 * an);
    let d = length(p2 - vec2f(rr, clamp(p2.y, -he, he))) * sign(p2.x * rr);
    return d + rounding;
}

// === Трипланар (SG46) =======================================================

// Трипланарная выборка из массива текстур (нода TriplanarTexture шейдер-графа):
// world — позиция (мир или локаль), nrm — нормаль в том же пространстве,
// tiling — масштаб UV, sharp — резкость бленда (степень весов |n|^sharp).
// Веса доминантной оси: pow(abs(n), sharp) → нормировка суммой. UV по
// осям: X — world.zy, Y — world.xz, Z — world.xy. Возвращает texel (rgba).
// Мип-режимы (нода TriplanarTexture) — отдельными хелперами ниже: у WGSL
// нет перегрузок и встроенных производных, gradient-пара ddx/ddy общая на
// все три плоскости (пользователь подаёт свои производные портами ноды).
// GRAPHON_TRIPLANAR_BEGIN
fn sg_triplanar(t: texture_2d_array<f32>, s: sampler, layer: i32,
                world: vec3f, nrm: vec3f, tiling: f32, sharp: f32) -> vec4f {
    let w = pow(abs(nrm), vec3f(sharp));
    let ws = w / (w.x + w.y + w.z);
    let p = world * tiling;
    let cx = textureSample(t, s, p.zy, layer);
    let cy = textureSample(t, s, p.xz, layer);
    let cz = textureSample(t, s, p.xy, layer);
    return cx * ws.x + cy * ws.y + cz * ws.z;
}

// Мип-режим LOD: явный уровень на все три тапа (textureSampleLevel).
fn sg_triplanar_lod(t: texture_2d_array<f32>, s: sampler, layer: i32,
                    world: vec3f, nrm: vec3f, tiling: f32, sharp: f32,
                    lod: f32) -> vec4f {
    let w = pow(abs(nrm), vec3f(sharp));
    let ws = w / (w.x + w.y + w.z);
    let p = world * tiling;
    let cx = textureSampleLevel(t, s, p.zy, layer, lod);
    let cy = textureSampleLevel(t, s, p.xz, layer, lod);
    let cz = textureSampleLevel(t, s, p.xy, layer, lod);
    return cx * ws.x + cy * ws.y + cz * ws.z;
}

// Мип-режим Bias: сдвиг автоматики (textureSampleBias).
fn sg_triplanar_bias(t: texture_2d_array<f32>, s: sampler, layer: i32,
                     world: vec3f, nrm: vec3f, tiling: f32, sharp: f32,
                     bias: f32) -> vec4f {
    let w = pow(abs(nrm), vec3f(sharp));
    let ws = w / (w.x + w.y + w.z);
    let p = world * tiling;
    let cx = textureSampleBias(t, s, p.zy, layer, bias);
    let cy = textureSampleBias(t, s, p.xz, layer, bias);
    let cz = textureSampleBias(t, s, p.xy, layer, bias);
    return cx * ws.x + cy * ws.y + cz * ws.z;
}

// Мип-режим Gradient: свои производные (textureSampleGrad); ddx/ddy общие
// на три плоскости — пер-осевые UV-производные в WGSL не вычислить.
fn sg_triplanar_grad(t: texture_2d_array<f32>, s: sampler, layer: i32,
                     world: vec3f, nrm: vec3f, tiling: f32, sharp: f32,
                     ddx: vec2f, ddy: vec2f) -> vec4f {
    let w = pow(abs(nrm), vec3f(sharp));
    let ws = w / (w.x + w.y + w.z);
    let p = world * tiling;
    let cx = textureSampleGrad(t, s, p.zy, layer, ddx, ddy);
    let cy = textureSampleGrad(t, s, p.xz, layer, ddx, ddy);
    let cz = textureSampleGrad(t, s, p.xy, layer, ddx, ddy);
    return cx * ws.x + cy * ws.y + cz * ws.z;
}
// GRAPHON_TRIPLANAR_END

// Тангент-нормаль → мировая базисом вершинных тангентов (Space=World/View
// текстурной ноды, SG46e): n — geom_n шаблона (включая бэкфейс-флип),
// t — мировой тангент varying (xyz — вектор, w — знак битангента).
fn sg_nrm_to_world(n_t: vec3f, n: vec3f, t: vec4f) -> vec3f {
    var basis: SurfaceTangentFrame;
    basis.geom = vec3f(0.0, 1.0, 0.0);
    if (usable_surface_normal(n)) {
        basis.geom = n;
        let unit = normalize(n);
        let ortho = t.xyz - unit * dot(t.xyz, unit);
        if (usable_surface_normal(ortho) && abs(sign(t.w)) == 1.0) {
            basis.t = normalize(ortho);
            basis.b = cross(unit, basis.t) * sign(t.w);
        }
    }
    return surface_normal_to_world(basis, n_t);
}

// Material-specific SSS contract. Packed integer target avoids filtering the
// per-pixel profile, and keeps emissive/specular out of the diffuse layer.
const SSS_DEFAULT_RADIUS: f32 = 0.035;
struct SssProfile {
    color: vec3f,
    weight: f32,
    radius: f32,
    thickness: f32,
    custom_diffuse: vec3f,
}
fn pack_sss_profile(weight: f32, color: vec3f, radius: f32, thickness: f32, custom_diffuse: vec3f) -> vec4u {
    let hdr = clamp(custom_diffuse, vec3f(0.0), vec3f(65504.0));
    return vec4u(
        pack4x8unorm(vec4f(color, weight)),
        pack2x16float(clamp(vec2f(radius, thickness), vec2f(0.0), vec2f(65504.0))),
        pack2x16float(hdr.rg),
        pack2x16float(vec2f(hdr.b, 1.0)),
    );
}
// The high half of .w was a presence marker: 0 = clear, 1 = legacy.
// Only an actual directional relief shadow needs the new [2,3] tag.
// Preserve the HDR blue bits in the low half, including for custom lighting.
fn with_relief_visibility(profile: vec4u, visibility: f32) -> vec4u {
    if (!(visibility < 1.0)) { return profile; }
    let tag = pack2x16float(vec2f(0.0, 2.0 + saturate(visibility)));
    return vec4u(profile.xyz, (profile.w & 0xffffu) | tag);
}
fn sss_profile_relief_visibility(profile: vec4u) -> f32 {
    let tag = unpack2x16float(profile.w).y;
    return select(1.0, tag - 2.0, tag >= 2.0 && tag <= 3.0);
}
fn unpack_sss_profile(data: vec4u, legacy_trans: f32) -> SssProfile {
    // All-zero clear / old handwritten shader: preserve the old profile.
    if (data.w == 0u) {
        return SssProfile(vec3f(1.0), saturate(legacy_trans), SSS_DEFAULT_RADIUS, 0.0, vec3f(0.0));
    }
    let rgba = unpack4x8unorm(data.x);
    let extent = unpack2x16float(data.y);
    return SssProfile(rgba.rgb, rgba.a, extent.x, extent.y,
        vec3f(unpack2x16float(data.z), unpack2x16float(data.w).x));
}
fn sss_transmission(trans: f32, profile: SssProfile) -> f32 {
    // Thickness is optical path length (metres). Zero retains legacy thin
    // surface transmission; nonzero attenuates it using Beer-Lambert.
    return saturate(trans) * exp(-profile.thickness / max(profile.radius, 1e-5));
}

fn sss_profile_transmission(trans: f32, data: vec4u) -> f32 {
    return sss_transmission(trans, unpack_sss_profile(data, trans));
}
fn sss_profile_diffuse(data: vec4u) -> vec3f {
    return unpack_sss_profile(data, 0.0).custom_diffuse;
}

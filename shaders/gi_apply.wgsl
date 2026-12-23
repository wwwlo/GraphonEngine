// Применение GI (фаза 3): reflect + косинус-иррадианс (¼ res) → gi_applied.
// Классический косинус-боссинг: indirect = irradiance × albedo × k.
// Фаза 5c (Tiny Glade §9): фильтр апсемпла усилен
//  • BRDF-lobe-проекция: радиус ядра ∝ roughness — гладкие поверхности
//    держат непрямой свет узким, шероховатые размывают шире;
//  • SSAO-гид: разрыв окклюзии останавливает фильтр (не мажем через
//    складки), а само AO примешивается к непрямому свету — плотный
//    стабильный окклюдер дополняет слепой к мелочи 1-луч.
//
// Расширенный дебаг (пишется в gi_applied, composite показывает как есть):
//   15 gi_indirect — изолированный вклад GI (×2 для читаемости);
//   16 gi_raw      — тот же вклад без 3×3-фильтра апсемпла.
// Нумерация — из debug_view.rs (DebugView::mode).

#import "common.wgsl"
#import "gi_sh_resolve.wgsl"
#import "gi_sh_hybrid.wgsl"

@group(1) @binding(0) var scene: texture_2d<f32>;   // reflect
@group(1) @binding(1) var gi: texture_2d<f32>;      // ¼ res иррадианс
@group(1) @binding(2) var g_albedo: texture_2d<f32>;
@group(1) @binding(3) var g_depth: texture_depth_2d;
@group(1) @binding(4) var linear_sampler: sampler;
@group(1) @binding(5) var g_normal_rough: texture_2d<f32>;
@group(1) @binding(6) var ssao_tex: texture_2d<f32>;
@group(1) @binding(7) var g_metal: texture_2d<f32>; // gbuffer2: shading model (SG12)
// Reflection-пробы (Этап 4 плана «аналог HDRP»): куб-кэш (сэмпл R с LOD
// по roughness), параметры активных проб (позиция+радиус, кромка+интенсив),
// BRDF LUT (split-sum масштаб Френеля — паритет env_specular) и маска
// промахов SSR (вес «SSR не покрыл пиксель»). Декларации тут, а не в
// общем файле — номера биндингов свои у gi_apply и ssr_fallback
// (прецедент дублирования g1_smith в env_spec_bake).
@group(1) @binding(8) var probe_cubes: texture_cube_array<f32>;
@group(1) @binding(9) var<uniform> probe_params: array<ProbeParams, 16>;
@group(1) @binding(10) var brdf_lut: texture_2d<f32>;
@group(1) @binding(11) var ssr_miss_tex: texture_2d<f32>; // R8: 1 = промах
// Маска GBuffer (R32U): код reflection-пробы объекта в битах 25..29
// (этап Г плана «отражения объектами сцены»: 0 Blend / 1 Off / 2+n Simple).
@group(1) @binding(12) var g_mask: texture_2d<u32>;

struct ProbeParams {
    pos_radius: vec4f, // xyz = точка захвата, w = радиус сферы (0 — слот пуст; у бокса 1.0 — маркер занятости)
    blend_int: vec4f,  // x = ширина кромки бленда, y = интенсивность, z = форма (0 сфера / 1 бокс), w = box projection
    box_center: vec4f, // xyz = мировой центр бокса (точка захвата + поворот·смещение)
    box_ext: vec4f,    // xyz = полуразмеры бокса
    inv_rot0: vec4f,   // обратный поворот бокса (мир → локаль бокса), строки 0..2
    inv_rot1: vec4f,
    inv_rot2: vec4f,
}

// Локальные координаты точки/направления в боксе пробы (мир → локаль).
// Дублируется в ssr_fallback.wgsl (номера биндингов свои — прецедент
// дублирования g1_smith в env_spec_bake).
fn probe_box_local(p: ProbeParams, world: vec3f) -> vec3f {
    let d = world - p.box_center.xyz;
    return vec3f(
        dot(p.inv_rot0.xyz, d),
        dot(p.inv_rot1.xyz, d),
        dot(p.inv_rot2.xyz, d),
    );
}

// Вес пробы в точке (этап Б плана «отражения объектами сцены»):
// сфера — дистанционная кромка (поведение v1, бит-паритет); бокс —
// SDF: снаружи 0, внутри фейд от ближайшей грани на кромку бленда
// (семантика Unity Blend Distance).
fn probe_weight(p: ProbeParams, world: vec3f) -> f32 {
    if (p.blend_int.z < 0.5) {
        let d = distance(world, p.pos_radius.xyz);
        return 1.0 - smoothstep(p.pos_radius.w - p.blend_int.x, p.pos_radius.w, d);
    }
    let pl = probe_box_local(p, world);
    let q = abs(pl) - p.box_ext.xyz;
    if (q.x > 0.0 || q.y > 0.0 || q.z > 0.0) {
        return 0.0; // снаружи бокса
    }
    let d_in = -max(q.x, max(q.y, q.z)); // дистанция до ближайшей грани
    return smoothstep(0.0, max(p.blend_int.x, 1e-3), d_in);
}

// Box projection (параллакс-коррекция, как у Unity): направление сэмпла —
// из точки захвата в пересечение луча (фрагмент + R) с внутренностью
// бокса. Промах/фрагмент снаружи — направление без коррекции.
fn probe_project_dir(p: ProbeParams, world: vec3f, r: vec3f) -> vec3f {
    let pl = probe_box_local(p, world);
    var rl = vec3f(
        dot(p.inv_rot0.xyz, r),
        dot(p.inv_rot1.xyz, r),
        dot(p.inv_rot2.xyz, r),
    );
    // Страж деления: нулевая компонента луча — «бесконечный» шаг (слеб
    // по этой оси не ограничивает пересечение).
    rl = select(vec3f(1e-9), rl, abs(rl) > vec3f(1e-9));
    let he = p.box_ext.xyz;
    let t1 = (-he - pl) / rl;
    let t2 = (he - pl) / rl;
    let tmin = max(max(min(t1.x, t2.x), min(t1.y, t2.y)), min(t1.z, t2.z));
    let tmax = min(min(max(t1.x, t2.x), max(t1.y, t2.y)), max(t1.z, t2.z));
    if (tmax <= 0.0 || tmin > tmax) {
        return r;
    }
    let hit_local = pl + rl * tmax;
    // Локаль → мир: поворот вперёд = транспонирование обратного
    // (ортонормированный).
    let hit_world = p.box_center.xyz + p.inv_rot0.xyz * hit_local.x
        + p.inv_rot1.xyz * hit_local.y + p.inv_rot2.xyz * hit_local.z;
    return normalize(hit_world - p.pos_radius.xyz);
}


// Интенсивность одного косинус-луча — физическая единица: оценка
// albedo × ⟨радианс попадания⟩ с косинус-сэмплингом несмещённа
// (cosθ/π · PDF cosθ/π = 1), тот же масштаб, что у эталона pathtrace.wgsl
// (webray). Колено в gi_trace гасит лишь хвост светлячков.
const GI_INTENSITY = 1.0;
// Доля, с которой SSAO затемняет непрямой свет (1-луч слеп к мелкой окклюзии).
const AO_GUIDE = 0.4;

// Косинус-боссинг: k объединяет 1/π и интенсивность одного луча.
// post.z — общий выключатель GI (GRAPHON_GI=0). AO-гид: непрямой свет
// в окклюдированных складках темнее.
fn gi_bossing(irradiance: vec3f, albedo: vec3f, ao: f32) -> vec3f {
    let intensity = select(GI_INTENSITY, frame.ssrtgi_quality.z, frame.ssrtgi_filter.z > 0.5);
    return irradiance * albedo * intensity * frame.post.z * mix(1.0, ao, AO_GUIDE);
}

// Вклад reflection-проб (Этап 4 плана «аналог HDRP») — остаток веса
// после SSR: где луч SSR попал в экран (miss=0), проба молчит; где
// промахнулся (miss=1), в объёме пробы она замещает небо-фолбэк
// (ssr_fallback гасит его по тому же весу). С SSR выключенным
// (frame.post.y < 0.5) небо-IBL влажет кадр целиком (бинарный мост
// shading.wgsl) — проб не добавляем. Накопление веса — HDRP-style:
// проба добирает 1 − w_acc, перебор по возрастанию слота.
const PROBE_MIPS: f32 = 8.0; // зеркало PROBE_CUBE_MIPS на Rust

fn probe_reflection(
    uv: vec2f, world: vec3f, n: vec3f, v: vec3f,
    rough: f32, f0: vec3f, ao: f32,
) -> vec3f {
    if (frame.post.y < 0.5) {
        return vec3f(0.0);
    }
    let miss = textureSampleLevel(ssr_miss_tex, linear_sampler, uv, 0.0).r;
    if (miss < 0.01) {
        return vec3f(0.0);
    }
    // Код пробы объекта (этап Г): Off — без проб (SSR/небо остаются),
    // Simple — только якорный слот, Blend — перебор по весу (ниже).
    let mask_dims = textureDimensions(g_mask);
    let pcode = (textureLoad(g_mask, vec2i(uv * vec2f(mask_dims)), 0).x
        >> MASK_PROBE_SHIFT) & MASK_PROBE_MASK;
    if (pcode == 1u) {
        return vec3f(0.0);
    }
    let r_base = reflect(-v, n);
    let lod = rough * (PROBE_MIPS - 1.0);
    var acc = vec3f(0.0);
    var w_acc = 0.0;
    // Simple (этап Г): единственный якорный слот; слот пуст/вне влияния —
    // вклада нет (небо-фолбэк гасит ssr_fallback по тому же коду).
    if (pcode >= 2u) {
        let slot = pcode - 2u;
        let p = probe_params[slot];
        if (p.pos_radius.w > 0.0) {
            let w = probe_weight(p, world);
            if (w > 0.0) {
                var r = r_base;
                if (p.blend_int.z > 0.5 && p.blend_int.w > 0.5) {
                    r = probe_project_dir(p, world, r_base);
                }
                let radiance = textureSampleLevel(
                    probe_cubes, linear_sampler, r, i32(slot), lod,
                ).rgb;
                acc = radiance * (w * p.blend_int.y * miss);
                w_acc = w;
            }
        }
    }
    for (var i = 0u; i < 16u; i++) {
        if (pcode >= 2u) {
            break; // Simple обработан выше
        }
        let p = probe_params[i];
        if (p.pos_radius.w <= 0.0 || w_acc >= 1.0) {
            continue;
        }
        // Сфера/бокс — общий вес (box-SDF у бокса); кромка как в v1.
        let w = probe_weight(p, world);
        if (w <= 0.0) {
            continue;
        }
        let remaining = 1.0 - w_acc;
        let take = min(w, remaining);
        // Box projection (этап Б): у бокса с включённым projection луч
        // корректируется пересечением с внутренностью бокса.
        var r = r_base;
        if (p.blend_int.z > 0.5 && p.blend_int.w > 0.5) {
            r = probe_project_dir(p, world, r_base);
        }
        let radiance = textureSampleLevel(
            probe_cubes, linear_sampler, r, i32(i), lod,
        ).rgb;
        acc += radiance * (take * p.blend_int.y * miss);
        w_acc += take;
    }
    if (w_acc <= 0.0) {
        return vec3f(0.0);
    }
    // Split-sum: скалярная часть Френеля из LUT (паритет env_specular).
    let n_dot_v = clamp(dot(n, v), 0.0, 1.0);
    let dims = textureDimensions(brdf_lut);
    let brdf = textureLoad(
        brdf_lut,
        vec2i(vec2f(n_dot_v, rough) * vec2f(dims - vec2u(1u)) + vec2f(0.5)),
        0,
    ).rg;
    return acc * (f0 * brdf.x + brdf.y) * ao;
}

// Фильтр апсемпла ¼-буфера (фаза 5c): ядро 3×3 в ¼-текселях, радиус
// масштабируется BRDF-лобой (roughness), веса — глубина, нормаль (лоба),
// SSAO (гид-стоппер).
// Four taps instead of the full 3x3 RGB kernel. Guide the actual texel being
// sampled (centre depth, normal and AO), not a different bilinear footprint.
fn ycocg_filter(uv:vec2f, depth:f32, n:vec3f, ao:f32, rough:f32)->vec3f {
    let dim=vec2i(textureDimensions(gi));
    let full=vec2i(textureDimensions(g_depth));
    let lattice=uv*vec2f(dim)-0.5;
    let base=vec2i(floor(lattice));
    let f=fract(lattice);
    let radius=frame.ssrtgi_quality.w;
    if radius==0.0 {return textureSampleLevel(gi,linear_sampler,uv,0).rgb;}
    let extent=clamp(radius*mix(0.6,2.4,rough),0.25,8.0);
    let z=linear_depth(depth);
    var sum=vec3f(0);var total=0.0;
    for(var i=0u;i<4u;i++) {
        let off=vec2i(i32(i&1u),i32(i>>1u));
        let wi=select(1-f,f,off==vec2i(1));let bilinear=wi.x*wi.y;
        let tap=clamp(vec2i(round(lattice+(vec2f(base+off)-lattice)*extent)),vec2i(0),dim-1);
        let uv_t=(vec2f(tap)+0.5)/vec2f(dim);
        let px=min(vec2i(uv_t*vec2f(full)),full-1);
        let dz=abs(linear_depth(textureLoad(g_depth,px,0))-z);
        let wz=1.0-clamp(dz/max(frame.ssrtgi_filter.x*max(z,0.5),1.e-6),0.0,1.0);
        let n_t=g1_normal(textureLoad(g_normal_rough,px,0));
        let wn=select(1.0,pow(max(dot(n,n_t),0.0),max(0.001,frame.ssrtgi_filter.y)),frame.ssrtgi_filter.y>0);
        let ao_t=textureSampleLevel(ssao_tex,linear_sampler,uv_t,0).r;
        let w=bilinear*wz*wn*exp(-abs(ao_t-ao)*6.0);
        sum+=w*textureLoad(gi,tap,0).rgb;total+=w;
    }
    if total<0.001 {return textureLoad(gi,clamp(vec2i(round(lattice)),vec2i(0),dim-1),0).rgb;}
    return sum/total;
}

fn gi_filter(uv: vec2f, depth: f32, n_c: vec3f, ao_c: f32, rough: f32) -> vec3f {
    if frame.ssrtgi_filter.z > 1.5 {return ycocg_filter(uv,depth,n_c,ao_c,rough);}
    let rgb = frame.ssrtgi_filter.z > 0.5;
    let radius = select(1.0, frame.ssrtgi_quality.w, rgb);
    if radius == 0.0 {
        return textureSampleLevel(gi, linear_sampler, uv, 0).rgb;
    }
    let depth_tolerance = select(0.15, frame.ssrtgi_filter.x, rgb);
    let normal_power = select(2.0, frame.ssrtgi_filter.y, rgb);
    let gi_dims = vec2f(textureDimensions(gi));
    let texel = 1.0 / gi_dims;
    let d_dims = vec2f(textureDimensions(g_depth));
    let z_c = linear_depth(depth);
    var lobe = mix(0.6, 2.4, rough);
    if radius != 1.0 { lobe *= radius; }

    var sum = vec3f(0.0);
    var total = 0.0;
    for (var j = -1; j <= 1; j++) {
        for (var i = -1; i <= 1; i++) {
            let tap_uv = clamp(uv + vec2f(f32(i), f32(j)) * texel * lobe, vec2f(0.0), vec2f(1.0));
            let tap = textureSampleLevel(gi, linear_sampler, tap_uv, 0).rgb;

            let d_tap = textureLoad(g_depth, vec2i(tap_uv * d_dims), 0);
            let w_depth = 1.0 - clamp(abs(linear_depth(d_tap) - z_c)
                / (depth_tolerance * max(z_c, 0.5)), 0.0, 1.0);

            let g1_t = textureSampleLevel(g_normal_rough, linear_sampler, tap_uv, 0);
            let n_t = g1_normal(g1_t);
            let n_dot = max(dot(n_c, n_t), 0.0);
            var w_lobe = 1.0;
            if normal_power == 2.0 {
                w_lobe = pow(n_dot, 2.0);
            } else if normal_power > 0.0 {
                w_lobe = pow(n_dot, normal_power);
            }

            let ao_t = textureSampleLevel(ssao_tex, linear_sampler, tap_uv, 0).r;
            let w_ao = exp(-abs(ao_t - ao_c) * 6.0);

            let w = w_depth * w_lobe * w_ao;
            sum += tap * w;
            total += w;
        }
    }
    if (total < 0.01) {
        return textureSampleLevel(gi, linear_sampler, uv, 0).rgb;
    }
    return sum / total;
}

@fragment
fn fs_gi_apply(in: VsOut) -> @location(0) vec4f {
    let mode = i32(frame.params.y + 0.5);
    if mode >= 52 && mode <= 61 { return vec4f(0.0, 0.0, 0.0, 1.0); }
    let color = textureSampleLevel(scene, linear_sampler, in.uv, 0).rgb;
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    let depth = textureLoad(g_depth, pix, 0);
    if (depth >= 1.0) {
        // Небо не боссится; в дебаге indirect на небе нулевой.
        return vec4f(select(vec3f(0.0), color, mode < 15), 1.0);
    }

    let g0 = textureSampleLevel(g_albedo, linear_sampler, in.uv, 0);
    let albedo = g0.rgb;
    let g1 = textureSampleLevel(g_normal_rough, linear_sampler, in.uv, 0);
    let n_c = g1_normal(g1);
    let rough = g1_rough(g0, g1);
    let ao = textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r;

    // Кастомное освещение (SG12): режим 2 (полный Unlit-ящик) гасит и GI.
    // Код ×0.5 — декод с порогом (RGBA8 unorm).
    let shading_model = textureSampleLevel(g_metal, linear_sampler, in.uv, 0).b * 2.0;
    if (shading_model >= 1.5) {
        return vec4f(select(vec3f(0.0), color, mode < 15), 1.0);
    }

    if (mode == 16) {
        // gi_raw: без 3×3-фильтра — видно, что фильтр добавляет.
        let raw = textureSampleLevel(gi, linear_sampler, in.uv, 0).rgb;
        return vec4f(gi_bossing(raw, albedo, ao) * 2.0, 1.0);
    }

    // Depth-aware апсемпл с лоба-радиусом и AO-гидом (фаза 5c).
    let indirect = gi_bossing(gi_filter(in.uv, depth, n_c, ao, rough), albedo, ao);

    if (mode == 15) {
        return vec4f(indirect * 2.0, 1.0); // изолированный вклад GI
    }
    // Reflection-пробы: остаток веса после SSR (только промахи, только
    // в объёме проб). Металл красит F0 альбедо — паритет shading/ssr.
    let g2 = textureSampleLevel(g_metal, linear_sampler, in.uv, 0);
    let f0 = mix(vec3f(0.04), albedo, g2.r);
    let world = world_pos(in.uv, depth);
    let view_dir = normalize(frame.camera_pos.xyz - world);
    let n_world = g1_normal_world(g1);
    let probe = probe_reflection(in.uv, world, n_world, view_dir, rough, f0, ao);
    return vec4f(color + indirect + probe, 1.0);
}

// SH diagnostics are display-space encodings of the actual validated gather.
fn gi_sh_debug(mode: i32, g: GiShGather, world: vec3f, n: vec3f) -> vec3f {
    if mode == 61 {
        if frame.debug_extra.w > 0.5 { return vec3f(0.0); }
        let c = select(0.0, g.confidence, g.valid);
        if c >= 1.0 { return vec3f(0.0); }
        return vec3f(hybrid_probe_sample(world,n).coverage * (1.0-c));
    }
    if !g.valid { return vec3f(0.0); }
    if mode == 52 {
        let l0 = max(g.sh.coeff[0],vec3f(0.0));
        return l0/(1.0+l0);
    }
    if mode >= 53 && mode <= 55 {
        // X,Y,Z (storage order 0,Y,Z,X); neutral gray is zero.
        let band = array<u32,3>(3u,1u,2u)[u32(mode-53)];
        let c = g.sh.coeff[band];
        return 0.5 + 0.5*c/(1.0+abs(c));
    }
    let luma = vec3f(0.2126,0.7152,0.0722);
    let moment = vec3f(dot(g.sh.coeff[3],luma),dot(g.sh.coeff[1],luma),dot(g.sh.coeff[2],luma));
    let magnitude = length(moment);
    if mode == 56 { return select(vec3f(0.0), 0.5 + 0.5*moment/max(magnitude,1e-6), magnitude > 1e-6); }
    if mode == 57 { return vec3f(clamp(magnitude / max(1.1547005*dot(g.sh.coeff[0],luma),1e-6),0.0,1.0)); }
    if mode == 58 { return vec3f(g.confidence); }
    if mode == 59 { return vec3f(clamp(g.sample_count/32.0,0.0,1.0)); }
    // Red = fresh/rejected, green = reprojected. Reset/temporal-off also fresh.
    return vec3f(g.fresh_fraction, 1.0-g.fresh_fraction, 0.0);
}

// Directional variant uses the same scene/reflection composition as the
// RGB variant. The extra group exists only in this pipeline.
@fragment
fn fs_gi_apply_directional(in: VsOut) -> @location(0) vec4f {
    let mode = i32(frame.params.y + 0.5);
    let debug_sh = mode >= 52 && mode <= 61;
    let debug_gi = mode == 15 || mode == 16 || debug_sh;
    let dims = vec2i(textureDimensions(directional_depth));
    let pix = clamp(vec2i(in.pos.xy), vec2i(0), dims - 1);
    let color = textureLoad(scene, pix, 0).rgb;
    let depth = textureLoad(directional_depth, pix, 0);
    if !(depth >= 0.0 && depth < 1.0) {
        return vec4f(select(color, vec3f(0.0), debug_gi), 1.0);
    }
    let g0 = textureLoad(g_albedo, pix, 0);
    let g1 = textureLoad(g_normal_rough, pix, 0);
    let g2 = textureLoad(g_metal, pix, 0);
    let mask = textureLoad(g_mask, pix, 0).x;
    // Forward opaque has already written its radiance into the SSR/GI input.
    // Forward fills the complete GBuffer contract, so both render paths get
    // the same directional GI/probe resolve. Unlit remains excluded.
    if !debug_sh && g2.b * 2.0 >= 1.5 {
        return vec4f(select(color, vec3f(0.0), debug_gi), 1.0);
    }
    let n = g1_normal_world(g1);
    if !(all(abs(n) <= vec3f(1.01)) && dot(n, n) > 0.5) {
        return vec4f(select(color, vec3f(0.0), debug_gi), 1.0);
    }
    let rough = g1_rough(g0, g1);
    let ssao = textureSampleLevel(ssao_tex, linear_sampler, in.uv, 0).r;
    var ao = ssao;
    if frame.sao.x > 0.5 {
        ao = min(ao, textureSampleLevel(directional_sao, linear_sampler, in.uv, 0).r);
    }
    let world = world_pos(in.uv, depth);
    if debug_sh {
        let gathered = gi_sh_gather(in.uv, linear_depth(depth), n, mask, false);
        return vec4f(gi_sh_debug(mode, gathered, world, n), 1.0);
    }
    var indirect = vec3f(0.0);
    if frame.post.z > 0.5 && g2.r < 1.0 && frame.normals.w > 0.0 {
        let resolved = gi_sh_reconstruct(in.uv, linear_depth(depth), n, mask, mode == 16);
        let fallback = mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, n.y * 0.5 + 0.5) * SH_PI;
        var irradiance = select(fallback, resolved.irradiance, resolved.valid);
        if frame.debug_extra.w < 0.5 { irradiance = gi_sh_hybrid(resolved, world, n, fallback); }
        indirect = gi_sh_diffuse(irradiance, g0.rgb, g2.r, ao) * frame.normals.w;
    }
    if debug_gi { return vec4f(indirect * 2.0, 1.0); }
    let view_dir = normalize(frame.camera_pos.xyz - world);
    let f0 = mix(vec3f(0.04), g0.rgb, g2.r);
    let probe = probe_reflection(in.uv, world, n, view_dir, rough, f0, ssao);
    return vec4f(color + indirect + probe, 1.0);
}

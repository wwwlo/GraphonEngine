#import "cloud_sun.wgsl"
// Интеграция тумана по лучу: march по срезам фроксель-объёма,
// inscatter с транссмиттансом. Пишет fogged = T·scene + Σ inscatter.
// Небо (depth=1) тоже туманится — атмосферная перспектива.
//
// Сетка тома по Z линейна по [near, min(cam_far, fog.max_distance)]
// (слот wind.z FogParams — единая точка правды с fog_scatter.wgsl и
// reset-ключом fog_scene_key): марш в пространстве тома, луч кончается
// на дальности тома (дальше — транссмиттанс зафиксирован, тумана нет).

#import "common.wgsl"
#import "cloud_density.wgsl"
#import "aurora.wgsl"
#import "rainbow.wgsl"

struct FogApplyOut {
    @location(0) color: vec4f,
    @location(1) mask: f32,
}

// Interleaved gradient noise (Jimenez): пространственно низкочастотный
// синий дизер-паттерн — подходит для смещения фазы марша (белый хэш дал бы
// видимую пиксельную структуру).
fn ign(p: vec3f) -> f32 {
    return fract(52.9829189 * fract(0.06711056 * p.x + 0.00583715 * p.y + 0.00623 * p.z));
}

// Дальность тома (wind.z) — тот же FogParams, что в fog_scatter.wgsl
// (поля info/profile/domain/bands интегратору не нужны; читаются wind.z и sky).
// Порядок полей = порядок записи на CPU (renderer_prepare.rs).
struct FogParams {
    info: vec4f,
    wind: vec4f,
    profile: vec4f,
    domain: vec4f,
    bands: array<vec4f, 8>,
    sky: vec4f,
}

@group(1) @binding(0) var volume: texture_3d<f32>;
@group(1) @binding(1) var vol_sampler: sampler;
@group(1) @binding(2) var g_depth: texture_depth_2d;
@group(1) @binding(3) var scene: texture_2d<f32>;
@group(1) @binding(4) var<uniform> fog_params: FogParams;
@group(1) @binding(5) var particle_depth: texture_depth_2d;

@group(1) @binding(6) var solar_atlas: texture_depth_2d;
@group(1) @binding(7) var solar_sampler: sampler_comparison;

struct FogCloudLayer {
    layer: vec4f,  // base_m, thickness_m, sea_level_m, active flag
    limits: vec4f, // max layer distance (m), manual moisture
    emission: vec4f,
    ribbons: vec4f,
};

@group(2) @binding(0) var air_light: texture_3d<f32>;
@group(2) @binding(1) var air_transmission: texture_3d<f32>;
@group(2) @binding(4) var clean_sky: texture_2d<f32>;
@group(2) @binding(5) var cloud_aux: texture_2d<f32>;
@group(2) @binding(2) var cloud_scatter: texture_2d<f32>;
@group(2) @binding(3) var<uniform> fog_cloud: FogCloudLayer;

fn camera_sun_visibility() -> f32 {
    let eye = frame.camera_pos.xyz;
    let clouds = cloud_sun(eye);
    if frame.shadows.x <= 0. { return clouds; }
    for (var i = 0u; i < u32(frame.shadow_params.x); i++) {
        let p = frame.csm[i] * vec4f(eye, 1.);
        if all(abs(p.xy) < vec2f(0.999)) && p.z >= 0. && p.z <= 1. {
            let uv = cascade_tile(i) + vec2f(0.25) + p.xy * vec2f(0.25, -0.25);
            let light = textureSampleCompareLevel(solar_atlas, solar_sampler, uv, p.z - 0.0001);
            return clouds * mix(1., light, frame.shadows.x);
        }
    }
    return clouds;
}

struct AirLT { l: vec3f, t: vec3f }
struct LocalFog { l: vec3f, t: f32 }
struct MediumSeg { l: vec3f, t: vec3f }

fn fc_sample_air(uv: vec2f, dist_m: f32) -> AirLT {
    if dist_m <= 0.0 {
        return AirLT(vec3f(0.0), vec3f(1.0));
    }
    let uvw = air_coords(uv, dist_m);
    return AirLT(
        textureSampleLevel(air_light, vol_sampler, uvw, 0.0).rgb,
        textureSampleLevel(air_transmission, vol_sampler, uvw, 0.0).rgb,
    );
}

// Local froxel fog only (Lnear, Tnear relative to segment start), over the part
// of [d0_m, d1_m] (metres from eye along the ray) inside the fog volume range.
fn fc_fog_segment(in_uv: vec2f, d0_m: f32, d1_m: f32, jz: f32, near: f32, fog_far: f32, ray_scale: f32, vol_slices: f32) -> LocalFog {
    if fog_params.sky.w<0.5 {return LocalFog(vec3f(0.),1.);}
    let span_range = max(fog_far - near, 1e-3);
    let nd_lo = clamp((d0_m / ray_scale - near) / span_range, 0.0, 1.0);
    let nd_hi = clamp((d1_m / ray_scale - near) / span_range, 0.0, 1.0);
    if nd_hi <= nd_lo {
        return LocalFog(vec3f(0.0), 1.0);
    }
    var l = vec3f(0.0);
    var t = 1.0;
    for (var i = 0; i < i32(vol_slices); i++) {
        let nd0 = f32(i) / vol_slices;
        let nd1 = f32(i + 1) / vol_slices;
        let seg_nd = min(nd1, nd_hi) - max(nd0, nd_lo);
        if seg_nd <= 0.0 {
            continue;
        }
        let froxel = textureSampleLevel(volume, vol_sampler, vec3f(in_uv, (f32(i) + 0.5 + jz) / vol_slices), 0.0);
        let seg_meters = seg_nd * span_range * ray_scale;
        let ext = max(froxel.a, 0.0);
        let step_trans = exp(-ext * seg_meters);
        let integrated_distance = select(seg_meters, (1.0 - step_trans) / max(ext, 1e-6), ext > 1e-6);
        l += t * max(froxel.rgb, vec3f(0.0)) * integrated_distance;
        t *= step_trans;
    }
    return LocalFog(l, t);
}

// Air (exact LUT segment composition) + local froxel fog over [d0_m, d1_m],
// expressed relative to d0_m: L_seg, T_seg compose via L = L1 + T1 * L2.
fn fc_segment_air_fog(in_uv: vec2f, air_uv: vec2f, d0_m: f32, d1_m: f32, jz: f32, near: f32, fog_far: f32, ray_scale: f32, vol_slices: f32) -> MediumSeg {
    if d1_m <= d0_m {
        return MediumSeg(vec3f(0.0), vec3f(1.0));
    }
    let a0 = fc_sample_air(air_uv, d0_m);
    let a1 = fc_sample_air(air_uv, d1_m);
    let denom = max(a0.t, vec3f(1e-3));
    let t_air = a1.t / denom;
    let l_air = max(a1.l - a0.l, vec3f(0.0)) / denom;
    let fg = fc_fog_segment(in_uv, d0_m, d1_m, jz, near, fog_far, ray_scale, vol_slices);
    let t_air_mid = sqrt(max(t_air, vec3f(0.0)));
    let l = l_air * fg.t + fg.l * t_air_mid;
    let t = t_air * fg.t;
    return MediumSeg(max(l, vec3f(0.0)), clamp(t, vec3f(0.0), vec3f(1.0)));
}

fn air_coords(uv: vec2f, meters: f32) -> vec3f {
    let n = vec3f(textureDimensions(air_light));
    let z = sqrt(clamp(meters / 100000., 0., 1.));
    return (vec3f(uv,z)*(n-1.)+0.5)/n;
}

@fragment
fn fs_fog_apply(in: VsOut) -> FogApplyOut {
    let dims = textureDimensions(g_depth);
    let pix = vec2i(in.uv * vec2f(dims));
    var depth = textureLoad(g_depth, pix, 0);
    if fog_params.sky.z > 0.5 {
        depth = min(depth, textureLoad(particle_depth, pix, 0));
    }

    let mode=i32(frame.params.y+0.5);
    if mode>=84 && mode<=87 {
        var value=select(0.,1.,mode==84);
        if mode==86 {
            // Show the solar map itself, including when the view is entirely sky.
            value=1.;
            if frame.sky.x>2.5 {value=cloud_shadow_bilinear(cloud_shadow_map,in.uv);}
        }
        else if fog_cloud.layer.w>0.5 {
            let aux=textureLoad(cloud_aux,pix,0);
            value=select(aux.x,log2(1.+aux.y)/log2(151.),mode==85);
            if mode==84 {value=textureLoad(cloud_scatter,pix,0).a;}
        }
        return FogApplyOut(vec4f(vec3f(value),1.),0.);
    }
    let near = frame.misc.x;
    let cam_far = frame.misc.y;
    let fog_far = fog_params.wind.z;
    let vol_slices = select(0.,f32(textureDimensions(volume).z),fog_params.sky.w>0.5);

    // Небо (depth=1): наложение тумана выбирается режимом fog_params.sky.x:
    // 0 — выкл: env-небо (HDRI/шейдер-граф, frame.sky.x > 0) без тумана,
    //     как раньше (equirect несёт собственную атмосферу, полный марш
    //     заливал горизонт в молоко);
    // 1 — смешивание: полный туман смешивается с сырым небом по sky.y;
    // 2 — как процедурное: env-небо туманится тем же маршем.
    // Процедурное небо (frame.sky.x == 0) туманится всегда — режимы его
    // не касаются.
    let env_sky = frame.sky.x == 1.0 && depth >= 1.0;
    let air = frame.sky.x > 1.5 && depth < 1.;
    var air_uv = vec2f(0.);
    var air_l = vec3f(0.);
    var air_t = vec3f(1.);
    if air {
        let d = normalize((frame.inv_view * vec4f(frustum_ray_view(in.uv), 0.)).xyz);
        air_uv = vec2f(atan2(d.z,d.x)/6.28318530718+0.5,acos(clamp(d.y,-1.,1.))/3.14159265359);
    }
    if (env_sky && fog_params.sky.x < 0.5) {
        let sky = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
        return FogApplyOut(vec4f(sky, 1.0), 0.0);
    }

    // Глубина конца луча: фрагмент или бесконечность (небо — cam_far,
    // дальше дальности тома всё равно clamp'ится).
    var frag_view_z = cam_far;
    if (depth < 1.0) {
        frag_view_z = linear_depth(depth);
    }
    // Конец луча в долях дальности тома: небо и дальняя геометрия
    // (за пределами тома) дают 1 — march по всем срезам.
    let frag_nd = clamp((frag_view_z - near) / (fog_far - near), 0.0, 1.0);

    var bow = vec3f(0.);
    if fog_cloud.limits.y > 0. && frame.sun_dir.w > 0. && frame.sun_dir.y > 0. {
        let ray = world_pos(in.uv, 1.) - world_pos(in.uv, 0.);
        let distance = select(length(world_pos(in.uv, depth) - frame.camera_pos.xyz), 1e6, depth >= 1.);
        let energy = frame.sun_dir.w * dot(frame.sun_color.rgb, vec3f(0.2126, 0.7152, 0.0722));
        bow = rainbow(normalize(ray), frame.sun_dir.xyz, fog_cloud.limits.y, energy, camera_sun_visibility(), distance);
    }

    // Volumetric cloud interval inside stage-2 air + local fog composition.
    // Cloud trace already clips its interval to the nearest opaque/particle
    // surface; here we use the identical interval and compose L = Ln + Tn*Lf.
    if fog_cloud.layer.w > 0.5 && frame.sky.x > 1.5 {
        let ray_scale_v = length(frustum_ray_view(in.uv));
        let jz_v = ign(vec3f(vec2f(pix), 0.0)) - 0.5;
        let cam_pos = frame.camera_pos.xyz;
        let ray_o = world_pos(in.uv, 0.0);
        let dir_v = normalize(world_pos(in.uv, 1.0) - ray_o);
        let cam_off = dot(ray_o - cam_pos, dir_v);
        let air_uv_v = vec2f(atan2(dir_v.z, dir_v.x) / 6.28318530718 + 0.5, acos(clamp(dir_v.y, -1.0, 1.0)) / 3.14159265359);

        let base = fog_cloud.layer.x;
        let thick = fog_cloud.layer.y;
        let sea = fog_cloud.layer.z;
        let raw = textureSampleLevel(scene, vol_sampler, in.uv, 0.0).rgb;
        let is_sky = depth >= 1.0;

        var d_end_ray = 100000000.0;
        var d_end_cam = 100000000.0;
        if !is_sky {
            d_end_ray = max(0.0, dot(world_pos(in.uv, depth) - ray_o, dir_v));
            d_end_cam = max(0.0, d_end_ray + cam_off);
        }
        let iv = cloud_layer_interval(ray_o, dir_v, sea, base, thick, min(d_end_ray, fog_cloud.limits.x));
        let cs = textureLoad(cloud_scatter, clamp(pix, vec2i(0), vec2i(dims) - vec2i(1)), 0);
        let l_c = select(vec3f(0.),max(cs.rgb, vec3f(0.0)),iv.y>iv.x);
        let t_c = select(1.,clamp(cs.a, 0.0, 1.0),iv.y>iv.x);

        var a_m = 0.0;
        var b_m = 0.0;
        if iv.y > iv.x {
            a_m = max(0.0, iv.x + cam_off);
            b_m = max(a_m, min(iv.y + cam_off, d_end_cam));
        }
        // Split the air integral at the radiance-weighted distance within the
        // cloud, keeping haze in front of distant clouds at grazing angles.
        let contribution = textureLoad(cloud_aux,pix,0).y * 1000.0 + cam_off;
        let split = clamp(contribution, a_m, b_m);
        let near_seg = fc_segment_air_fog(in.uv, air_uv_v, 0.0, split, jz_v, near, fog_far, ray_scale_v, vol_slices);
        let mid_air = fc_segment_air_fog(in.uv, air_uv_v, split, b_m, jz_v, near, fog_far, ray_scale_v, vol_slices);
        let l_mid = l_c + t_c * mid_air.l;
        let t_mid = vec3f(t_c) * mid_air.t;

        if is_sky {
            // Clean sky already holds full air + ground + disk. Replace only the
            // [a, b] clean-air interval; beyond b keep clean air/fog exactly once.
            let fog_limit = fog_far * ray_scale_v;
            let split_m = max(b_m, fog_limit);
            let tail_local = fc_segment_air_fog(in.uv, air_uv_v, b_m, split_m, jz_v, near, fog_far, ray_scale_v, vol_slices);
            let a_end = fc_sample_air(air_uv_v, split_m);
            let dim=vec2f(textureDimensions(clean_sky));
            let sky=textureSampleLevel(clean_sky,vol_sampler,(0.5+air_uv_v*(dim-1.))/dim,0.).rgb;
            let disk=sky_radiance(dir_v,1.)-sky_gradient(dir_v);
            let glow = aurora_flat(dir_v, cam_pos.y - sea, fog_cloud.emission, fog_cloud.ribbons);
            let clean=sky+glow+select(vec3f(0.),disk,dir_v.y>=frame.ambient_sky.w);
            let after_tail_at_split = (clean - a_end.l) / max(a_end.t, vec3f(0.05));
            let far_at_b = tail_local.l + tail_local.t * after_tail_at_split;
            let out_sky = near_seg.l + near_seg.t * (l_mid + t_mid * far_at_b);
            let t_all = near_seg.t * t_mid * tail_local.t;
            let mean_t = (t_all.x + t_all.y + t_all.z) / 3.0;
            return FogApplyOut(vec4f(max(out_sky, vec3f(0.0)) + bow * near_seg.t, 1.0), clamp(1.0 - mean_t, 0.0, 1.0));
        }

        let far_seg = fc_segment_air_fog(in.uv, air_uv_v, b_m, d_end_cam, jz_v, near, fog_far, ray_scale_v, vol_slices);
        let out_geo = near_seg.l + near_seg.t * (l_mid + t_mid * (far_seg.l + far_seg.t * raw));
        let t_all_g = near_seg.t * t_mid * far_seg.t;
        let mean_tg = (t_all_g.x + t_all_g.y + t_all_g.z) / 3.0;
        return FogApplyOut(vec4f(max(out_geo, vec3f(0.0)) + bow * near_seg.t, 1.0), clamp(1.0 - mean_tg, 0.0, 1.0));
    }

    // Статический per-pixel IGN: туман уже накоплен во froxel-объёме, а
    // reactive TAA не усредняет его повторно. Кадровой член здесь давал
    // самостоятельное дрожание и экранные полосы при движении камеры.
    let jz = ign(vec3f(vec2f(pix), 0.0)) - 0.5;
    var inscatter = vec3f(0.0);
    var transmittance = 1.0;
    // Convert view-Z slice thickness to metres along the pixel ray.
    let ray_scale = length(frustum_ray_view(in.uv));
    for (var i = 0; i < i32(vol_slices); i++) {
        let nd0 = f32(i) / vol_slices;
        let nd1 = f32(i + 1) / vol_slices;
        // Сегмент луча внутри среза (отсечение до глубины фрагмента).
        let s0 = max(nd0, 0.0);
        let s1 = min(nd1, frag_nd);
        let seg_nd = s1 - s0;
        if (seg_nd <= 0.0) {
            continue;
        }

        let froxel = textureSampleLevel(
            volume,
            vol_sampler,
            vec3f(in.uv, (f32(i) + 0.5 + jz) / vol_slices),
            0.0,
        );
        let seg_meters = seg_nd * (fog_far - near) * ray_scale;
        let extinction = max(froxel.a, 0.0);
        let step_trans = exp(-extinction * seg_meters);
        // Analytic integration of constant coefficients within a froxel:
        // L += T * J * (1 - exp(-sigma_t * ds)) / sigma_t.
        // Euler's J * ds over-brightened dense media and violated the
        // Beer-Lambert contract already used by local Shader Graph Volume.
        let integrated_distance = select(
            seg_meters,
            (1.0 - step_trans) / max(extinction, 1e-6),
            extinction > 1e-6,
        );
        // Integrate clear-air intervals between non-empty local fog slices.
        if air && (extinction > 0. || any(froxel.rgb > vec3f(0.))) {
            let distance = (near + (s0+s1)*0.5*(fog_far-near))*ray_scale;
            let uvw = air_coords(air_uv,distance);
            let l = textureSampleLevel(air_light,vol_sampler,uvw,0.).rgb;
            inscatter += transmittance * (l-air_l);
            air_l = l;
            air_t = textureSampleLevel(air_transmission,vol_sampler,uvw,0.).rgb;
        }
        inscatter += transmittance * air_t * max(froxel.rgb, vec3f(0.0)) * integrated_distance;
        transmittance *= step_trans;
    }

    let raw = textureSampleLevel(scene, vol_sampler, in.uv, 0).rgb;
    var out = transmittance * raw + inscatter;
    if air {
        let uvw = air_coords(air_uv,frag_view_z*ray_scale);
        let l = textureSampleLevel(air_light,vol_sampler,uvw,0.).rgb;
        let t = textureSampleLevel(air_transmission,vol_sampler,uvw,0.).rgb;
        out = inscatter + transmittance * (l-air_l+t*raw);
    }
    // Отдельный R8 attachment — доля тумана для reactive TAA: у объёма
    // собственный параллакс, его нельзя накапливать по velocity геометрии/неба.
    var fog_amount = 1.0 - transmittance;
    // Смешивание: сырое небо против полностью затуманенного по sky.y.
    if (env_sky && fog_params.sky.x < 1.5) {
        let sky_blend = clamp(fog_params.sky.y, 0.0, 1.0);
        out = mix(raw, out, sky_blend);
        fog_amount *= sky_blend;
    }
    return FogApplyOut(vec4f(out + bow * transmittance, 1.0), clamp(fog_amount, 0.0, 1.0));
}

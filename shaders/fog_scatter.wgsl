#import "cloud_sun.wgsl"
// Froxel-рассеяние тумана (compute, Flax-стиль): сетка (экран/16)×64 срезов,
// Z линеен по view-глубине [near, min(cam_far, max_distance)] (дальность
// тома — fog_params.wind.z). rgb = коэффициент inscatter,
// a = экстинкция (плотность). Высотный профиль: exp(-y·falloff).
//
// Temporal-аккумуляция (UE VolumetricFog-стиль): центр фрокселя джиттерится
// внутри вокселя по 64-фазной таблице (8 Halton × 8 сдвигов решётки). Индекс
// фазы — integer-hash номера кадра: регулярный обход образовывал когерентную
// периодическую орбиту в EMA (дрожание и экранный хвост при движении), а
// декоррелированный порядок сходится к среднему без такой модуляции. Готовый
// фроксель блендится EMA с репроецированной историей (паритетный том прошлого
// кадра, w вес нового кадра — fog_params.info.w). Далёкий маленький источник
// перестаёт «перепрыгивать» между ячейками — усредняется по кадрам.
//
// У НЕПОДВИЖНОЙ камеры (wind.w < FOG_STATIC_EPS) фаза джиттера и сиды
// интерлива god rays ЗАМОРОЖЕНЫ: без кадрового шума EMA сходится к точке
// (~1 с), репроекция при статике тождественна. Та же метрика движения
// используется reactive TAA: м/кадр + хорда направления взгляда.

#import "common.wgsl"

@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;
@group(1) @binding(0) var volume: texture_storage_3d<rgba16float, write>;
@group(1) @binding(1) var shadow_atlas: texture_depth_2d;
@group(1) @binding(2) var shadow_sampler: sampler_comparison;
// Локальные туманные объёмы (число активных — post.godrays.y).
struct FogVolume {
    center_radius: vec4f,
    tint_density: vec4f,
}
struct LitMedium {
    world_to_uvw: mat4x4f,
    tint_density: vec4f,
    field: vec4f, // slot (-1 = analytic Box), scale, edge fade, noise
}
struct MediaBlock { spheres: array<FogVolume,16>, media: array<LitMedium,32> }
@group(1) @binding(3) var<uniform> fog_volumes: MediaBlock;
@group(1) @binding(4) var point_atlas: texture_depth_2d; // 38d: тени точечных
// Keep this layout identical to fog_apply: profile.rgb is the global tint;
// domain.xyz is base-height, accepted lit media count, noise texture valid.
struct FogParams {
    info: vec4f,
    wind: vec4f,
    profile: vec4f,
    domain: vec4f,
    bands: array<vec4f, 8>,
    sky: vec4f,
}
@group(1) @binding(5) var<uniform> fog_params: FogParams;
@group(1) @binding(6) var fog_noise: texture_2d<f32>;
@group(1) @binding(7) var fog_noise_sampler: sampler;
@group(1) @binding(8) var fog_field_0: texture_3d<f32>;
@group(1) @binding(9) var fog_field_1: texture_3d<f32>;
@group(1) @binding(12) var fog_field_2: texture_3d<f32>;
@group(1) @binding(13) var fog_field_3: texture_3d<f32>;
// История froxel-тома: паритетный том прошлого кадра (CPU меняет местами
// in/out каждый кадр). Сэмплер ClampToEdge — Repeat завернул бы край
// фрустума на противоположную сторону.
@group(1) @binding(10) var fog_hist: texture_3d<f32>;
@group(1) @binding(11) var fog_hist_sampler: sampler;

// 64 смещений центра фрокселя ([-0.5, 0.5) по осям): 8 Halton-точек
// (основания 2/3/5, индексы 1..8) × 8 решёточных сдвигов (шаг 1/8, fract —
// воксель — тор). Индекс выбирается хэшем кадра, а не циклическим обходом:
// регулярная последовательность давала низкочастотную орбиту в EMA.
const FOG_JITTER: array<vec3f, 64> = array<vec3f, 64>(
    vec3f(0.00000000, -0.16666667, -0.30000000), vec3f(-0.25000000, 0.16666667, -0.10000000),
    vec3f(0.25000000, -0.38888889, 0.10000000), vec3f(-0.37500000, -0.05555556, 0.30000000),
    vec3f(0.12500000, 0.27777778, -0.46000000), vec3f(-0.12500000, -0.27777778, -0.26000000),
    vec3f(0.37500000, 0.05555556, -0.06000000), vec3f(-0.43750000, 0.38888889, 0.14000000),
    vec3f(0.12500000, -0.04166667, -0.17500000), vec3f(-0.12500000, 0.29166667, 0.02500000),
    vec3f(0.37500000, -0.26388889, 0.22500000), vec3f(-0.25000000, 0.06944444, 0.42500000),
    vec3f(0.25000000, 0.40277778, -0.33500000), vec3f(0.00000000, -0.15277778, -0.13500000),
    vec3f(-0.50000000, 0.18055556, 0.06500000), vec3f(-0.31250000, -0.48611111, 0.26500000),
    vec3f(0.25000000, 0.08333333, -0.05000000), vec3f(0.00000000, 0.41666667, 0.15000000),
    vec3f(-0.50000000, -0.13888889, 0.35000000), vec3f(-0.12500000, 0.19444444, -0.45000000),
    vec3f(0.37500000, -0.47222222, -0.21000000), vec3f(0.12500000, -0.02777778, -0.01000000),
    vec3f(-0.37500000, 0.30555556, 0.19000000), vec3f(-0.18750000, -0.36111111, 0.39000000),
    vec3f(0.37500000, 0.20833333, 0.07500000), vec3f(0.12500000, -0.45833333, 0.27500000),
    vec3f(-0.37500000, -0.01388889, 0.47500000), vec3f(0.00000000, 0.31944444, -0.32500000),
    vec3f(-0.50000000, -0.34722222, -0.08500000), vec3f(0.25000000, 0.09722222, 0.11500000),
    vec3f(-0.25000000, 0.43055556, 0.31500000), vec3f(-0.06250000, -0.23611111, -0.48500000),
    vec3f(-0.50000000, 0.33333333, 0.20000000), vec3f(0.25000000, -0.33333333, 0.40000000),
    vec3f(-0.25000000, 0.11111111, -0.40000000), vec3f(0.12500000, 0.44444444, -0.20000000),
    vec3f(-0.37500000, -0.22222222, 0.04000000), vec3f(0.37500000, 0.22222222, 0.24000000),
    vec3f(-0.12500000, -0.44444444, 0.44000000), vec3f(0.06250000, -0.11111111, -0.36000000),
    vec3f(-0.37500000, 0.45833333, 0.32500000), vec3f(0.37500000, -0.20833333, -0.47500000),
    vec3f(-0.12500000, 0.23611111, -0.27500000), vec3f(0.25000000, -0.43055556, -0.07500000),
    vec3f(-0.25000000, -0.09722222, 0.16500000), vec3f(-0.50000000, 0.34722222, 0.36500000),
    vec3f(0.00000000, -0.31944444, -0.43500000), vec3f(0.18750000, 0.01388889, -0.23500000),
    vec3f(-0.25000000, -0.41666667, 0.45000000), vec3f(-0.50000000, -0.08333333, -0.35000000),
    vec3f(0.00000000, 0.36111111, -0.15000000), vec3f(0.37500000, -0.30555556, 0.05000000),
    vec3f(-0.12500000, 0.02777778, 0.29000000), vec3f(-0.37500000, 0.47222222, 0.49000000),
    vec3f(0.12500000, -0.19444444, -0.31000000), vec3f(0.31250000, 0.13888889, -0.11000000),
    vec3f(-0.12500000, -0.29166667, -0.42500000), vec3f(-0.37500000, 0.04166667, -0.22500000),
    vec3f(0.12500000, 0.48611111, -0.02500000), vec3f(-0.50000000, -0.18055556, 0.17500000),
    vec3f(0.00000000, 0.15277778, 0.41500000), vec3f(-0.25000000, -0.40277778, -0.38500000),
    vec3f(0.25000000, -0.06944444, -0.18500000), vec3f(0.43750000, 0.26388889, 0.01500000),
);

// Порог «камера неподвижна» (та же метрика, wind.w): ниже — фаза джиттера
// и сиды интерлива заморожены, EMA сходится к точке без кадрового шума.
// 1 мм/кадр ≈ 6 см/с при 60 к/с — микродрейф не будит фазы, реальное
// движение (смоук стрейфит 0.05) — включает хэшированную последовательность.
const FOG_STATIC_EPS: f32 = 0.001;

// No sampler on the slab exterior, even for rotated/mirrored thin boxes.
// Return the interval on the segment (t=0..1), avoiding 0*infinity at faces.
fn fog_clip(a: vec3f, b: vec3f) -> vec2f {
    let v=b-a;
    var span=vec2f(0.,1.);
    for(var k=0u;k<3u;k++) {
        if abs(v[k])<1e-8 {
            if a[k]<0. || a[k]>1. { return vec2f(1.,0.); }
        } else {
            let t0=-a[k]/v[k]; let t1=(1.-a[k])/v[k];
            span=vec2f(max(span.x,min(t0,t1)),min(span.y,max(t0,t1)));
        }
    }
    return span;
}

fn fog_field_sample(slot:i32,p:vec3f)->f32{
    switch slot{
        case 0:{return textureSampleLevel(fog_field_0,fog_hist_sampler,p,0.).r;}
        case 1:{return textureSampleLevel(fog_field_1,fog_hist_sampler,p,0.).r;}
        case 2:{return textureSampleLevel(fog_field_2,fog_hist_sampler,p,0.).r;}
        case 3:{return textureSampleLevel(fog_field_3,fog_hist_sampler,p,0.).r;}
        default:{return 1.;}
    }
}
fn fog_world_at_z(xy:vec2f,z:f32)->vec3f{
    let n=frame.misc.x;let f=frame.misc.y;
    var d=(z-n)/max(f-n,1e-6);
    if frame.gi_accum.w<=0.5 {d=f*(z-n)/max(z*(f-n),1e-6);}
    let h=frame.inv_view_proj*vec4f(xy,d,1.);
    return h.xyz/h.w;
}
fn fog_box_sigma(m:LitMedium, start:vec3f,end:vec3f)->f32 {
    let a=(m.world_to_uvw*vec4f(start,1.)).xyz;
    let b=(m.world_to_uvw*vec4f(end,1.)).xyz;
    let interval=fog_clip(a,b);
    let coverage=max(interval.y-interval.x,0.);
    if coverage<=0. || m.tint_density.w<=0. {return 0.;}
    // Clip first: even a sub-slice-width analytic box cannot fall between taps.
    // Eight subcells resolve internal thin layers within the clipped baked field.
    let slot=i32(m.field.x);
    let n=select(1u,8u,slot>=0 || m.field.z>0. || m.field.w>0.);
    var sum=0.;
    for(var j=0u;j<n;j++){
        let t=interval.x+coverage*(f32(j)+0.5)/f32(n);
        let uvw=mix(a,b,t);
        var sigma=fog_field_sample(slot,uvw)*m.field.y;
        if m.field.z>0. {
            let edge=min(uvw,vec3f(1.)-uvw);
            sigma*=smoothstep(0.,m.field.z,min(edge.x,min(edge.y,edge.z)));
        }
        if m.field.w>0. && fog_params.domain.z>0.5 {
            let uv=mix(start,end,t).xz*fog_params.info.z+fog_params.wind.xy*frame.params.x;
            sigma*=mix(1.,textureSampleLevel(fog_noise,fog_noise_sampler,uv,0.).r,m.field.w);
        }
        sum+=sigma;
    }
    return max(0.,sum*m.tint_density.w*coverage/f32(n));
}
@compute @workgroup_size(4, 4, 4)
fn cs_froxel(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(volume);
    if (gid.x >= dims.x || gid.y >= dims.y || gid.z >= dims.z) {
        return;
    }

    let near = frame.misc.x;
    // Дальность тома (min(cam_far, fog.max_distance)) — из wind.z:
    // при игровых дальностях камеры шаг срезов не растягивается
    // (TLoU2-стиль; единая точка правды с reset-ключом fog_scene_key).
    let far = fog_params.wind.z;
    let slices = f32(dims.z);

    // UV в текстурной ориентации (v вниз — согласовано с apply-пассом).
    // Субвоксельный джиттер центра (xy в долях ячейки, z в долях среза):
    // соседние кадры оценивают поле в разных точках вокселя — EMA с историей
    // усредняет дискретизацию сетки вместо скачков на границах ячеек.
    // У неподвижной камеры фаза ЗАМОРОЖЕНА; при движении integer-hash кадра
    // декоррелирует соседние фазы и не даёт EMA следовать регулярной орбите.
    let cam_static = fog_params.wind.w < FOG_STATIC_EPS;
    let phase_frame = u32(frame.shadows.y);
    var phase_hash = phase_frame ^ 61u ^ (phase_frame >> 16u);
    phase_hash *= 9u;
    phase_hash ^= phase_hash >> 4u;
    phase_hash *= 0x27d4eb2du;
    phase_hash ^= phase_hash >> 15u;
    let phase_ix = select(phase_hash % 64u, 0u, cam_static);
    let jit = FOG_JITTER[phase_ix % 64u];
    let uv = (vec2f(gid.xy) + vec2f(0.5) + jit.xy) / vec2f(dims.xy);
    let ndc_y = 1.0 - uv.y * 2.0;
    let view_z = near + (f32(gid.z) + 0.5 + jit.z) / slices * (far - near);

    // Мировая позиция центра фрокселя — через ТУ ЖЕ текущую inv_view_proj,
    // что и prev_view_proj в temporal-репроекции ниже. Ручной луч через
    // inv_view не учитывал projection jitter (особенно заметно у ортокамеры).
    let ndc_xy = vec2f(uv.x * 2.0 - 1.0, ndc_y);
    var ndc_z: f32;
    if (frame.gi_accum.w > 0.5) {
        ndc_z = (view_z - near) / max(frame.misc.y - near, 1e-6);
    } else {
        ndc_z = frame.misc.y * (view_z - near)
            / max(view_z * (frame.misc.y - near), 1e-6);
    }
    let world_h = frame.inv_view_proj * vec4f(ndc_xy, ndc_z, 1.0);
    let world = world_h.xyz / world_h.w;

    // История описывает ЯЧЕЙКИ, а не случайные точки сэмплирования:
    // репроецируем неподвижный центр фрокселя. Иначе даже статичная фаза
    // каждый кадр читает историю со смещением jit и медленно переносит поле.
    let center_uv = (vec2f(gid.xy) + vec2f(0.5)) / vec2f(dims.xy);
    let center_ndc_xy = vec2f(center_uv.x * 2.0 - 1.0, 1.0 - center_uv.y * 2.0);
    let center_view_z = near + (f32(gid.z) + 0.5) / slices * (far - near);
    var center_ndc_z: f32;
    if (frame.gi_accum.w > 0.5) {
        center_ndc_z = (center_view_z - near) / max(frame.misc.y - near, 1e-6);
    } else {
        center_ndc_z = frame.misc.y * (center_view_z - near)
            / max(center_view_z * (frame.misc.y - near), 1e-6);
    }
    let center_h = frame.inv_view_proj * vec4f(center_ndc_xy, center_ndc_z, 1.0);
    let center_world = center_h.xyz / center_h.w;

    var density=frame.fog.x * exp(-max(world.y-fog_params.domain.x,0.)*frame.fog.y);
    for(var band=0u;band<u32(fog_params.info.x);band++){
        let layer=fog_params.bands[band];
        let t=(world.y-layer.z)/max(layer.w,1e-3);
        density+=layer.y*exp(-t*t);
    }

    // Шум: рваные кромки лент/глобального тумана. Тайлинг по мировым xz,
    // прокрутка ветром; плейсхолдер 1×1 (нет ассета) даёт множитель 1.
    if (density > 1e-6 && fog_params.info.y > 0.0 && fog_params.domain.z > 0.5) {
        let n_uv = world.xz * fog_params.info.z
            + fog_params.wind.xy * frame.params.x;
        let n = textureSampleLevel(fog_noise, fog_noise_sampler, n_uv, 0.0).r;
        density *= 1.0 - fog_params.info.y * (1.0 - n);
    }

    // Локальные туманные объёмы: сфера с квадратичным спадом от центра.
    // Их плотность идёт в экстинкцию, но НЕ в белый sun/ambient/point scatter:
    // иначе освещение сцены перекрывает собственный tint объёма. Локальный
    // объём может быть тоньше Z-среза (при far=500 срез ≈7.8 м), поэтому один
    // случайный субвоксельный сэмпл то попадает в него, то полностью теряет.
    // Интегрируем объёмы в 8 фиксированных Z-точках в центре XY-фрокселя:
    // результат не зависит от кадровой фазы и одинаков стоя и в движении.
    let base_density = density;
    var local_density = 0.0;
    var vol_scatter = vec3f(0.0);
    let vol_count = i32(post.godrays.y + 0.5);
    if (vol_count > 0) {
        for (var s = 0u; s < 8u; s++) {
            let local_view_z = near
                + (f32(gid.z) + (f32(s) + 0.5) / 8.0) / slices * (far - near);
            var local_ndc_z: f32;
            if (frame.gi_accum.w > 0.5) {
                local_ndc_z = (local_view_z - near) / max(frame.misc.y - near, 1e-6);
            } else {
                local_ndc_z = frame.misc.y * (local_view_z - near)
                    / max(local_view_z * (frame.misc.y - near), 1e-6);
            }
            let local_h = frame.inv_view_proj * vec4f(center_ndc_xy, local_ndc_z, 1.0);
            let local_world = local_h.xyz / local_h.w;
            for (var v = 0; v < vol_count; v++) {
                let fv = fog_volumes.spheres[v];
                let d = length(local_world - fv.center_radius.xyz);
                let r = max(fv.center_radius.w, 1e-4);
                if (d < r) {
                    let fall = 1.0 - (d / r) * (d / r);
                    let sample_density = fv.tint_density.w * fall;
                    local_density += sample_density;
                    vol_scatter += fv.tint_density.rgb * sample_density;
                }
            }
        }
    }
    local_density /= 8.0;
    vol_scatter /= 8.0;
    density = base_density + local_density;

    var sigma_s = max(base_density,0.) * fog_params.profile.rgb;
    let medium_count=u32(fog_params.domain.y);
    if medium_count>0u {
        let dz=(far-near)/slices;
        let z0=near+f32(gid.z)*dz;
        let a=fog_world_at_z(center_ndc_xy,z0);
        let b=fog_world_at_z(center_ndc_xy,z0+dz);
        for(var i=0u;i<medium_count;i++){
            let m=fog_volumes.media[i];
            let ds=fog_box_sigma(m,a,b);
            density+=ds;
            sigma_s+=ds*m.tint_density.rgb;
        }
    }
    var scatter = vec3f(0.0);
    if (any(sigma_s > vec3f(1e-6))) {
        // Солнце с каскадными тенями (выбор каскада по view-дистанции).
        if (frame.sun_dir.w > 0.0) {
            let idx = cascade_index(view_z);
            let pos = frame.csm[idx] * vec4f(world, 1.0);
            // v = 0.5 − 0.5·ndc.y (строка 0 атласа = light-ndc y=+1), как в
            // project_to_uv — иначе атлас читается зеркально по вертикали.
            let uv_tile = vec2f(pos.x * 0.5 + 0.5, 0.5 - pos.y * 0.5) * 0.5
                + cascade_tile(idx);
            let z_ref = pos.z + 0.0015;

            // God rays (Beautify): 8 сэмплов CSM с хэш-смещениями ±1.5 текселя,
            // интерливинг по фрокселю и кадру (TAA после тумана глушит шум) —
            // мягкие шахты вместо точечного сэмпла. Сила множит только
            // солнечный инскаттер (post.godrays.x: 0 = выкл, 1 = физичный).
            let tile_px = f32(textureDimensions(shadow_atlas).x) * 0.5;
            let spread = 3.0 / tile_px;
            var shadow = 0.0;
            let seed = f32(gid.x) * 13.73 + f32(gid.y) * 7.31 + f32(gid.z) * 3.17;
            // Кадровый сид интерлива: у неподвижной камеры — константа
            // (вместе с фазой джиттера), иначе рандом сэмплов даёт белый
            // остаток EMA (~0.18·σ свежего кадра) по световым шахтам.
            let fseed = select(f32(frame.shadows.y), 0.0, cam_static);
            for (var s = 0; s < 8; s++) {
                let h1 = hash12(vec2f(seed + f32(s) * 5.77, fseed + f32(s)));
                let h2 = hash12(vec2f(seed * 1.71 - f32(s) * 2.93, fseed * 1.31 + f32(s) * 4.1));
                let jitter = (vec2f(h1, h2) - vec2f(0.5)) * spread;
                shadow += textureSampleCompareLevel(shadow_atlas, shadow_sampler, uv_tile + jitter, z_ref);
            }
            shadow /= 8.0;

            // Изотропная фаза (HG с g=0 усредняет солнце на 0.25).
            scatter += frame.sun_color.rgb * frame.sun_dir.w * 0.25 * shadow * post.godrays.x * cloud_sun(world);
        }

        // Полусферный ambient.
        scatter += mix(frame.ambient_ground.rgb, frame.ambient_sky.rgb, 0.5);

        // Точечные света (квадратичное затухание; прожектор даёт световую
        // шаху через угловой фактор, этап 36).
        let count = i32(frame.params.w + 0.5);
        for (var i = 0; i < count; i++) {
            let pl = point_lights[i];
            let to_light = pl.pos_radius.xyz - world;
            let dist = length(to_light);
            if (dist < pl.pos_radius.w) {
                let l = to_light / max(dist, 1e-4);
                // Тени точечных (38d): рассеяние гасится в тени огня.
                let shadow = point_shadow_factor(world, vec3f(0.0), pl, point_atlas, shadow_sampler);
                scatter += pl.color.rgb
                    * (point_light_falloff(dist, pl.pos_radius.w) / (3.14159265 * max(dist * dist, 1e-6)))
                    * spot_factor(pl, l) * shadow;
            }
        }
    }

    let cur = vec4f(scatter * sigma_s + vol_scatter, density);

    // EMA с историей: репроекция мировой точки фрокселя в прошлый кадр.
    // XY — через prev_view_proj; Z — восстановление view-глубины из
    // clip_prev.z: точка мира в прошлом кадре имела ДРУГУЮ глубину (полёт
    // вперёд/назад), история читается из среза slice_prev, а не gid.z —
    // иначе пятно «плавает» между слоями. Клип-плоскости ПРОШЛОГО кадра —
    // profile.w/domain.w (сброс на смене near/far-разводки — в fog_scene_key,
    // сырой cam_far за пределами max_distance его не будит: репроекция
    // добирает). Перспектива (DX-NDC z∈[0,1]): d = f·n/(f − ndc_z·(f−n));
    // ortho — линейно (флаг — gi_accum.w). Кламп 3×3×3 не нужен — поле
    // гладкое (см. накопитель SSRTGI); срез вне [0, slices) — истории нет
    // (ClampToEdge смазал бы кромку вокселя прошлой глубины).
    var out = cur;
    let clip_prev = frame.prev_view_proj * vec4f(center_world, 1.0);
    if (clip_prev.w > 0.0) {
        let ndc_prev = clip_prev.xy / clip_prev.w;
        // V-флип как у uv/ndc_y выше (v=0 — низ экрана).
        let uv_prev = vec2f(ndc_prev.x * 0.5 + 0.5, 0.5 - ndc_prev.y * 0.5);
        if (all(uv_prev >= vec2f(0.0)) && all(uv_prev <= vec2f(1.0))) {
            let n_prev = fog_params.profile.w;
            let f_prev = fog_params.domain.w;
            let ndc_z = clip_prev.z / clip_prev.w;
            var d_prev: f32;
            if (frame.gi_accum.w > 0.5) {
                d_prev = n_prev + ndc_z * (f_prev - n_prev);
            } else {
                d_prev = f_prev * n_prev / max(f_prev - ndc_z * (f_prev - n_prev), 1e-6);
            }
            let slice_prev = (d_prev - near) / (far - near) * slices;
            if (slice_prev >= 0.0 && slice_prev < slices) {
                let hist = textureSampleLevel(
                    fog_hist, fog_hist_sampler,
                    // slice_prev уже непрерывная координата в единицах
                    // срезов: центр k = k+0.5. Деления на slices достаточно;
                    // лишний +0.5 здесь смещал историю к следующему срезу.
                    vec3f(uv_prev, slice_prev / slices), 0.0);
                // NaN/Inf-гигиена: отравленная история = полный сброс кадра.
                if (all(abs(hist) < vec4f(1.0e30))) {
                    // Мировая репроекция остаётся валидной и на быстрой
                    // орбите: не отключаем накопление по скорости камеры.
                    out = mix(hist, cur, fog_params.info.w);
                }
            }
        }
    }
    textureStore(volume, vec3i(gid), out);
}

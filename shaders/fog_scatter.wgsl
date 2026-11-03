// Froxel-рассеяние тумана (compute, Flax-стиль): сетка (экран/16)×64 срезов,
// Z линеен по view-глубине [near, far]. rgb = коэффициент inscatter,
// a = экстинкция (плотность). Высотный профиль: exp(-y·falloff).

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
@group(1) @binding(3) var<uniform> fog_volumes: array<FogVolume, 16>;
@group(1) @binding(4) var point_atlas: texture_depth_2d; // 38d: тени точечных
// Ленты тумана + шум + карта высот (FogParams): info = (count,
// noise_strength, noise_scale, unused), wind = (x, y, unused, unused),
// hm1 = (offset.x, offset.z, heightmap_height, unused),
// hm2 = (1/size.x, 1/size.y, has_heightmap, unused);
// bands[i] = (kind: 0 river / 1 layer / 2 terrain, density, level, softness).
struct FogParams {
    info: vec4f,
    wind: vec4f,
    hm1: vec4f,
    hm2: vec4f,
    bands: array<vec4f, 8>,
}
@group(1) @binding(5) var<uniform> fog_params: FogParams;
@group(1) @binding(6) var fog_noise: texture_2d<f32>;
@group(1) @binding(7) var fog_noise_sampler: sampler;
@group(1) @binding(8) var fog_heightmap: texture_2d<f32>;
@group(1) @binding(9) var fog_heightmap_sampler: sampler;

@compute @workgroup_size(4, 4, 4)
fn cs_froxel(@builtin(global_invocation_id) gid: vec3u) {
    let dims = textureDimensions(volume);
    if (gid.x >= dims.x || gid.y >= dims.y || gid.z >= dims.z) {
        return;
    }

    let near = frame.misc.x;
    let far = frame.misc.y;
    let slices = f32(dims.z);

    // UV в текстурной ориентации (v вниз — согласовано с apply-пассом).
    let uv = (vec2f(gid.xy) + vec2f(0.5)) / vec2f(dims.xy);
    let ndc_y = 1.0 - uv.y * 2.0;
    let view_z = near + (uv.y * 0.0 + f32(gid.z) + 0.5) / slices * (far - near);

    // Мировая позиция центра фрокселя (луч через xy экрана). Полуразмер —
    // fog.z (tan(fov/2) / ortho_size); ортокамера: экранный сдвиг БЕЗ
    // умножения на глубину (параллельные лучи), глубина фрокселя и так
    // линейна (см. linear_depth/common.wgsl).
    let tan_half = frame.fog.z;
    var view: vec3f;
    if (frame.gi_accum.w > 0.5) {
        view = vec3f(
            (uv.x * 2.0 - 1.0) * tan_half * frame.misc.z,
            ndc_y * tan_half,
            -view_z,
        );
    } else {
        view = vec3f(
            ((uv.x * 2.0 - 1.0) * tan_half * frame.misc.z) * view_z,
            ndc_y * tan_half * view_z,
            -view_z,
        );
    }
    let world = (frame.inv_view * vec4f(view, 1.0)).xyz;

    // Высотный профиль плотности (земля на y=0).
    var density = frame.fog.x * exp(-max(world.y, 0.0) * frame.fog.y);

    // Карта высот (лента «рельеф», маска реки по суше): H в метрах.
    // has_heightmap = 0 — лента «рельеф» не даёт плотности, река
    // не маскируется (поведение этапа 1). Сэмплится только когда ленты есть.
    let band_count = i32(fog_params.info.x + 0.5);
    let has_hm = fog_params.hm2.z > 0.5 && band_count > 0;
    var terrain_h = 0.0;
    if (has_hm) {
        let hm_uv = (world.xz - fog_params.hm1.xy) * fog_params.hm2.xy;
        terrain_h = textureSampleLevel(
            fog_heightmap, fog_heightmap_sampler, hm_uv, 0.0).r * fog_params.hm1.z;
    }

    // Ленты тумана: река — exp-спад от уровня воды; слой — гауссова
    // полоса по высоте; рельеф — подушка над картой высот. Добавка к
    // глобальному профилю, суммируются.
    for (var b = 0; b < band_count; b++) {
        let band = fog_params.bands[b];
        if (band.y < 1e-6) {
            continue;
        }
        if (band.x < 0.5) {
            // Река/море: прилипает к уровню воды (level), спад k (softness).
            var d = band.y * exp(-max(world.y - band.z, 0.0) * band.w);
            if (has_hm) {
                // Туман только там, где земля ниже уровня воды.
                d *= smoothstep(0.0, 0.5, band.z - terrain_h);
            }
            density += d;
        } else if (band.x < 1.5) {
            // Слой: гауссова полоса (level = центр, softness = ширина w).
            let t = (world.y - band.z) / max(band.w, 1e-3);
            density += band.y * exp(-t * t);
        } else {
            // Рельеф: подушка от земли до softness над рельефом, мягкая
            // верхняя кромка. Без heightmap не даёт плотности.
            if (has_hm) {
                density += band.y
                    * (1.0 - smoothstep(0.0, band.w, max(world.y - terrain_h, 0.0)));
            }
        }
    }

    // Шум: рваные кромки лент/глобального тумана. Тайлинг по мировым xz,
    // прокрутка ветром; плейсхолдер 1×1 (нет ассета) даёт множитель 1.
    if (density > 1e-6 && fog_params.info.y > 0.0) {
        let n_uv = world.xz * fog_params.info.z
            + fog_params.wind.xy * frame.params.x;
        let n = textureSampleLevel(fog_noise, fog_noise_sampler, n_uv, 0.0).r;
        density *= 1.0 - fog_params.info.y * (1.0 - n);
    }

    // Локальные туманные объёмы: сфера с квадратичным спадом от центра.
    // Цветной scatter объёма — per-meter коэффициент, глобальной плотностью
    // НЕ умножается (она своя у объёма).
    var vol_scatter = vec3f(0.0);
    let vol_count = i32(post.godrays.y + 0.5);
    for (var v = 0; v < vol_count; v++) {
        let fv = fog_volumes[v];
        let d = length(world - fv.center_radius.xyz);
        let r = max(fv.center_radius.w, 1e-4);
        if (d < r) {
            let fall = 1.0 - (d / r) * (d / r);
            density += fv.tint_density.w * fall;
            vol_scatter += fv.tint_density.rgb * (fv.tint_density.w * fall);
        }
    }

    var scatter = vec3f(0.0);
    if (density > 1e-6) {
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
            for (var s = 0; s < 8; s++) {
                let h1 = hash12(vec2f(seed + f32(s) * 5.77, f32(frame.shadows.y) + f32(s)));
                let h2 = hash12(vec2f(seed * 1.71 - f32(s) * 2.93, f32(frame.shadows.y) * 1.31 + f32(s) * 4.1));
                let jitter = (vec2f(h1, h2) - vec2f(0.5)) * spread;
                shadow += textureSampleCompareLevel(shadow_atlas, shadow_sampler, uv_tile + jitter, z_ref);
            }
            shadow /= 8.0;

            // Изотропная фаза (HG с g=0 усредняет солнце на 0.25).
            scatter += frame.sun_color.rgb * frame.sun_dir.w * 0.25 * shadow * post.godrays.x;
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
                let l = to_light / dist;
                // Тени точечных (38d): рассеяние гасится в тени огня.
                let shadow = point_shadow_factor(world, vec3f(0.0), pl, point_atlas, shadow_sampler);
                scatter += pl.color.rgb
                    * (point_light_falloff(dist, pl.pos_radius.w) / (3.14159265 * dist * dist))
                    * spot_factor(pl, l) * shadow;
            }
        }
    }

    textureStore(volume, vec3i(gid), vec4f(scatter * density + vol_scatter, density));
}

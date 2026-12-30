//! Ключи сцен PT/GI и byte-хелперы (этап R6: механический вынос из stage.rs без изменения логики).
use super::*;

pub(crate) fn frame_uniform_as_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[u32] → &[u8] (битмаски кластеров).
pub(crate) fn cluster_bytes(data: &[u32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[f32] → &[u8] (прокси сцены).
pub(crate) fn f32_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// Ключ ПОЛНОГО сброса накопителя SSRTGI.
///
/// Накопление статичное (¼-буфер, без репроекции — движение кадра держит
/// TAA): камера входит в ключ ВСЕГДА, любое её движение обнуляет историю,
/// в динамике остаётся прежнее поведение (свежий 1-spp за кадр). Дебаг-вью
/// gi_hits/gi_rays/gi_scene пишут в ¼-таргет визуализацию — смена режима
/// рвёт историю. Переключение GI-режима и сам тогл накопления — тоже.
/// Огни и солнце — без тогла (в отличие от pt_reset_lights): gi_trace
/// считает по ним proxy_direct_light, анимация огней сжирает накопление
/// (1 кадр истории) вместо шлейфа чужого радианса. Анимация объектов в
/// ключ не входит — как у path tracer'а.
/// Ключ ПОЛНОГО сброса темпорального накопителя SSR (план «аналог HDRP»,
/// Этап 3). Накопление с репроекцией (velocity/prev_view_proj — как TAA):
/// камера в ключ НЕ входит, движение репроецируется, speed rejection
/// поднимает вес свежего кадра. Ресет по: сцене, дебаг-вью (контент
/// reflect меняется), тоглам SSR/накопителя и размеру внутреннего кадра
/// (ресайз пересоздаёт ssr_hist — первая запись иначе смешала бы нули).
pub(crate) fn ssr_acc_scene_key(
    snapshot: &RenderSnapshot,
    temporal: bool,
    internal_size: (u32, u32),
) -> u64 {
    let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
    pub(crate) fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    mix(&mut h, snapshot.debug_view.scene_view().mode() as u64);
    mix(&mut h, snapshot.scene_version);
    mix(&mut h, snapshot.ssr_enabled as u64);
    mix(&mut h, u64::from(snapshot.ssr_trace_distance().to_bits()));
    mix(&mut h, snapshot.ray_backend.uses_triangles() as u64);
    mix(&mut h, temporal as u64);
    mix(&mut h, internal_size.0 as u64);
    mix(&mut h, internal_size.1 as u64);
    h
}

pub(crate) fn gi_scene_key(snapshot: &RenderSnapshot) -> u64 {
    gi_key(snapshot, false)
}

/// Reprojected SH history: view motion is handled per pixel on the GPU.
/// Projection changes and light/mode/scene changes still invalidate it.
pub(crate) fn gi_sh_scene_key(snapshot: &RenderSnapshot) -> u64 {
    gi_key(snapshot, true)
}

/// Changes affecting traced radiance, independent of user temporal-reset switches.
/// The actual prepared RT geometry/material key and dynamic deformation are checked by the caller.
pub(crate) fn transport_scene_key(s: &RenderSnapshot) -> u64 {
    let mut k = gi_sh_scene_key(s);
    for v in [
        s.meshes.gpu_change_sequence(),
        s.textures.gpu_change_sequence(),
        s.textures_data.gpu_change_sequence(),
        s.scene_asset_shader_revision,
        s.scene_asset_material_revision,
        s.shadows_enabled as u64,
        s.normals_mode as u64,
    ] {
        k = (k ^ v).wrapping_mul(0x100000001b3);
    }
    for l in &s.lights {
        k = (k ^ l.id).wrapping_mul(0x100000001b3);
        k = (k ^ l.cast_shadows as u64).wrapping_mul(0x100000001b3);
    }
    k
}

/// World transport inputs only: camera pose/projection, RGB vs YCoCg, near
/// blending, screen-space ray quality and cache residency do not relight probes.
/// Authoritative terrain/source publication separately invalidates the epoch.
pub(crate) fn ambient_hybrid_transport_key(s: &RenderSnapshot, proxy: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    proxy.hash(&mut h);
    s.scene_serial.hash(&mut h);
    s.ssrtgi.sanitized().fallback_limit().to_bits().hash(&mut h);
    s.sun.is_some().hash(&mut h);
    if s.celestial.automatic {
        s.celestial.discontinuity.hash(&mut h);
    }
    if let Some(sun) = s.sun.filter(|_| !s.celestial.automatic) {
        sun.dir_to_light.to_array().map(f32::to_bits).hash(&mut h);
        sun.color.to_array().map(f32::to_bits).hash(&mut h);
        sun.intensity.to_bits().hash(&mut h);
    }
    for l in s.lights.iter().take(32) {
        l.position.to_array().map(f32::to_bits).hash(&mut h);
        l.color.to_array().map(f32::to_bits).hash(&mut h);
        l.radius.to_bits().hash(&mut h);
        l.spot.is_some().hash(&mut h);
        if let Some(spot) = &l.spot {
            spot.dir.to_array().map(f32::to_bits).hash(&mut h);
            spot.angle_deg.to_bits().hash(&mut h);
            spot.softness.to_bits().hash(&mut h);
        }
    }
    h.finish()
}

fn gi_key(snapshot: &RenderSnapshot, reproject: bool) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    pub(crate) fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    pub(crate) fn mix3(h: &mut u64, v: Vec3) {
        for c in v.to_array() {
            mix(h, c.to_bits() as u64);
        }
    }
    // SH diagnostics read existing data without resetting its convergence.
    let mode = if reproject && snapshot.debug_view.is_directional_gi_debug() {
        0
    } else {
        snapshot.debug_view.scene_view().mode()
    };
    mix(&mut h, mode as u64);
    mix(&mut h, snapshot.scene_version);
    mix(&mut h, snapshot.gi_enabled as u64);
    mix(&mut h, snapshot.ray_backend.uses_triangles() as u64);
    mix(&mut h, snapshot.indirect_enabled as u64);
    mix(&mut h, snapshot.gi_accum_enabled as u64);
    mix(&mut h, snapshot.directional_gi_enabled as u64);
    mix(&mut h, snapshot.ssrtgi_ycocg_enabled as u64);
    let quality = snapshot.directional_gi.sanitized();
    mix(&mut h, quality.resolution_divisor as u64);
    mix(&mut h, quality.rays_per_texel as u64);
    mix(&mut h, quality.trace_distance.to_bits() as u64);
    if !reproject && snapshot.ssrtgi_rgb_active() {
        for revision in [
            snapshot.meshes.gpu_change_sequence(),
            snapshot.textures.gpu_change_sequence(),
            snapshot.textures_data.gpu_change_sequence(),
            snapshot.scene_asset_shader_revision,
            snapshot.scene_asset_material_revision,
            snapshot.shadows_enabled as u64,
            snapshot.normals_mode as u64,
        ] {
            mix(&mut h, revision);
        }
        let rgb = snapshot.ssrtgi.sanitized();
        // Intensity and the spatial resolve shape are applied after history.
        for value in [
            rgb.resolution_divisor,
            rgb.rays_per_texel,
            rgb.march_steps,
            rgb.refinement_steps,
            snapshot.world_cascade_active() as u32,
            snapshot.ambient_cube_active() as u32,
            if snapshot.ambient_cube_active() {
                rgb.ambient_cube_near.to_bits()
            } else {
                0
            },
            rgb.screen_distance.to_bits(),
            rgb.surface_thickness.to_bits(),
            rgb.fallback_limit().to_bits(),
        ] {
            mix(&mut h, u64::from(value));
        }
    }
    // Объёмы проб (APV этап 2): перезапекание/загрузка ставят новые Arc —
    // указатели как идентичность (содержимое не хэшируем: ~МБ SH на кадр).
    for volume in &snapshot.probe_volumes {
        mix(&mut h, std::sync::Arc::as_ptr(volume) as u64);
    }
    mix(&mut h, snapshot.probe_gi as u64);
    // Ambient and environment changes affect the scene radiance sampled by GI.
    if snapshot.celestial.automatic {
        // History integrates smooth day/night; a seek/configuration cut does not.
        mix(&mut h, snapshot.celestial.discontinuity);
    } else {
        mix3(&mut h, snapshot.ambient_sky);
        mix3(&mut h, snapshot.ambient_ground);
    }
    mix(&mut h, snapshot.sky_source.hdri().map_or(0, |env| env.key));
    mix(&mut h, snapshot.sky_env_intensity.to_bits() as u64);
    if let Some(sun) = snapshot.sun.filter(|_| !snapshot.celestial.automatic) {
        mix3(&mut h, sun.dir_to_light);
        mix3(&mut h, sun.color);
        mix(&mut h, sun.intensity.to_bits() as u64);
    }
    for l in &snapshot.lights {
        mix3(&mut h, l.position);
        mix3(&mut h, l.color);
        mix(&mut h, l.radius.to_bits() as u64);
        if let Some(spot) = &l.spot {
            mix3(&mut h, spot.dir);
            mix(&mut h, spot.angle_deg.to_bits() as u64);
            mix(&mut h, spot.softness.to_bits() as u64);
        }
    }
    if !reproject && !snapshot.ssrtgi_rgb_active() {
        for col in snapshot.camera.view.to_cols_array() {
            mix(&mut h, col.to_bits() as u64);
        }
    }
    mix(&mut h, snapshot.scene_serial);
    for col in snapshot.camera.proj.to_cols_array() {
        mix(&mut h, col.to_bits() as u64);
    }
    h
}

/// Ключ сброса temporal-истории froxel-тумана (см. fog_scatter.wgsl).
///
/// История репроецируется по prev_view_proj, поэтому камера в ключ НЕ входит
/// — вращение/перемещение ракурса историю не рвёт (субвоксельный джиттер её
/// усредняет). Входят только near/far/проекция (разводка сетки истории должна
/// совпадать) и размер внутреннего таргета (resize пересоздаёт тома с нулевым
/// init — первый кадр после него честно стартует без истории). Локальные
/// объёмы входят БЕЗ center: движение объёма даёт шлейф ~1/alpha кадров, а
/// не мерцание от полного сброса. Точечные огни не входят: репроекция их не
/// трекает (шлейф у движущегося огня приемлем), мерцание костра усредняется
/// наоборот плюсом.
/// Дальность froxel-тома тумана по Z: min(cam_far, fog.max_distance),
/// кламп от ручных .ges со значением < near. Единая точка правды для
/// сетки тома (fog_scatter.wgsl, слот wind.z FogParams) и ключа истории
/// (fog_scene_key) — разъезд дал бы рассинхрон сетки и сброса.
pub(crate) fn fog_volume_far(snapshot: &RenderSnapshot) -> f32 {
    snapshot
        .fog
        .max_distance
        .min(snapshot.camera.far)
        .max(snapshot.camera.near + 0.01)
}

pub(crate) fn fog_scene_key(snapshot: &RenderSnapshot, internal_size: (u32, u32)) -> u64 {
    let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
    pub(crate) fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    pub(crate) fn mix3(h: &mut u64, v: Vec3) {
        for c in v.to_array() {
            mix(h, c.to_bits() as u64);
        }
    }
    mix(&mut h, snapshot.scene_version);
    mix(&mut h, snapshot.fog_enabled as u64);
    if snapshot.celestial.automatic {
        mix(&mut h, snapshot.celestial.discontinuity);
    }
    mix(&mut h, snapshot.shadows_enabled as u64);
    let fog = &snapshot.fog;
    mix(&mut h, fog.density.to_bits() as u64);
    mix(&mut h, fog.height_falloff.to_bits() as u64);
    mix(
        &mut h,
        crate::snapshot::fog_anisotropy(fog.anisotropy).to_bits() as u64,
    );
    for w in fog.wind {
        mix(&mut h, w.to_bits() as u64);
    }
    mix(&mut h, fog.noise_scale.to_bits() as u64);
    mix(&mut h, fog.noise_strength.to_bits() as u64);
    mix(&mut h, fog.noise_mode as u64);
    mix(&mut h, snapshot.local_fog_enabled as u64);
    mix(&mut h, fog.base_height.to_bits() as u64);
    mix3(&mut h, fog.tint);
    mix(&mut h, snapshot.fog_noise.as_ref().map_or(0, |n| n.key));
    for m in &snapshot.fog_media {
        mix(&mut h, m.id);
        mix3(&mut h, m.tint);
        for f in
            m.world_to_uvw
                .to_cols_array()
                .into_iter()
                .chain([m.density, m.edge, m.noise_strength])
        {
            mix(&mut h, f.to_bits() as u64);
        }
        if let Some(f) = &m.field {
            mix(&mut h, f.uid);
            mix(&mut h, f.revision);
            mix(&mut h, f.format as u64);
            for n in f.size {
                mix(&mut h, n as u64);
            }
            mix(&mut h, f.scale.to_bits() as u64);
        }
    }
    for b in fog
        .bands
        .iter()
        .filter(|b| b.kind == crate::snapshot::FogBandKind::Layer)
    {
        mix(&mut h, b.density.to_bits() as u64);
        mix(&mut h, b.level.to_bits() as u64);
        mix(&mut h, b.softness.to_bits() as u64);
    }
    // Центр не входит — движение объёма = шлейф, а не сброс накопления.
    for fv in &snapshot.fog_volumes {
        mix(&mut h, fv.radius.to_bits() as u64);
        mix3(&mut h, fv.tint);
        mix(&mut h, fv.density.to_bits() as u64);
    }
    if let Some(sun) = snapshot.sun.filter(|_| !snapshot.celestial.automatic) {
        mix3(&mut h, sun.dir_to_light);
        mix3(&mut h, sun.color);
        mix(&mut h, sun.intensity.to_bits() as u64);
    }
    mix(&mut h, snapshot.camera.near.to_bits() as u64);
    // В ключ идёт ДАЛЬНОСТЬ ТОМА (min(cam_far, fog.max_distance)), а не
    // сырой cam_far: Z-срезы определены диапазоном [near, fog_volume_far]:
    // смена cam_far за пределами max_distance сетку не трогает — историю
    // добирают репроекция (prev near/far из profile.w/domain.w + prev_view_proj),
    // а не сброс накопления.
    mix(&mut h, fog_volume_far(snapshot).to_bits() as u64);
    // Ортопроекция: детект по w-строке proj (как в build_frame_uniform).
    mix(&mut h, (snapshot.camera.proj.w_axis.w != 0.0) as u64);
    mix(&mut h, internal_size.0 as u64);
    mix(&mut h, internal_size.1 as u64);
    h
}

/// Ключ ПОЛНОГО сброса накопителя webray.
///
/// Смена режима просмотра сбрасывает всегда (плюс первый кадр). Движение
/// камеры сбрасывает накопитель в двух случаях:
///   1) temporal выключен — история накапливается «на месте», без
///      репроекции, поэтому смена ракурса обязана её обесценивать;
///   2) режим `PathTrace` — там накапливается значение, зависящее от
///      камеры (радианс вдоль луча камеры). Усреднять его между разными
///      ракурсами физически неверно: это не денойз, а смаз (у Unigine так же:
///      динамические отражения рендерятся «missing TAA»).
/// В режиме `Indirect` (webray-непрямое) накапливается ИРРАДИАНС приёмника —
/// величина от ракурса не зависит, поэтому движение камеры историю не рвёт,
/// а temporal её репроецирует (структура Unigine: у эффекта свой фильтр).
/// Анимация объектов не входит в ключ ни в одном режиме: на уровне пикселя
/// это решает velocity (disocclusion сбрасывает конкретный пиксель).
pub(crate) fn pt_scene_key(snapshot: &RenderSnapshot, temporal: bool) -> u64 {
    // FNV-1a по режиму (и по матрице камеры, если temporal выключен).
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    pub(crate) fn mix(h: &mut u64, v: u64) {
        *h ^= v;
        *h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    pub(crate) fn mix3(h: &mut u64, v: Vec3) {
        for c in v.to_array() {
            mix(h, c.to_bits() as u64);
        }
    }
    mix(&mut h, snapshot.debug_view.scene_view().mode() as u64);
    mix(&mut h, snapshot.ray_backend.uses_triangles() as u64);
    // Мутация контента (редактор, этап 3): правка трансформа/материала
    // инстанса инвалидирует накопитель во всех режимах — старая история
    // описывает другую геометрию/радианс. База счётчика — серийник мира
    // (from_scene_in): загрузка другой сцены меняет ключ даже без правок
    // (аудит смены сцен №3 — раньше version 0 ≡ version 0).
    mix(&mut h, snapshot.scene_version);
    // Радиансные источники без scene_version: переключатели диагностики
    // остаточного изображения (см. поля pt_reset_* в snapshot.rs).
    if snapshot.pt_reset_gi_switch {
        mix(&mut h, snapshot.indirect_enabled as u64);
    }
    if snapshot.pt_reset_lights {
        // Солнце + точечные огни: позиция/цвет/интенсивность. Анимация огней
        // меняет ключ каждый кадр — накопление живёт 1 кадр (шум вместо шлейфа).
        mix(&mut h, snapshot.sun.is_some() as u64);
        if let Some(sun) = snapshot.sun {
            mix3(&mut h, sun.dir_to_light);
            mix3(&mut h, sun.color);
            mix(&mut h, sun.intensity.to_bits() as u64);
        }
        for l in &snapshot.lights {
            mix3(&mut h, l.position);
            mix3(&mut h, l.color);
            mix(&mut h, l.radius.to_bits() as u64);
            if let Some(spot) = &l.spot {
                mix3(&mut h, spot.dir);
                mix(&mut h, spot.angle_deg.to_bits() as u64);
                mix(&mut h, spot.softness.to_bits() as u64);
            }
        }
    }
    if !temporal || snapshot.pt_reset_camera || snapshot.debug_view == DebugView::PathTrace {
        for col in snapshot.camera.view.to_cols_array() {
            mix(&mut h, col.to_bits() as u64);
        }
    }
    h
}

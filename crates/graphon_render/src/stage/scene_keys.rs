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
pub(crate) fn gi_scene_key(snapshot: &RenderSnapshot) -> u64 {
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
    mix(&mut h, snapshot.debug_view.mode() as u64);
    mix(&mut h, snapshot.scene_version);
    mix(&mut h, snapshot.gi_enabled as u64);
    mix(&mut h, snapshot.indirect_enabled as u64);
    mix(&mut h, snapshot.gi_accum_enabled as u64);
    // Объёмы проб (APV этап 2): перезапекание/загрузка ставят новые Arc —
    // указатели как идентичность (содержимое не хэшируем: ~МБ SH на кадр).
    for volume in &snapshot.probe_volumes {
        mix(&mut h, std::sync::Arc::as_ptr(volume) as u64);
    }
    mix(&mut h, snapshot.probe_gi as u64);
    if let Some(sun) = &snapshot.sun {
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
    for col in snapshot.camera.view.to_cols_array() {
        mix(&mut h, col.to_bits() as u64);
    }
    for col in snapshot.camera.proj.to_cols_array() {
        mix(&mut h, col.to_bits() as u64);
    }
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
    mix(&mut h, snapshot.debug_view.mode() as u64);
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


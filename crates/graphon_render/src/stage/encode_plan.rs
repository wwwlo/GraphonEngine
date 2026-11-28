//! План кодирования кадра (этап 4): диапазоны стадий, гейты пропусков и
//! env-настройки параллельного энкода.
//!
//! Кадр кодируется в `N` непрерывных диапазонов канонического списка стадий
//! (`GRAPHON_ENCODE_THREADS`). Каждый диапазон пишется в собственный
//! `CommandEncoder`; владелец отправляет все буферы ОДНИМ `queue.submit` в
//! каноническом порядке — порядок исполнения GPU остаётся тем же, что у
//! одного буфера. `GRAPHON_PARALLEL_ENCODE=1` включает scoped-воркеры
//! (по умолчанию выкл: N>1 без флага — последовательный multi-CB).
//!
//! CPU-гейты (debug-режимы, `GRAPHON_SG_SKIP`) считаются здесь один раз за
//! кадр, а не в цикле стадий: диапазоны получают готовый ответ.

use super::*;

/// Максимум диапазонов (и воркеров): больше — только дробит пассы, которые
/// и так связаны общим CPU-состоянием кадра.
pub const MAX_ENCODE_THREADS: usize = 8;

/// Сколько диапазонов просит окружение (`GRAPHON_ENCODE_THREADS`, 1..=8).
/// Мусор/0 — legacy (один CB). Читается раз на кадр.
pub fn encode_threads_from_env() -> usize {
    std::env::var("GRAPHON_ENCODE_THREADS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .clamp(1, MAX_ENCODE_THREADS)
}

/// Включены ли scoped-воркеры (`GRAPHON_PARALLEL_ENCODE=1`, по умолчанию off).
pub fn parallel_encode_from_env() -> bool {
    std::env::var("GRAPHON_PARALLEL_ENCODE").as_deref() == Ok("1")
}

/// Непрерывные диапазоны `0..count` на `parts` частей в каноническом порядке:
/// покрытие полное, пересечений нет, пустых диапазонов нет, размеры
/// отличаются максимум на 1. `parts` зажимается в `1..=count`.
pub fn partition_stages(count: usize, parts: usize) -> Vec<std::ops::Range<usize>> {
    if count == 0 {
        return Vec::new();
    }
    let parts = parts.clamp(1, count);
    let base = count / parts;
    let extra = count % parts;
    let mut out = Vec::with_capacity(parts);
    let mut start = 0;
    for i in 0..parts {
        let len = base + usize::from(i < extra);
        out.push(start..start + len);
        start += len;
    }
    debug_assert_eq!(start, count);
    out
}

/// План кадра: разбиение стадий, причины пропуска и режим энкода.
pub struct EncodePlan {
    /// Диапазоны индексов стадий в каноническом порядке (покрывают все).
    pub ranges: Vec<std::ops::Range<usize>>,
    /// Причина пропуска по индексу стадии (None — гейт пройден, стадия
    /// исполнится; часть стадий может досрочно выйти сама).
    pub skips: Vec<Option<&'static str>>,
    /// Кодировать диапазоны scoped-воркерами.
    pub parallel: bool,
}

impl EncodePlan {
    /// План кадра: гейты считаются один раз, диапазоны — по числу потоков.
    pub fn new(
        stage_names: &[&'static str],
        debug_view: DebugView,
        threads: usize,
        parallel: bool,
    ) -> Self {
        let ranges = partition_stages(stage_names.len(), threads.clamp(1, MAX_ENCODE_THREADS));
        let mut skips = Vec::with_capacity(stage_names.len());
        // `GRAPHON_SG_SKIP` читаем один раз за кадр, не на стадию.
        let sg_skip = std::env::var("GRAPHON_SG_SKIP").ok();
        for name in stage_names {
            skips.push(stage_skip(debug_view, sg_skip.as_deref(), name));
        }
        let parallel = parallel && ranges.len() > 1;
        EncodePlan {
            ranges,
            skips,
            parallel,
        }
    }

    /// Сколько диапазонов реально кодируется.
    pub fn len(&self) -> usize {
        self.ranges.len()
    }

    /// План без диапазонов (стадий нет). Пара к `len` по конвенции.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }
}

/// Причина пропуска стадии на CPU-гейтах (этапы 34b/34c/34e/34f + 41c) или
/// None. Чистая функция — тестируется без GPU.
fn stage_skip(
    debug_view: DebugView,
    sg_skip: Option<&str>,
    name: &'static str,
) -> Option<&'static str> {
    const REASON_DEBUG: &str = "debug-режим: стадия не участвует";
    // Debug-гейтинг (этапы 34b/34c/34f): light_complexity показывает сырой
    // счёт источников из deferred_light, override-режимы (материал 27–30 и
    // позиции 22/34–38) — атрибут, записанный gbuffer-пассом прямо в
    // LightBuffer. Стадиям, пишущим в LightBuffer и его наследников (вплоть
    // до TAA), делать нечего; композит читает light_buffer напрямую.
    if matches!(
        debug_view,
        DebugView::LightComplexity
            | DebugView::WorldPos
            | DebugView::NormalWorld
            | DebugView::NormalTangent
            | DebugView::Texcoord0
            | DebugView::Emission
            | DebugView::PosCameraWorld
            | DebugView::PosObject
            | DebugView::PosView
            | DebugView::PosAbsWorld
            | DebugView::TangentBasis
            | DebugView::Tessellated
            | DebugView::TessStage2
            | DebugView::Wireframe
            | DebugView::OverdrawOpaque
            | DebugView::OverdrawTransparent
    ) && matches!(
        name,
        "indirect_apply"
            | "sky"
            | "ssr"
            | "gi_trace"
            | "gi_apply"
            | "custom_indirect"
            | "particles"
            | "volumetric_fog"
            | "forward_lit"
            | "forward_transparent"
            | "editor_grid"
            | "editor_outline"
            | "taa"
            | "path_trace"
            | "shader_post"
            | "dof"
            | "bloom_down"
            | "bloom_up"
            | "exposure"
            | "lens_flares"
    ) {
        return Some(REASON_DEBUG);
    }
    // Wireframe (34d): LightBuffer уже нарисован линиями — подготовительные
    // стадии (глубина готова после gbuffer), и свет ему не нужны.
    // Overdraw (34e): LightBuffer — счётчик слоёв, геометрию рисует сам пасс.
    if matches!(
        debug_view,
        DebugView::Wireframe | DebugView::OverdrawOpaque | DebugView::OverdrawTransparent
    ) && matches!(
        name,
        "decals" | "ssao" | "sao" | "shadow_taa" | "deferred_light"
    ) {
        return Some(REASON_DEBUG);
    }
    if matches!(
        debug_view,
        DebugView::OverdrawOpaque | DebugView::OverdrawTransparent
    ) && matches!(name, "gbuffer")
    {
        return Some(REASON_DEBUG);
    }
    // Диагностика (41c): GRAPHON_SG_SKIP=dof,bloom_down,... — пропуск стадий.
    if let Some(skip) = sg_skip {
        if skip.split(',').any(|n| n.trim() == name) {
            return Some("41c: стадия отключена вручную");
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(n: usize) -> Vec<&'static str> {
        let all: Vec<&'static str> = default_stages().iter().map(|s| s.name).collect();
        all.into_iter().take(n).collect()
    }

    /// Legacy-план: один диапазон на все стадии.
    #[test]
    fn single_plan_is_one_range_over_all_stages() {
        let plan = EncodePlan::new(&names(55), DebugView::Final, 1, false);
        assert_eq!(plan.ranges, vec![0..55]);
        assert_eq!(plan.len(), 1);
        assert!(!plan.parallel);
    }

    /// Покрытие и отсутствие пересечений для любого числа диапазонов.
    #[test]
    fn partition_covers_without_overlap() {
        for count in [0usize, 1, 2, 3, 55, 56, 100] {
            for parts in 1..=12usize {
                let ranges = partition_stages(count, parts);
                if count == 0 {
                    assert!(ranges.is_empty());
                    continue;
                }
                assert_eq!(ranges.first().unwrap().start, 0, "{count}/{parts}");
                assert_eq!(ranges.last().unwrap().end, count, "{count}/{parts}");
                assert!(
                    ranges.len() <= parts,
                    "{count}/{parts}: диапазонов больше частей"
                );
                assert!(ranges.len() <= count);
                for (a, b) in ranges.iter().zip(ranges.iter().skip(1)) {
                    assert_eq!(a.end, b.start, "{count}/{parts}: разрыв/пересечение");
                    assert!(!a.is_empty() && !b.is_empty());
                }
                // Баланс: размеры отличаются максимум на один.
                let min = ranges.iter().map(|r| r.len()).min().unwrap();
                let max = ranges.iter().map(|r| r.len()).max().unwrap();
                assert!(max - min <= 1, "{count}/{parts}: {min}..{max}");
            }
        }
    }

    /// Gpu-строки стадий не теряются и не дублируются при любом N.
    #[test]
    fn partition_stage_indices_are_a_permutation_of_all() {
        let count = default_stages().len();
        for parts in 1..=MAX_ENCODE_THREADS {
            let ranges = partition_stages(count, parts);
            let mut idx: Vec<usize> = ranges.iter().flat_map(|r| r.clone()).collect();
            idx.sort_unstable();
            assert_eq!(idx, (0..count).collect::<Vec<_>>(), "N={parts}");
        }
    }

    /// Гейты считаются один раз в плане и совпадают с прежней логикой цикла.
    #[test]
    fn plan_marks_debug_skips_once() {
        let all = names(55);
        let plan = EncodePlan::new(&all, DebugView::Wireframe, 4, false);
        assert_eq!(plan.skips.len(), 55);
        // Wireframe: пропущены gbuffer, decals, ssao, sao, shadow_taa,
        // deferred_light и пост/световые стадии из первого гейта.
        let skipped: Vec<(&str, &str)> = all
            .iter()
            .zip(plan.skips.iter())
            .filter_map(|(n, s)| s.map(|reason| (*n, reason)))
            .collect();
        for want in ["decals", "ssao", "sao", "shadow_taa", "deferred_light"] {
            assert!(
                skipped.iter().any(|(n, _)| *n == want),
                "Wireframe не пометил {want}"
            );
        }
        // Wireframe геометрию рисует сам — gbuffer ему ещё нужен (гейт только
        // у Overdraw), световые/пост-стадии из первого гейта пропущены.
        assert!(!skipped.iter().any(|(n, _)| *n == "gbuffer"));
        assert!(skipped.iter().any(|(n, _)| *n == "taa"));
        assert!(!skipped.iter().any(|(n, _)| *n == "gpu_cull"));
        assert!(!skipped.iter().any(|(n, _)| *n == "blit_to_swapchain"));
        // 4 диапазона при N=4 (без флага параллельности — последовательный).
        assert_eq!(plan.ranges.len(), 4);
        assert!(!plan.parallel);
    }

    /// Параллельность включается только явным флагом и только при N>1.
    #[test]
    fn parallel_requires_flag_and_multiple_ranges() {
        let all = names(55);
        assert!(!EncodePlan::new(&all, DebugView::Final, 1, true).parallel);
        assert!(!EncodePlan::new(&all, DebugView::Final, 4, false).parallel);
        assert!(EncodePlan::new(&all, DebugView::Final, 4, true).parallel);
    }

    /// Обычный режим (Final) гейтами ничего не выключает.
    #[test]
    fn final_view_skips_nothing() {
        let all = names(55);
        let plan = EncodePlan::new(&all, DebugView::Final, 1, false);
        assert!(plan.skips.iter().all(|s| s.is_none()));
    }

    /// Сайд-эффекты диапазонов (этап 4): слияние в каноническом порядке —
    /// список тесс-мешей конкатенируется, одиночные писатели берут последнее
    /// значение, пустые диапазоны чужое не затирают.
    #[test]
    fn side_effects_merge_in_canonical_order() {
        let a = RangeSideEffects {
            tess_done: vec![MeshId(1), MeshId(2)],
            env_spec_hash: Some(7),
            ui_overlay_content: None,
        };
        let b = RangeSideEffects {
            tess_done: vec![MeshId(3)],
            env_spec_hash: Some(8),
            ui_overlay_content: Some(true),
        };
        let c = RangeSideEffects {
            tess_done: Vec::new(),
            env_spec_hash: None,
            ui_overlay_content: Some(false),
        };
        let merged = FrameSideEffects::merge([&a, &b, &c]);
        assert_eq!(merged.tess_done, vec![MeshId(1), MeshId(2), MeshId(3)]);
        // Поздний диапазон — единственный писатель в кадре, его значение и
        // побеждает; пустой эффект прошлых не стирает.
        assert_eq!(merged.env_spec_hash, Some(8));
        assert_eq!(merged.ui_overlay_content, Some(false));
        let merged = FrameSideEffects::merge([&a, &RangeSideEffects::default()]);
        assert_eq!(merged.env_spec_hash, Some(7));
        assert_eq!(merged.ui_overlay_content, None);
        assert_eq!(merged.tess_done, vec![MeshId(1), MeshId(2)]);
        // Пустой кадр — пустой итог.
        let empty = FrameSideEffects::merge(std::iter::empty());
        assert!(empty.tess_done.is_empty());
        assert_eq!(empty.env_spec_hash, None);
    }

    /// Общие для параллельного энкода данные обязаны быть Sync: диапазоны
    /// стадий делят `FrameResources`/`RenderSnapshot` по ссылке.
    #[test]
    fn encode_shared_state_is_sync() {
        fn assert_sync<T: Sync>() {}
        assert_sync::<crate::resources::FrameResources>();
        assert_sync::<RenderSnapshot>();
        assert_sync::<crate::gpu_timer::GpuTimerFrame<'static>>();
        assert_sync::<RangeSideEffects>();
        assert_sync::<EncodePlan>();
    }
}

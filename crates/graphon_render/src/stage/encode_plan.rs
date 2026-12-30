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
use graphon_runtime_config::Key as RuntimeKey;

/// Максимум диапазонов (и воркеров): больше — только дробит пассы, которые
/// и так связаны общим CPU-состоянием кадра.
pub const MAX_ENCODE_THREADS: usize = 8;

/// Очередь сегмента split-исполнения. v1 не создаёт отдельную compute-очередь:
/// сегмент всё равно кодируется отдельным `CommandEncoder` и уходит в ту же
/// graphics-очередь вызывающего (см. [`Renderer::render_batched_split`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegmentKind {
    Graphics,
    Compute,
}

/// Один сегмент split-кадра: абсолютный диапазон канонического списка стадий
/// и предполагаемая очередь. Диапазоны аддитивны — `default_stages` не
/// переупорядочивается.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSegment {
    pub kind: SegmentKind,
    pub range: std::ops::Range<usize>,
    pub label: &'static str,
}

/// Расписание split-энкода: D0 (graphics prefix) → debug → C0 (compute AO) →
/// D1 (independent graphics) → D2 (tail). Отдельный debug-сегмент нужен,
/// чтобы один submit в каноническом порядке мог проверить все сегменты:
/// prefix, debug, compute, mid, tail.
///
/// Расписание не меняет живой путь: `render`/`render_batched` по-прежнему
/// берут диапазоны из [`EncodePlan::new`]. Split-путь — только additive API
/// [`Renderer::render_batched_split`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameSchedule {
    pub segments: Vec<FrameSegment>,
}

impl FrameSchedule {
    /// Расписание для канонического списка [`super::default_stages`] по его
    /// именам. `None` — список не совпадает с ожидаемым (кастомные стадии,
    /// отсутствующая/переставленная опорная стадия): вызывающий обязан
    /// откатиться на legacy `render_batched`.
    pub fn canonical(stage_names: &[&'static str]) -> Option<Self> {
        // Anchor checks alone accept reordered/inserted stages within a
        // segment. Native compute and multi-CB execution require the exact
        // resource contract, not just intact segment boundaries.
        if !stage_names
            .iter()
            .copied()
            .eq(super::default_stages().iter().map(|stage| stage.name))
        {
            return None;
        }
        fn at(names: &[&'static str], name: &str) -> Option<usize> {
            names.iter().position(|n| *n == name)
        }
        let prefix_first = at(stage_names, "gpu_cull")?;
        let prefix_last = at(stage_names, "depth_pyramid")?;
        let debug_first = at(stage_names, "debug_wireframe")?;
        let debug_last = at(stage_names, "debug_overdraw")?;
        let compute_ao = at(stage_names, "ssao")?;
        let mid_first = at(stage_names, "sao")?;
        let mid_last = at(stage_names, "probe_prefilter")?;
        let tail_first = at(stage_names, "deferred_light")?;
        let tail_last = at(stage_names, "blit_to_swapchain")?;
        // Опорные стадии обязаны идти в каноническом порядке; хвост —
        // последняя стадия списка. Остальное проверит `is_contiguous`.
        if prefix_first != 0
            || tail_last + 1 != stage_names.len()
            || prefix_first > prefix_last
            || prefix_last >= debug_first
            || debug_first > debug_last
            || debug_last >= compute_ao
            || compute_ao >= mid_first
            || mid_first > mid_last
            || mid_last >= tail_first
        {
            return None;
        }
        let schedule = FrameSchedule {
            segments: vec![
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: prefix_first..prefix_last + 1,
                    label: "graphics_prefix",
                },
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: debug_first..debug_last + 1,
                    label: "debug",
                },
                FrameSegment {
                    kind: SegmentKind::Compute,
                    range: compute_ao..compute_ao + 1,
                    label: "compute_ssao",
                },
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: mid_first..mid_last + 1,
                    label: "graphics_mid",
                },
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: tail_first..stage_names.len(),
                    label: "graphics_tail",
                },
            ],
        };
        if !schedule.is_contiguous(stage_names.len()) {
            return None;
        }
        // D1 graphics is intentionally submitted without waiting for C0
        // compute SSAO. If a new pass introduces RAW/WAR/WAW hazards across
        // these ranges, disable split/native scheduling rather than risking
        // an unsynchronized read or concurrent texture layout transition.
        // The topology and the canonical stage list are static across frames.
        static INDEPENDENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        let independent = INDEPENDENT.get_or_init(|| {
            let topo = crate::render_graph::topology();
            let compute = &schedule.segments[2];
            let mid = &schedule.segments[3];
            topo.concurrent_hazards(compute.range.clone(), mid.range.clone())
                .is_empty()
        });
        (*independent).then_some(schedule)
    }

    pub(crate) fn dither(stage_names: &[&'static str]) -> Option<Self> {
        Self::canonical(stage_names)?;
        let taa = stage_names.iter().position(|name| *name == "taa")?;
        if taa == 0 || taa + 1 >= stage_names.len() {
            return None;
        }
        Some(Self {
            segments: vec![
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: 0..taa,
                    label: "graphics_prefix",
                },
                FrameSegment {
                    kind: SegmentKind::Compute,
                    range: taa..taa + 1,
                    label: "compute_dither",
                },
                FrameSegment {
                    kind: SegmentKind::Graphics,
                    range: taa + 1..stage_names.len(),
                    label: "graphics_tail",
                },
            ],
        })
    }

    /// Сегменты идут подряд от 0 до `stage_count`, без пустых и разрывов.
    pub fn is_contiguous(&self, stage_count: usize) -> bool {
        let mut next = 0usize;
        for segment in &self.segments {
            if segment.range.start != next || segment.range.is_empty() {
                return false;
            }
            next = segment.range.end;
        }
        next == stage_count
    }

    /// Диапазоны сегментов в каноническом порядке — вход для
    /// [`EncodePlan::from_ranges`].
    pub fn ranges(&self) -> Vec<std::ops::Range<usize>> {
        self.segments.iter().map(|s| s.range.clone()).collect()
    }

    /// Число стадий, покрываемых расписанием (для проверок).
    pub fn stage_count(&self) -> usize {
        self.segments.last().map_or(0, |s| s.range.end)
    }
}

/// Split-расписание для кадра: только канонический Final-вид. Debug-режимы
/// меняют набор исполняемых стадий гейтами [`EncodePlan::skips`] (ssao/sao/
/// shadow_taa/…), поэтому split v1 откатывается на проверенный sync
/// `render_batched`. `None` — fallback.
pub(crate) fn split_schedule_for(
    debug_view: DebugView,
    stage_names: &[&'static str],
) -> Option<FrameSchedule> {
    if debug_view != DebugView::Final {
        return None;
    }
    FrameSchedule::canonical(stage_names)
}

/// Готовые буферы split-кадра. Поле `upload` (StagingBelt-буфер подготовки)
/// всегда уходит первым; `scene` — graphics-сегменты в каноническом порядке.
/// При fallback-пути (`segments` пуст, `fallback = true`) `scene` — вывод
/// legacy `render_batched` как есть.
///
/// `compute` — отдельный compute-only CB native async пути. При обычном
/// one-queue split/legacy он `None`, и `scene` содержит все сегменты (включая
/// `compute_ssao`, закодированный в graphics-энкодер). Native-кадр кодирует
/// compute-сегмент в `ComputeCommandEncoder`, поэтому `scene` содержит только
/// graphics-сегменты, а `compute` — ssao; отправлять такой кадр обязан
/// [`FrameCommands::submit`], а не `into_command_buffers`.
pub struct FrameCommands {
    pub upload: Option<CommandBuffer>,
    /// GPU procedural camera visibility runs after uploads but before culling.
    /// Kept separate to avoid a standalone queue.submit on camera-only frames.
    pub before_scene: Option<CommandBuffer>,
    pub scene: Vec<CommandBuffer>,
    pub compute: Option<wgpu::ComputeCommandBuffer>,
    pub segments: Vec<FrameSegment>,
    pub fallback: bool,
}

impl FrameCommands {
    /// Legacy/fallback-результат: диапазоны и порядок уже каноничны, но
    /// сегментной метаинформации нет.
    pub fn legacy(commands: Vec<CommandBuffer>) -> Self {
        FrameCommands {
            upload: None,
            before_scene: None,
            scene: commands,
            compute: None,
            segments: Vec::new(),
            fallback: true,
        }
    }

    /// Все graphics-буферы в точном порядке submit: upload → сегменты канона.
    /// Только для кадров без отдельного compute CB; native-кадр обязан идти
    /// через [`Self::submit`], иначе ssao потеряется.
    pub fn into_command_buffers(mut self) -> Vec<CommandBuffer> {
        debug_assert!(
            self.compute.is_none(),
            "compute CB нельзя терять: используйте FrameCommands::submit"
        );
        let mut out = Vec::with_capacity(
            self.scene.len()
                + usize::from(self.upload.is_some())
                + usize::from(self.before_scene.is_some()),
        );
        if let Some(upload) = self.upload.take() {
            out.push(upload);
        }
        if let Some(before_scene) = self.before_scene.take() {
            out.push(before_scene);
        }
        out.extend(self.scene);
        out
    }

    /// Число graphics-буферов при submit (upload + scene); compute CB считается
    /// отдельно (`compute.is_some()`).
    pub fn len(&self) -> usize {
        self.scene.len()
            + usize::from(self.upload.is_some())
            + usize::from(self.before_scene.is_some())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0 && self.compute.is_none()
    }

    /// Вывод содержит split-сегменты (не fallback/legacy).
    pub fn is_split(&self) -> bool {
        !self.segments.is_empty()
    }

    /// Кадр несёт отдельный compute CB (native async путь).
    pub fn has_compute(&self) -> bool {
        self.compute.is_some()
    }
}

/// Метаданные отправки кадра. `graphics_first` — D0 (upload+prefix); `compute`
/// — C0 после wait_for(F1); `graphics_mid` — D1 (debug+mid, без ожидания C0);
/// `graphics_tail` — D2 (с неявным join по shared ssao).
#[derive(Debug, Clone, Default)]
pub struct FrameSubmissions {
    pub graphics_first: Option<wgpu::SubmissionIndex>,
    pub compute: Option<wgpu::SubmissionIndex>,
    pub graphics_mid: Option<wgpu::SubmissionIndex>,
    pub graphics_tail: Option<wgpu::SubmissionIndex>,
    /// Сколько submit'ов реально сделано.
    pub submits: usize,
    /// true — был native-путь с выделенной compute-очередью.
    pub native: bool,
}

/// Вид ошибки отправки кадра.
#[derive(Debug)]
pub enum FrameSubmitErrorKind {
    /// Ошибка compute-очереди (shared/инициализация/валидация).
    Compute(wgpu::ComputeSubmitError),
    /// Кадр нельзя отправить корректно (compute CB без очереди или
    /// неканоническое расписание): ничего не отправлено / compute не потерян.
    Incomplete(String),
}

/// Ошибка native-submit.
///
/// `partial = true` — F1 (D0) уже ушёл, а C0 упал: D1/D2 НЕ отправлены, кадр
/// неполный и его нельзя презентовать/фотографировать. Вызывающий обязан
/// логировать честно и пропустить present; следующий кадр пойдёт заново.
#[derive(Debug)]
pub struct FrameSubmitError {
    pub kind: FrameSubmitErrorKind,
    pub partial: bool,
    pub submissions: FrameSubmissions,
}

impl std::fmt::Display for FrameSubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.kind {
            FrameSubmitErrorKind::Compute(error) => {
                write!(f, "async compute submit: {error}")
            }
            FrameSubmitErrorKind::Incomplete(reason) => {
                write!(f, "async frame submit: {reason}")
            }
        }?;
        if self.partial {
            write!(f, " (partial frame: D0 отправлен, D1/D2 нет)")?;
        }
        Ok(())
    }
}

impl std::error::Error for FrameSubmitError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            FrameSubmitErrorKind::Compute(error) => Some(error),
            FrameSubmitErrorKind::Incomplete(_) => None,
        }
    }
}

/// Каноническое split-расписание native-кадра: ровно четыре graphics-сегмента
/// в порядке prefix/debug/mid/tail вокруг единственного `compute_ssao`, и
/// `scene` содержит ровно столько CB. Ошибка — documented `Incomplete`, без
/// потери compute CB. Чистая функция: тестируется без GPU.
fn canonical_native_layout(segments: &[FrameSegment], scene_len: usize) -> Result<(), String> {
    let canonical = matches!(
        segments
            .iter()
            .map(|s| (s.kind, s.label))
            .collect::<Vec<_>>()
            .as_slice(),
        [
            (SegmentKind::Graphics, "graphics_prefix"),
            (SegmentKind::Graphics, "debug"),
            (SegmentKind::Compute, "compute_ssao"),
            (SegmentKind::Graphics, "graphics_mid"),
            (SegmentKind::Graphics, "graphics_tail"),
        ]
    );
    let graphics_count = segments
        .iter()
        .filter(|s| s.kind == SegmentKind::Graphics)
        .count();
    let late = matches!(
        segments
            .iter()
            .map(|s| (s.kind, s.label))
            .collect::<Vec<_>>()
            .as_slice(),
        [
            (SegmentKind::Graphics, "graphics_prefix"),
            (SegmentKind::Compute, "compute_dither"),
            (SegmentKind::Graphics, "graphics_tail")
        ]
    );
    if (canonical || late) && scene_len == graphics_count {
        Ok(())
    } else {
        Err(format!(
            "неканонический split для native: segments={} scene={scene_len}",
            segments.len()
        ))
    }
}

impl FrameCommands {
    fn incomplete(self, queue: &Queue, reason: String) -> FrameSubmitError {
        // Belt chunks привязаны к submit upload CB. Даже отменённый кадр обязан
        // отправить его отдельно, иначе весь staging-набор будет выделен заново.
        let mut submissions = FrameSubmissions::default();
        if let Some(upload) = self.upload {
            let index = queue.submit([upload]);
            submissions.graphics_first = Some(index);
            submissions.submits = 1;
        }
        FrameSubmitError {
            kind: FrameSubmitErrorKind::Incomplete(reason),
            partial: false,
            submissions,
        }
    }

    /// Централизованная отправка кадра.
    ///
    /// - fallback / кадр без compute CB — прежний один `queue.submit`
    ///   (upload → scene) без изменения порядка.
    /// - native: D0 (upload+graphics_prefix) → F1; C0 (compute ssao)
    ///   `wait_for(F1)` → F2; D1 (debug+graphics_mid) без ложного read-read
    ///   ожидания; D2 (graphics_tail); join по shared `ssao` делает
    ///   cross-queue tracker graphics-очереди.
    ///
    /// `compute` обязан быть тем же адаптером/устройством, что и `queue`.
    pub fn submit(
        self,
        queue: &Queue,
        compute: Option<&wgpu::ComputeQueue>,
    ) -> Result<FrameSubmissions, FrameSubmitError> {
        // Кадр без compute CB (fallback/one-queue split): ровно прежний один
        // submit. `into_command_buffers` здесь безопасен — CB нет.
        if self.compute.is_none() {
            let index = queue.submit(self.into_command_buffers());
            return Ok(FrameSubmissions {
                graphics_first: Some(index),
                submits: 1,
                native: false,
                ..Default::default()
            });
        }
        // Compute CB есть — без очереди/канонического расписания отправить
        // кадр нельзя: submit'им только upload для возврата belt chunks.
        let Some(compute) = compute else {
            return Err(self.incomplete(queue, "compute CB без compute queue".to_string()));
        };
        if !self.is_split() || self.fallback {
            return Err(self.incomplete(
                queue,
                "compute CB без канонического split-расписания".to_string(),
            ));
        }

        let compute_cb = self.compute.as_ref().expect("compute CB проверен выше");
        // Границы segments → группы CB. Каноническое расписание даёт ровно
        // четыре graphics-сегмента; любой другой набор — documented ошибка,
        // а не тихий один submit с потерянным compute CB.
        if let Err(reason) = canonical_native_layout(&self.segments, self.scene.len()) {
            return Err(self.incomplete(queue, reason));
        }

        let mut scene = self.scene.into_iter();
        let mut first = Vec::with_capacity(2);
        if let Some(upload) = self.upload {
            first.push(upload);
        }
        if let Some(before_scene) = self.before_scene {
            first.push(before_scene);
        }
        let mut debug_mid = Vec::with_capacity(2);
        let mut tail = Vec::with_capacity(1);
        for segment in &self.segments {
            if segment.kind == SegmentKind::Compute {
                continue;
            }
            let cb = scene.next().expect("graphics CB на graphics-сегмент");
            match segment.label {
                "graphics_prefix" => first.push(cb),
                "debug" | "graphics_mid" => debug_mid.push(cb),
                "graphics_tail" => tail.push(cb),
                _ => unreachable!("канонический split проверен выше"),
            }
        }
        debug_assert!(scene.next().is_none());

        // D0: upload + graphics_prefix. Все queue.write_buffer кадра уже в
        // pending writes этой graphics-очереди и уезжают вместе с D0 (до C0).
        let f1 = queue.submit(first);
        // C0: compute ssao. Явный префикс — F1; shared-ресурсы дополнительно
        // дают автоматические cross-queue waits в core.
        let compute_index = compute.submit(wgpu::ComputeSubmit {
            command_buffers: &[compute_cb],
            wait_for: std::slice::from_ref(&f1),
        });
        let f2 = match compute_index {
            Ok(f2) => f2,
            Err(error) => {
                // D1/D2 НЕ отправляем: кадр частичный (только D0), present и
                // фото недопустимы. Следующий кадр соберётся заново.
                return Err(FrameSubmitError {
                    kind: FrameSubmitErrorKind::Compute(error),
                    partial: true,
                    submissions: FrameSubmissions {
                        graphics_first: Some(f1),
                        compute: None,
                        graphics_mid: None,
                        graphics_tail: None,
                        submits: 1,
                        native: true,
                    },
                });
            }
        };
        // C0 принят — завершаем graphics-часть: D1 не ждёт C0 (read-read
        // легален после D0), D2 получает join по shared ssao автоматически.
        let d1 = (!debug_mid.is_empty()).then(|| queue.submit(debug_mid));
        let d2 = queue.submit(tail);
        Ok(FrameSubmissions {
            graphics_first: Some(f1),
            compute: Some(f2),
            submits: 3 + usize::from(d1.is_some()),
            graphics_mid: d1,
            graphics_tail: Some(d2),
            native: true,
        })
    }
}

/// Сколько диапазонов просит окружение (`GRAPHON_ENCODE_THREADS`, 1..=8).
/// Мусор/0 — legacy (один CB). Читается раз на кадр.
pub fn encode_threads_from_env() -> usize {
    RuntimeKey::EncodeThreads
        .integer()
        .expect("encoder range count") as usize
}

/// Включены ли scoped-воркеры (`GRAPHON_PARALLEL_ENCODE=1`, по умолчанию off).
pub fn parallel_encode_from_env() -> bool {
    RuntimeKey::ParallelEncode.enabled()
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
        Self::from_ranges(stage_names, debug_view, ranges, parallel)
    }

    /// План по готовым диапазонам (split-сегменты). CPU-гейты те же, что и
    /// у [`Self::new`]; `parallel` для split v1 передаётся `false` — один
    /// encoder на сегмент кодируется последовательно.
    pub(crate) fn from_ranges(
        stage_names: &[&'static str],
        debug_view: DebugView,
        ranges: Vec<std::ops::Range<usize>>,
        parallel: bool,
    ) -> Self {
        let mut skips = Vec::with_capacity(stage_names.len());
        // `GRAPHON_SG_SKIP` читаем один раз за кадр, не на стадию.
        let sg_skip = RuntimeKey::SgSkip.text();
        for name in stage_names {
            skips.push(stage_skip(debug_view, Some(sg_skip.as_ref()), name));
        }
        gate_bloom_pair(stage_names, &mut skips);
        enforce_forward_transparency_dependencies(stage_names, &mut skips);
        enforce_composite_depth_dependencies(stage_names, &mut skips);
        enforce_sky_bake_dependencies(stage_names, &mut skips);
        let parallel = parallel && ranges.len() > 1;
        EncodePlan {
            ranges,
            skips,
            parallel,
        }
    }

    /// Publishing requires a fresh complete mip chain before any shader consumer.
    /// A custom schedule must not expose a previous generation to an earlier draw.
    pub(crate) fn planar_publication_scheduled(&self, stages: &[Stage], view: DebugView) -> bool {
        if !matches!(view.scene_view(), DebugView::Final | DebugView::PlanarReflection) {
            return false;
        }
        let mut captured = false;
        let mut published = false;
        for (stage, skip) in stages.iter().zip(&self.skips) {
            if skip.is_some() { continue; }
            match stage.name {
                "planar_reflection" => { captured = true; published = false; }
                "planar_mips" => published = captured,
                "gbuffer" | "forward_opaque_base" | "forward_transparent" |
                "forward_refraction" | "forward_opaque_resolve" | "forward_transparency_resolve" |
                "glass_depth" | "material_passes_pre_light" | "material_passes_post_light" |
                "material_passes_post_fog" | "post_composite"
                    if !published => return false,
                _ => {}
            }
        }
        published
    }

    /// A mirror may sample the shadow atlas only if this frame produces it before capture.
    /// This decision drives CPU uploads, both cascade passes and the mirror uniform.
    #[cfg(test)]
    pub(crate) fn planar_shadow_light(
        &self,
        snapshot: &crate::snapshot::RenderSnapshot,
        stages: &[Stage],
    ) -> Option<glam::Vec3> {
        self.planar_shadow_light_with_slots(snapshot, stages, snapshot.planar_slots())
    }

    pub(crate) fn planar_shadow_light_with_slots(
        &self,
        snapshot: &crate::snapshot::RenderSnapshot,
        stages: &[Stage],
        slots: crate::snapshot::PlanarSlotMap,
    ) -> Option<glam::Vec3> {
        if !slots.captures.iter().flatten().any(|p| p.shadows)
            || !snapshot.shadows_enabled
            || !matches!(
                snapshot.debug_view.scene_view(),
                DebugView::Final | DebugView::PlanarReflection
            )
        {
            return None;
        }
        let sun = snapshot.direct_sun()?;
        let scheduled = |name| {
            stages
                .iter()
                .zip(&self.skips)
                .position(|(stage, skip)| stage.name == name && skip.is_none())
        };
        let producer = scheduled("planar_shadow")?;
        let consumer = scheduled("planar_reflection")?;
        (producer < consumer).then_some(sun.dir_to_light)
    }

    /// Keep a disabled/custom-skipped auxiliary producer from leaking its previous
    /// output into the camera. Authoring settings remain untouched.
    pub(crate) fn post_for_composite(
        &self,
        mut post: crate::snapshot::PostSettingsSnapshot,
        stages: &[Stage],
        view: DebugView,
    ) -> crate::snapshot::PostSettingsSnapshot {
        let slot = |name| {
            stages
                .iter()
                .zip(&self.skips)
                .position(|(s, skip)| s.name == name && skip.is_none())
        };
        let scheduled = |name| slot(name).is_some();
        let ordered = |a, b| slot(a).zip(slot(b)).is_some_and(|(a, b)| a < b);
        // This is the single publication decision for both the CPU bindings and the
        // composite uniform. A stale flare texture must never become visible on a skip.
        let final_view = view == DebugView::Final;
        if post.anamorphic_streaks.enabled && final_view {
            post.anamorphic_intensity = 0.; // authored override, including zero strength
        }
        post.anamorphic_streaks.enabled &=
            final_view && ordered("taa", "lens_flares") && ordered("lens_flares", "post_composite");
        post.lens_dirt.enabled &= final_view
            && ordered("taa", "bloom_down")
            && ordered("bloom_down", "bloom_up")
            && ordered("bloom_up", "post_composite");
        if !final_view || !ordered("post_composite", "blit_to_swapchain") {
            post.sharpen_deblur = Default::default();
        }
        if !scheduled("bloom_down") || !scheduled("bloom_up") {
            post.bloom_intensity = 0.0;
        }
        if !scheduled("exposure") {
            post.auto_exposure = 0.0;
        }
        if !scheduled("lens_flares") {
            post.flare_intensity = 0.0;
            post.anamorphic_intensity = 0.0;
        }
        post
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

/// Extraction and reconstruction consume one another; never execute half a pyramid.
fn gate_bloom_pair(names: &[&str], skips: &mut [Option<&'static str>]) {
    let ids = ["bloom_down", "bloom_up"].map(|name| names.iter().position(|&s| s == name));
    if ids.iter().any(|id| id.is_none_or(|i| skips[i].is_some())) {
        for i in ids.into_iter().flatten() {
            skips[i].get_or_insert("неполная цепочка Bloom");
        }
    }
}

// A diagnostic skip must not feed stale sky texels to an active consumer.
fn enforce_sky_bake_dependencies(names: &[&str], skips: &mut [Option<&'static str>]) {
    if names.iter().zip(skips.iter()).any(|(name, skip)| {
        matches!(
            *name,
            "env_spec"
                | "sky"
                | "probe_capture"
                | "gi_trace"
                | "forward_transparent"
                | "forward_refraction"
                | "path_trace"
        ) && skip.is_none()
    }) {
        if let Some(bake) = names.iter().position(|name| *name == "sky_bake") {
            skips[bake] = None;
        }
    }
}

/// CompositeDepth must not read an uninitialized TransparentDepth when a
/// user explicitly disables the depth producer through GRAPHON_SG_SKIP.
/// The opaque-only fallback would otherwise sample previous-frame glass.
fn enforce_composite_depth_dependencies(stage_names: &[&str], skips: &mut [Option<&'static str>]) {
    let source = stage_names.iter().position(|name| *name == "glass_depth");
    let resolve = stage_names
        .iter()
        .position(|name| *name == "composite_depth");
    if let Some(resolve) = resolve {
        if let Some(source) = source {
            // Always initialize transparent depth if the composite resolve
            // will execute. Scene-level glass_depth_enabled still disables
            // geometry while retaining the depth clear.
            if source < resolve && skips[resolve].is_none() {
                skips[source] = None;
            } else if source >= resolve || skips[source].is_some() {
                skips[resolve] = Some("нет валидной прозрачной глубины");
            }
        } else {
            skips[resolve] = Some("нет валидной прозрачной глубины");
        }
    }
    // A later composite pass reads the same transparent surface after the
    // particles pass has optionally written cutout depth into it.
    if let Some(late) = stage_names
        .iter()
        .position(|name| *name == "composite_depth_late")
    {
        if let Some(source) = source {
            if source >= late || skips[source].is_some() {
                skips[late] = Some("нет валидной прозрачной глубины");
            }
        } else {
            skips[late] = Some("нет валидной прозрачной глубины");
        }
    }
}

/// A transparent draw must never sample an HDR pyramid whose producer was
/// skipped (e.g. through GRAPHON_SG_SKIP). This check applies to both
/// legacy and split schedulers, independent of the command-buffer boundary.
fn enforce_forward_transparency_dependencies(
    stage_names: &[&str],
    skips: &mut [Option<&'static str>],
) {
    let source = stage_names
        .iter()
        .position(|stage| *stage == "forward_scene_color_pyramid");
    let draw = stage_names
        .iter()
        .position(|stage| *stage == "forward_transparent");
    for name in [
        "forward_transparent",
        "forward_refraction",
        "forward_transparency_resolve",
    ] {
        if let Some(consumer) = stage_names.iter().position(|stage| *stage == name) {
            if source.is_none_or(|source| {
                source >= consumer || skips.get(source).is_some_and(Option::is_some)
            }) {
                skips[consumer] = Some("нет готовой HDR-пирамиды прозрачности");
            }
        }
    }
    // The alpha pass seeds the offscreen buffer with the frozen HDR
    // background, even for scenes containing refraction but no alpha SG.
    // Refraction/resolve must never sample an uninitialized target.
    if let Some(draw) = draw {
        for name in ["forward_refraction", "forward_transparency_resolve"] {
            if let Some(consumer) = stage_names.iter().position(|stage| *stage == name) {
                if draw >= consumer || skips[draw].is_some() {
                    skips[consumer] = Some("нет инициализированного HDR-слоя");
                }
            }
        }
    }
}

/// Причина пропуска стадии на CPU-гейтах (этапы 34b/34c/34e/34f + 41c) или
/// None. Чистая функция — тестируется без GPU.
pub(super) fn stage_skip(
    debug_view: DebugView,
    sg_skip: Option<&str>,
    name: &'static str,
) -> Option<&'static str> {
    if debug_view.transparency_producers().is_some()
        && matches!(
            name,
            "dlaa_edge" | "dlaa_fuse" | "smaa_edge" | "smaa_weights" | "smaa_blend"
        )
    {
        return Some("диагностика прозрачности: без сглаживания");
    }
    if matches!(name, "motion_blur" | "local_exposure") && debug_view != DebugView::Final {
        return Some("post-process is Final-only");
    }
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
            | "particles_distortion"
            | "forward_opaque_base"
            | "forward_opaque_resolve"
            | "forward_scene_color_pyramid"
            | "forward_transparent"
            | "forward_refraction"
            | "forward_transparency_resolve"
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

    #[test]
    fn disabled_post_taps_are_neutral_in_composite_and_bloom_is_indivisible() {
        let stages = default_stages();
        let names: Vec<_> = stages.iter().map(|s| s.name).collect();
        let spec = crate::snapshot::PostSettingsSnapshot {
            bloom_intensity: 2.0,
            flare_intensity: 3.0,
            anamorphic_intensity: 4.0,
            auto_exposure: 1.0,
            ..Default::default()
        };
        let idx = |key| names.iter().position(|&name| name == key).unwrap();
        for skip in [
            None,
            Some("bloom_down"),
            Some("bloom_up"),
            Some("exposure"),
            Some("lens_flares"),
        ] {
            let mut plan = EncodePlan::new(&names, DebugView::Final, 4, true);
            plan.skips.fill(None);
            if let Some(key) = skip {
                plan.skips[idx(key)] = Some("diagnostic skip");
            }
            gate_bloom_pair(&names, &mut plan.skips);
            let gated = plan.post_for_composite(spec, &stages, DebugView::Final);
            let has_bloom = !matches!(skip, Some("bloom_down" | "bloom_up"));
            assert_eq!(plan.skips[idx("bloom_down")].is_none(), has_bloom);
            assert_eq!(plan.skips[idx("bloom_up")].is_none(), has_bloom);
            assert_eq!(gated.bloom_intensity > 0.0, has_bloom);
            assert_eq!(gated.flare_intensity > 0.0, skip != Some("lens_flares"));
            assert_eq!(
                gated.anamorphic_intensity > 0.0,
                skip != Some("lens_flares")
            );
            assert_eq!(gated.auto_exposure > 0.5, skip != Some("exposure"));
        }
    }

    #[test]
    fn ibl_debug_skip_preserves_source_for_active_consumers() {
        let names = ["sky_bake", "env_spec", "sky"];
        for i in [1, 2] {
            let mut skips = [Some("manual"); 3];
            skips[i] = None;
            enforce_sky_bake_dependencies(&names, &mut skips);
            assert!(skips[0].is_none());
        }
        let mut all_off = [Some("manual"); 3];
        enforce_sky_bake_dependencies(&names, &mut all_off);
        assert!(all_off[0].is_some());
    }

    #[test]
    fn depth_pyramid_is_optional_in_the_explicit_skip_plan() {
        assert!(stage_skip(DebugView::Final, None, "depth_pyramid").is_none());
        assert!(stage_skip(DebugView::Final, Some("depth_pyramid"), "depth_pyramid").is_some());
    }

    fn names(n: usize) -> Vec<&'static str> {
        let all: Vec<&'static str> = default_stages().iter().map(|s| s.name).collect();
        all.into_iter().take(n).collect()
    }

    fn canonical_names() -> Vec<&'static str> {
        default_stages().iter().map(|s| s.name).collect()
    }

    #[test]
    fn composite_depth_requires_initialized_transparent_depth() {
        let names = ["glass_depth", "composite_depth", "depth_pyramid"];
        let mut skips = vec![Some("manual"), None, None];
        enforce_composite_depth_dependencies(&names, &mut skips);
        assert!(skips[0].is_none(), "clear is mandatory before composite");
        assert!(skips[1].is_none());

        let mut reversed = vec![None; 2];
        enforce_composite_depth_dependencies(&["composite_depth", "glass_depth"], &mut reversed);
        assert_eq!(reversed[0], Some("нет валидной прозрачной глубины"));
    }

    /// Opaque Forward and transparent HDR capture must be absent in raw
    /// GBuffer/light diagnostic views. The previous legacy "forward_lit"
    /// skip never matched actual stage names.
    #[test]
    fn forward_stages_are_gated_in_diagnostic_views() {
        for name in [
            "forward_opaque_base",
            "forward_opaque_resolve",
            "forward_scene_color_pyramid",
            "forward_transparent",
            "forward_refraction",
            "forward_transparency_resolve",
        ] {
            assert_eq!(
                stage_skip(DebugView::LightComplexity, None, name),
                Some("debug-режим: стадия не участвует"),
                "{name} must not modify debug radiance",
            );
            assert_eq!(
                stage_skip(DebugView::WorldPos, None, name),
                Some("debug-режим: стадия не участвует"),
                "{name} must not shade world position",
            );
            assert_eq!(stage_skip(DebugView::Final, None, name), None);
        }
    }

    /// Split-расписание покрывает каждую каноническую стадию ровно один раз
    /// и идёт без разрывов/пересечений.
    #[test]
    fn split_schedule_covers_every_stage_once() {
        let all = canonical_names();
        let schedule = FrameSchedule::canonical(&all).expect("канонический список");
        let mut indices: Vec<usize> = schedule.ranges().into_iter().flatten().collect();
        indices.sort_unstable();
        assert_eq!(indices, (0..all.len()).collect::<Vec<_>>());
        assert_eq!(schedule.stage_count(), all.len());
        assert!(schedule.is_contiguous(all.len()));
        assert!(schedule.segments.iter().all(|s| !s.range.is_empty()));
    }

    /// The compute AO and independent graphics mid segments must have no
    /// documented read/write or write/write sharing.
    #[test]
    fn native_async_mid_has_no_concurrent_resource_hazards() {
        let topo = crate::render_graph::topology();
        let stages = canonical_names();
        let schedule = FrameSchedule::canonical(&stages).expect("native-safe graph");
        let compute = &schedule.segments[2];
        let mid = &schedule.segments[3];
        let conflicts = topo.concurrent_hazards(compute.range.clone(), mid.range.clone());
        assert!(
            conflicts.is_empty(),
            "native async compute conflicts: {conflicts:?}",
        );
    }

    /// Границы сегментов: prefix gpu_cull..depth_pyramid, отдельный debug,
    /// compute только ssao, независимый mid и хвост до blit_to_swapchain.
    #[test]
    fn split_schedule_segment_boundaries_and_kinds() {
        let all = canonical_names();
        let at = |name: &str| {
            all.iter()
                .position(|n| *n == name)
                .unwrap_or_else(|| panic!("нет стадии {name}"))
        };
        let schedule = FrameSchedule::canonical(&all).expect("канонический список");
        let got: Vec<(SegmentKind, &'static str, std::ops::Range<usize>)> = schedule
            .segments
            .iter()
            .map(|s| (s.kind, s.label, s.range.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    SegmentKind::Graphics,
                    "graphics_prefix",
                    0..at("depth_pyramid") + 1
                ),
                (
                    SegmentKind::Graphics,
                    "debug",
                    at("debug_wireframe")..at("debug_overdraw") + 1
                ),
                (
                    SegmentKind::Compute,
                    "compute_ssao",
                    at("ssao")..at("ssao") + 1
                ),
                (
                    SegmentKind::Graphics,
                    "graphics_mid",
                    at("sao")..at("probe_prefilter") + 1
                ),
                (
                    SegmentKind::Graphics,
                    "graphics_tail",
                    at("deferred_light")..all.len()
                ),
            ]
        );
        // Compute-сегмент — ровно ssao, без соседних стадий.
        let compute = schedule
            .segments
            .iter()
            .find(|s| s.kind == SegmentKind::Compute)
            .expect("compute-сегмент");
        assert_eq!(compute.range, at("ssao")..at("ssao") + 1);
    }

    /// Кастомный/неполный список стадий не получает split-расписание —
    /// вызывающий откатывается на legacy render_batched.
    #[test]
    fn split_schedule_rejects_non_canonical_lists() {
        assert!(FrameSchedule::canonical(&[]).is_none());
        let all = canonical_names();
        assert!(FrameSchedule::canonical(&all[..all.len() - 1]).is_none());
        let mut reordered = all.clone();
        let i = reordered.iter().position(|n| *n == "ssao").expect("ssao");
        reordered.swap(i, i + 1);
        assert!(FrameSchedule::canonical(&reordered).is_none());

        // These swaps preserve every D0/C0/D1/D2 anchor, but violate
        // current-frame radiance and transparency resource dependencies.
        let mut opaque = all.clone();
        let base = opaque
            .iter()
            .position(|n| *n == "forward_opaque_base")
            .unwrap();
        let ssr = opaque.iter().position(|n| *n == "ssr").unwrap();
        opaque.swap(base, ssr);
        assert!(FrameSchedule::canonical(&opaque).is_none());

        let mut transparent = all.clone();
        let pyramid = transparent
            .iter()
            .position(|n| *n == "forward_scene_color_pyramid")
            .unwrap();
        let draw = transparent
            .iter()
            .position(|n| *n == "forward_transparent")
            .unwrap();
        transparent.swap(pyramid, draw);
        assert!(FrameSchedule::canonical(&transparent).is_none());

        let mut inserted = all.clone();
        inserted.insert(draw, "custom_transparency");
        assert!(FrameSchedule::canonical(&inserted).is_none());
    }

    #[test]
    fn skipping_pyramid_also_skips_transparent_draw() {
        let names = [
            "material_passes_post_fog",
            "forward_scene_color_pyramid",
            "forward_transparent",
            "taa",
        ];
        let mut skips = vec![None; names.len()];
        enforce_forward_transparency_dependencies(&names, &mut skips);
        assert!(skips.iter().all(Option::is_none));

        skips[1] = Some("41c: стадия отключена вручную");
        enforce_forward_transparency_dependencies(&names, &mut skips);
        assert_eq!(skips[2], Some("нет готовой HDR-пирамиды прозрачности"));

        let mut missing = vec![None; 2];
        enforce_forward_transparency_dependencies(&["forward_transparent", "taa"], &mut missing);
        assert_eq!(missing[0], Some("нет готовой HDR-пирамиды прозрачности"));

        let mut backward = vec![None; 2];
        enforce_forward_transparency_dependencies(
            &["forward_transparent", "forward_scene_color_pyramid"],
            &mut backward,
        );
        assert_eq!(backward[0], Some("нет готовой HDR-пирамиды прозрачности"));

        let names = [
            "forward_scene_color_pyramid",
            "forward_transparent",
            "forward_refraction",
            "forward_transparency_resolve",
            "taa",
        ];
        let mut skips = vec![None; names.len()];
        enforce_forward_transparency_dependencies(&names, &mut skips);
        assert!(skips.iter().all(Option::is_none));
        skips[1] = Some("41c: стадия отключена вручную");
        enforce_forward_transparency_dependencies(&names, &mut skips);
        assert_eq!(skips[2], Some("нет инициализированного HDR-слоя"));
        assert_eq!(skips[3], Some("нет инициализированного HDR-слоя"));

        skips = vec![None; names.len()];
        skips[0] = Some("41c: стадия отключена вручную");
        enforce_forward_transparency_dependencies(&names, &mut skips);
        assert_eq!(skips[1], Some("нет готовой HDR-пирамиды прозрачности"));
        assert_eq!(skips[2], Some("нет инициализированного HDR-слоя"));
        assert_eq!(skips[3], Some("нет инициализированного HDR-слоя"));
    }

    /// Отчёты сегментов сливаются по абсолютным индексам стадий: каждая
    /// стадия получает запись своего сегмента, без сдвига.
    #[test]
    fn segmented_reports_merge_by_absolute_stage_index() {
        let all = canonical_names();
        let schedule = FrameSchedule::canonical(&all).expect("канонический список");
        let mut full = crate::render_graph::FrameReport::new(0, 1.0, all.len());
        for segment in &schedule.segments {
            let mut part = crate::render_graph::FrameReport::new(0, 1.0, all.len());
            for i in segment.range.clone() {
                part.begin_stage(i);
                part.note_pass(format!("stage-{i}"));
                part.end_stage(i as f32);
            }
            full.merge_range(&part, segment.range.clone());
        }
        for i in 0..all.len() {
            let stage = full.stage(i).expect("стадия отчёта");
            assert_eq!(stage.sub_passes, vec![format!("stage-{i}")], "стадия {i}");
            assert!((stage.cpu_ms - i as f32).abs() < f32::EPSILON);
        }
        // Средний сегмент не исполнял чужие стадии: отчёт диапазона содержит
        // записи только своего абсолютного интервала.
        let mid = schedule
            .segments
            .iter()
            .find(|s| s.label == "graphics_mid")
            .expect("mid");
        let mut part = crate::render_graph::FrameReport::new(0, 1.0, all.len());
        for i in mid.range.clone() {
            part.begin_stage(i);
            part.note_pass("mid");
        }
        for i in 0..all.len() {
            let expected = mid.range.contains(&i);
            let has_mid = part
                .stage(i)
                .map(|s| s.sub_passes.iter().any(|p| p == "mid"))
                .unwrap_or(false);
            assert_eq!(has_mid, expected, "mid-отчёт не должен трогать стадию {i}");
            assert!(
                full.stage(i).is_some_and(|s| !s.sub_passes.is_empty()),
                "полный отчёт потерял стадию {i}"
            );
        }
    }

    /// Split v1 годится только для Final: debug-режимы гейтят стадии, кадр
    /// обязан уйти в legacy render_batched.
    #[test]
    fn split_schedule_requires_final_debug_view() {
        let all = canonical_names();
        assert!(split_schedule_for(DebugView::Final, &all).is_some());
        for view in [
            DebugView::Wireframe,
            DebugView::Ssao,
            DebugView::OverdrawOpaque,
            DebugView::LightComplexity,
        ] {
            assert!(
                split_schedule_for(view, &all).is_none(),
                "{view:?} не должен идти split-путём"
            );
        }
    }

    /// Аддитивность: старый план по-прежнему один диапазон на весь канон, а
    /// `default_stages` не переставлен split-расписанием.
    #[test]
    fn split_schedule_is_additive_to_legacy_plan() {
        let all = canonical_names();
        assert_eq!(all.first().copied(), Some("gpu_cull"));
        assert_eq!(all.last().copied(), Some("blit_to_swapchain"));
        let plan = EncodePlan::new(&all, DebugView::Final, 1, false);
        assert_eq!(plan.ranges, vec![0..all.len()]);
        assert_eq!(plan.len(), 1);
        assert!(!plan.parallel);
        let schedule = FrameSchedule::canonical(&all).expect("канонический список");
        assert_eq!(
            schedule.ranges().into_iter().flatten().collect::<Vec<_>>(),
            (0..all.len()).collect::<Vec<_>>()
        );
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
    fn planar_publication_requires_ordered_capture_and_mips() {
        let run = |order: &[&'static str], skip: Option<usize>| {
            let stages: Vec<_> = order.iter().map(|&name| Stage { name, run: |_| {} }).collect();
            let mut plan = EncodePlan::new(order, DebugView::Final, 1, false);
            if let Some(i) = skip { plan.skips[i] = Some("custom skip"); }
            plan.planar_publication_scheduled(&stages, DebugView::Final)
        };
        let ok = ["planar_reflection", "planar_mips", "glass_depth", "gbuffer", "post_composite"];
        assert!(run(&ok,None));
        assert!(!run(&ok,Some(0)));
        assert!(!run(&ok,Some(1)));
        assert!(!run(&["planar_mips", "planar_reflection", "gbuffer"],None));
        assert!(!run(&["planar_reflection", "glass_depth", "planar_mips"],None));
        assert!(!run(&["post_composite", "planar_reflection", "planar_mips"],None));
    }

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
        let all = canonical_names();
        let plan = EncodePlan::new(&all, DebugView::Final, 1, false);
        assert!(plan.skips.iter().all(|s| s.is_none()));

        // A truncated diagnostic list is not a full Final frame. If only
        // downsample survived, do not report the bloom tap as consumable.
        let up = all.iter().position(|&s| s == "bloom_up").unwrap();
        let partial = EncodePlan::new(&all[..up], DebugView::Final, 1, false);
        assert!(partial.skips[up - 1].is_some());
    }

    /// Сайд-эффекты диапазонов (этап 4): слияние в каноническом порядке —
    /// список тесс-мешей конкатенируется, одиночные писатели берут последнее
    /// значение, пустые диапазоны чужое не затирают.
    #[test]
    fn side_effects_merge_in_canonical_order() {
        let a = RangeSideEffects {
            tess_done: vec![MeshId(1), MeshId(2)],
            env_spec_hash: Some(7),
            captured_probe: None,
            indirect_frame_sky: None,
            brdf_lut_ready: true,
            sky_bake_hash: Some(11),
            ui_overlay_content: None,
            cloud_trace_ran: false,
            cloud_shadow_ran: false,
        };
        let b = RangeSideEffects {
            tess_done: vec![MeshId(3)],
            env_spec_hash: Some(8),
            captured_probe: None,
            indirect_frame_sky: None,
            brdf_lut_ready: false,
            sky_bake_hash: None,
            ui_overlay_content: Some(true),
            cloud_trace_ran: false,
            cloud_shadow_ran: false,
        };
        let c = RangeSideEffects {
            tess_done: Vec::new(),
            env_spec_hash: None,
            captured_probe: None,
            indirect_frame_sky: None,
            brdf_lut_ready: false,
            sky_bake_hash: None,
            ui_overlay_content: Some(false),
            cloud_trace_ran: false,
            cloud_shadow_ran: false,
        };
        let merged = FrameSideEffects::merge([&a, &b, &c]);
        assert_eq!(merged.tess_done, vec![MeshId(1), MeshId(2), MeshId(3)]);
        // Поздний диапазон — единственный писатель в кадре, его значение и
        // побеждает; пустой эффект прошлых не стирает.
        assert_eq!(merged.env_spec_hash, Some(8));
        assert!(merged.brdf_lut_ready);
        assert_eq!(merged.sky_bake_hash, Some(11));
        assert_eq!(merged.ui_overlay_content, Some(false));
        let merged = FrameSideEffects::merge([&a, &RangeSideEffects::default()]);
        assert_eq!(merged.env_spec_hash, Some(7));
        assert_eq!(merged.ui_overlay_content, None);
        assert_eq!(merged.tess_done, vec![MeshId(1), MeshId(2)]);
        // Пустой кадр — пустой итог.
        let empty = FrameSideEffects::merge(std::iter::empty());
        assert!(empty.tess_done.is_empty());
        assert_eq!(empty.env_spec_hash, None);
        assert!(!empty.brdf_lut_ready);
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

    /// Native-submit принимает только каноническую раскладку graphics-CB;
    /// всё остальное — documented `Incomplete` (без потери compute CB и без
    /// debug-паники).
    #[test]
    fn native_layout_accepts_canonical_and_rejects_others() {
        let seg = |kind, start, end, label| FrameSegment {
            kind,
            range: start..end,
            label,
        };
        let canonical = vec![
            seg(SegmentKind::Graphics, 0, 14, "graphics_prefix"),
            seg(SegmentKind::Graphics, 14, 16, "debug"),
            seg(SegmentKind::Compute, 16, 17, "compute_ssao"),
            seg(SegmentKind::Graphics, 17, 22, "graphics_mid"),
            seg(SegmentKind::Graphics, 22, 55, "graphics_tail"),
        ];
        assert!(canonical_native_layout(&canonical, 4).is_ok());

        // Не хватает graphics-CB (count mismatch).
        assert!(canonical_native_layout(&canonical, 3).is_err());
        // Compute-сегмент потерян/переставлен.
        let mut wrong_kind = canonical.clone();
        wrong_kind[2].kind = SegmentKind::Graphics;
        assert!(canonical_native_layout(&wrong_kind, 5).is_err());
        let mut reordered = canonical.clone();
        reordered.swap(0, 1);
        assert!(canonical_native_layout(&reordered, 4).is_err());
        // Неизвестная метка.
        let mut wrong_label = canonical.clone();
        wrong_label[0].label = "import";
        assert!(canonical_native_layout(&wrong_label, 4).is_err());
        // Неполный/пустой кадр.
        assert!(canonical_native_layout(&[], 0).is_err());
    }
}

#[cfg(test)]
mod dither_schedule_tests {
    use super::*;
    #[test]
    fn native_dither_schedule_is_contiguous_and_submittable() {
        let stages = super::super::default_stages();
        let names: Vec<_> = stages.iter().map(|stage| stage.name).collect();
        let schedule = FrameSchedule::dither(&names).expect("canonical stages");
        assert!(schedule.is_contiguous(names.len()));
        let compute = &schedule.segments[1];
        assert_eq!(&names[compute.range.clone()], &["taa"]);
        assert!(canonical_native_layout(&schedule.segments, 2).is_ok());
        assert!(canonical_native_layout(&schedule.segments, 3).is_err());
    }
}

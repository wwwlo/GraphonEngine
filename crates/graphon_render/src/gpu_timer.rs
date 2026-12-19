//! GPU-таймер кадра (план «Профайлер», этап 3): таймстампы пассов через
//! общий query-set кадра, resolve в буфер, чтение на следующем кадре.
//!
//! Слоты query-set выдаются парами (begin/end) в порядке создания пассов.
//! Привязка пары к пассу отчёта — явная: `FrameContext::gpu_stamp(label)` сам
//! пишет метку и номер пары в отчёт (`StageReport::sub_pass_pairs`), поэтому
//! copy/uninstrumented пассы и переполнение слотов не сдвигают чужие замеры.
//! Индекс пары в [`GpuTimer::last_pass_ms`] равен `query_slot / 2`.
//! Стоимость нулевая, пока [`gpu_timing_enabled`] false: пассы пишут
//! `timestamp_writes: None` (см. `FrameContext::gpu_stamp`).
//!
//! Чтение — двухкадровая схема без блокировки рендер-потока: кадр N
//! resolve'ит query-set и копирует его в staging внутри своего encoder'а;
//! кадр N+1 стартует map_async (колбэк — в опросе устройства), и как только
//! данные готовы, тики конвертируются в мс через `get_timestamp_period`.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;

use wgpu::{CommandEncoder, Device, QuerySet, Queue};

/// Галка «GPU» панели «Профайлер»: пишет UI, читает рендер-поток каждый
/// кадр. По умолчанию выкл: таймстампы не бесплатны на некоторых драйверах.
static GPU_TIMING_ENABLED: AtomicBool = AtomicBool::new(false);

/// UI: включить/выключить запись GPU-таймстампов.
pub fn set_gpu_timing(enabled: bool) {
    GPU_TIMING_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Рендер: писать ли таймстампы в этом кадре.
pub fn gpu_timing_enabled() -> bool {
    GPU_TIMING_ENABLED.load(Ordering::Relaxed)
}

/// Потолок пар таймстампов на кадр (2× в query-слотах). Конвейер ~40 пассов
/// с запасом на теневые каскады/пирамиду; сверх — пассы без тайминга.
const MAX_PASSES: u32 = 256;

/// Атомарная раздача пар query-слотов (этап 4): диапазоны стадий кодируются
/// параллельно, каждый берёт следующую пару begin/end. Пара всегда явная —
/// отчёт привязывает её к пассу (`sub_pass_pairs`), порядок раздачи на
/// привязку не влияет. Возвращает индекс пары (`query_slot / 2`) или None,
/// если слоты кадра исчерпаны. Relaxed достаточно: нужна лишь уникальность
/// индексов, а не порядок относительно других данных.
pub fn alloc_pair(cursor: &AtomicU32, capacity: u32) -> Option<u32> {
    let mut idx = cursor.load(Ordering::Relaxed);
    loop {
        if idx + 2 > capacity {
            return None;
        }
        match cursor.compare_exchange_weak(idx, idx + 2, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return Some(idx / 2),
            Err(actual) => idx = actual,
        }
    }
}

/// Доступ пассов к query-set кадра: живёт в `FrameContext`, заполняется
/// `encode_stages` только когда таймер активен. Счётчик — атомарный: пассы
/// берут слоты через `FrameContext::gpu_stamp` (сам пишет метку и пару в
/// отчёт), не конфликтуя с заимствованиями ресурсов ctx; параллельные
/// диапазоны стадий делят один курсор.
#[derive(Clone, Copy)]
pub struct GpuTimerFrame<'a> {
    /// Общий query-set кадра (пары слотов begin/end).
    pub query_set: &'a QuerySet,
    /// Следующий свободный слот (чётный: begin; нечётный: end).
    pub cursor: &'a AtomicU32,
    /// Число query-слотов (включая end-слоты): переполнение — пасс без
    /// тайминга (в отчёте пара None).
    pub capacity: u32,
    /// Optional device capability for timing dispatches within a compute pass.
    pub supports_inside_passes: bool,
}

/// Preparation commands use the same query set, but are not render stages.
pub(crate) const PREP_STAGE: usize = usize::MAX;
pub(crate) const RT_DEFORM: &str = "rt_deform";
pub(crate) const RT_BLAS_BUILD: &str = "rt_blas_build";
pub(crate) const RT_BLAS_REFIT: &str = "rt_blas_refit";
pub(crate) const RT_TLAS_BUILD: &str = "rt_tlas_build";
pub(crate) const ASYNC_GRAPHICS_JOIN_GAP: &str = "async_graphics_join_gap";

/// Record one endpoint of the graphics-queue gap between D1 and D2.
/// Empty passes require only TIMESTAMP_QUERY, not encoder timestamp support.
pub(crate) fn write_join_stamp(
    timer: GpuTimerFrame<'_>,
    encoder: &mut CommandEncoder,
    pair: u32,
    end: bool,
) {
    let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
        label: Some(ASYNC_GRAPHICS_JOIN_GAP),
        timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
            query_set: timer.query_set,
            beginning_of_pass_write_index: end.then_some(pair * 2 + 1),
            end_of_pass_write_index: (!end).then_some(pair * 2),
        }),
    });
}

/// Measure a GPU command region across multiple compute passes. Timestamp
/// writes at empty pass boundaries require only TIMESTAMP_QUERY, unlike
/// CommandEncoder::write_timestamp (a separate optional device feature).
pub(crate) fn measure_prep<T>(
    timer: Option<GpuTimerFrame<'_>>,
    keys: &mut crate::render_graph::PassPairKeys,
    encoder: &mut CommandEncoder,
    label: &'static str,
    encode: impl FnOnce(&mut CommandEncoder) -> T,
) -> T {
    let Some(timer) = timer else {
        return encode(encoder);
    };
    let Some(pair) = alloc_pair(timer.cursor, timer.capacity) else {
        return encode(encoder);
    };
    let occurrence = keys.iter().filter(|(_, key)| key.label == label).count() as u32;
    keys.push((
        pair,
        crate::render_graph::PassKey {
            stage: PREP_STAGE,
            label: label.to_owned(),
            occurrence,
        },
    ));
    {
        let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: timer.query_set,
                beginning_of_pass_write_index: Some(pair * 2),
                end_of_pass_write_index: None,
            }),
        });
    }
    let result = encode(encoder);
    {
        let _pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some(label),
            timestamp_writes: Some(wgpu::ComputePassTimestampWrites {
                query_set: timer.query_set,
                beginning_of_pass_write_index: None,
                end_of_pass_write_index: Some(pair * 2 + 1),
            }),
        });
    }
    result
}

/// Sum regions with the same logical preparation label. Readback is delayed,
/// so never assign durations according to the current frame's slot order.
pub(crate) fn prep_region_ms(
    times: &[f32],
    keys: &[crate::render_graph::PassKey],
    label: &str,
) -> f32 {
    times
        .iter()
        .zip(keys)
        .filter(|(_, key)| key.stage == PREP_STAGE && key.label == label)
        .map(|(ms, _)| *ms)
        .sum()
}

/// Разбор resolve-буфера (тики → мс на пасс) — чистая функция для тестов.
/// `ticks` — сырые u64 в порядке слотов; берутся пары (begin, end) с шага 0.
/// `period_ns` — наносекунд на тик (`Queue::get_timestamp_period`).
pub fn parse_pass_ms(ticks: &[u64], period_ns: f32) -> Vec<f32> {
    parse_observed_ms(ticks, period_ns)
        .map(|value| value.unwrap_or_default())
        .collect()
}

fn parse_observed_ms(ticks: &[u64], period_ns: f32) -> impl Iterator<Item = Option<f32>> + '_ {
    ticks
        .chunks_exact(2)
        .map(move |p| observed_duration(p[0], p[1], period_ns))
}

fn observed_duration(begin: u64, end: u64, period_ns: f32) -> Option<f32> {
    // A cleared/unwritten pair is not a measured zero. Two equal nonzero
    // timestamps, however, are a legitimate sub-tick elapsed duration.
    let dt = end.checked_sub(begin)?;
    (end != 0 && period_ns.is_finite() && period_ns > 0.0)
        .then_some(dt as f32 * period_ns / 1e6)
        .filter(|ms| ms.is_finite())
}

/// Таймер кадра: владелец query-set и readback-буферов. Живёт в `Renderer`.
///
/// Порядок кадра: `finish_frame` (в encode_stages, encoder жив) resolve'ит
/// занятые слоты и копирует их во свободный staging-слот; маппинг слота
/// стартует только ПОСЛЕ submit'а кадра (`begin_map` из
/// `Renderer::service_gpu_timer`) — wgpu не пускает в submit буфер с
/// висящим map_async. Слотов два: пока один мапится, второй принимает
/// копию следующего кадра.
pub struct GpuTimer {
    query_set: QuerySet,
    supports_inside_passes: bool,
    /// Query-слотов выделено (2 на пасс).
    capacity: u32,
    /// Куда resolve'им query-set кадра (GPU-only).
    resolve: wgpu::Buffer,
    /// Двойной staging: чётный/нечётный кадр по очереди.
    staging: [wgpu::Buffer; 2],
    /// Следующий слот для копии (курсор).
    slot: usize,
    /// Слот, чей resolve ушёл в очередь: маппить после submit'а кадра.
    map_armed: Option<usize>,
    /// Слот с висящим map_async (и его приёмник статуса).
    mapped_slot: Option<usize>,
    map_rx: Option<mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>>,
    /// Логические ключи пассов кадра, чей resolve ждёт маппинга (индекс =
    /// пара). Readback относится к ПРОШЛОМУ кадру — ключи хранятся вместе с
    /// ним, и мс подбираются по логическому пассу, а не по номеру пары
    /// (этап 4: атомарный курсор, параллельный энкод).
    map_keys: Option<Vec<crate::render_graph::PassKey>>,
    /// Период таймера устройства, нс на тик.
    period_ns: f32,
    /// Период уже прочитан с очереди (ensure_period).
    period_set: bool,
    /// Слоты, занятые текущим кадром (атомарно: диапазоны стадий кадра
    /// могут кодироваться параллельно).
    used: AtomicU32,
    /// Слоты кадра, чей resolve ждёт маппинга (used обнуляется в конце
    /// кадра — разбор идёт по этой копии).
    map_used: u32,
    map_origin: Option<(u64, u64)>,
    pub(crate) resolved_sample: Option<crate::profiler_export::ResolvedProfilerGpu>,
    /// Мс по пассам последнего разобранного кадра (индекс = пара слотов,
    /// т.е. `query_slot / 2`). Пары принадлежат тому кадру; отчёт следующего
    /// кадра подбирает их по `last_pass_keys`.
    pub last_pass_ms: Vec<f32>,
    /// Логические ключи пассов последнего разобранного кадра параллельно
    /// `last_pass_ms` (индекс = пара). Смена гейтов/параллельного порядка
    /// между кадрами не сдвигает чужие замеры.
    pub last_pass_keys: Vec<crate::render_graph::PassKey>,
}

impl GpuTimer {
    /// Создаёт таймер для устройства с `Features::TIMESTAMP_QUERY`.
    /// Период таймера (`Queue::get_timestamp_period`) подтягивается
    /// [`Self::ensure_period`] из render(): у Renderer'а есть очередь там.
    pub fn new(device: &Device) -> Self {
        let capacity = MAX_PASSES * 2;
        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("gpu timer"),
            ty: wgpu::QueryType::Timestamp,
            count: capacity,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu timer resolve"),
            size: capacity as u64 * 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let staging = [0, 1].map(|i| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(if i == 0 {
                    "gpu timer staging a"
                } else {
                    "gpu timer staging b"
                }),
                size: capacity as u64 * 8,
                usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        });
        GpuTimer {
            query_set,
            supports_inside_passes: device
                .features()
                .contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES),
            capacity,
            resolve,
            staging,
            slot: 0,
            map_armed: None,
            mapped_slot: None,
            map_rx: None,
            map_keys: None,
            period_ns: 1.0,
            period_set: false,
            used: AtomicU32::new(0),
            map_used: 0,
            map_origin: None,
            resolved_sample: None,
            last_pass_ms: Vec::new(),
            last_pass_keys: Vec::new(),
        }
    }

    /// Период таймера с очереди (первый render() с queue).
    pub fn ensure_period(&mut self, queue: &Queue) {
        if !self.period_set {
            self.period_ns = queue.get_timestamp_period();
            self.period_set = true;
        }
    }

    /// Подъём готового разбора: слот, висящий на map_async, дочитался —
    /// парсим тики в мс по пассам и освобождаем слот. Без блокировки.
    pub fn poll_ready(&mut self) {
        let Some(rx) = self.map_rx.as_ref() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => {}
            Err(mpsc::TryRecvError::Empty) => return,
            _ => {
                // A failed/disconnected map must not permanently occupy the staging slot.
                self.map_rx = None;
                if let Some(slot) = self.mapped_slot.take() {
                    self.staging[slot].unmap();
                }
                self.map_keys = None;
                self.map_origin = None;
                self.last_pass_ms.clear();
                self.last_pass_keys.clear();
                return;
            }
        }
        self.map_rx = None;
        let parsed = self
            .staging
            .get(self.mapped_slot.expect("completed map has staging slot"))
            .and_then(|buf| {
                buf.slice(..)
                    .get_mapped_range()
                    .map(|data| {
                        data.chunks_exact(16)
                            .take(self.map_used as usize / 2)
                            .map(|pair| {
                                let tick = |bytes: &[u8]| {
                                    u64::from_le_bytes(bytes.try_into().expect("8 tick bytes"))
                                };
                                observed_duration(
                                    tick(&pair[..8]),
                                    tick(&pair[8..]),
                                    self.period_ns,
                                )
                            })
                            .collect::<Vec<_>>()
                    })
                    .ok()
            })
            .unwrap_or_default();
        if let Some(slot) = self.mapped_slot.take() {
            self.staging[slot].unmap();
        }
        self.last_pass_ms = parsed.iter().map(|ms| ms.unwrap_or_default()).collect();
        // Ключи идут парой к мс: readback относится к кадру, чей resolve
        // копировал эти ключи (см. finish_frame).
        self.last_pass_keys = self.map_keys.take().unwrap_or_default();
        if let Some((stream_id, frame_index)) = self.map_origin.take() {
            let passes = self
                .last_pass_keys
                .iter()
                .enumerate()
                .filter(|(_, key)| !key.label.is_empty())
                .map(|(i, key)| (key.clone(), parsed.get(i).copied().flatten()))
                .collect();
            self.resolved_sample = Some(crate::profiler_export::ResolvedProfilerGpu {
                stream_id,
                frame_index,
                passes,
            });
        }
    }

    /// Раздача слотов пассам (через `FrameContext::gpu_stamp`). &self:
    /// сосуществует с заимствованиями ресурсов у вызывающего.
    pub fn frame_view(&self) -> GpuTimerFrame<'_> {
        GpuTimerFrame {
            query_set: &self.query_set,
            cursor: &self.used,
            capacity: self.capacity,
            supports_inside_passes: self.supports_inside_passes,
        }
    }

    /// Сколько query-слотов кадр уже занял (par: пасс брал пару). Курсор
    /// атомарный — читается после join диапазонов стадий.
    pub fn used_slots(&self) -> u32 {
        self.used.load(Ordering::Relaxed)
    }

    /// Конец кадра (в `encode_stages`, encoder ещё жив): resolve занятых
    /// слотов и копия в свободный staging-слот. Маппинг — НЕ здесь: буфер
    /// ещё будет использован этим же submit'ом (wgpu штрафует map_async
    /// до submit'а), см. [`Self::begin_map`]. Оба слота заняты — кадр без
    /// GPU-таймингов (корректность не страдает).
    /// `keys` — логические ключи пассов кадра (индекс = пара): хранятся
    /// вместе с копией до разбора, чтобы следующий кадр подобрал мс по
    /// стадии+метке+вхождению, а не по номеру пары.
    pub fn finish_frame(
        &mut self,
        encoder: &mut CommandEncoder,
        keys: Vec<crate::render_graph::PassKey>,
    ) {
        self.finish_frame_tagged(encoder, keys, None);
    }

    /// Called only after all stage ranges have stopped allocating timestamp
    /// pairs. Reset a discarded frame before creating a standalone resolve CB.
    pub(crate) fn skip_uncollectable_frame(&mut self) -> Option<&'static str> {
        if self.used_slots() == 0 {
            Some("no_pairs")
        } else if self.map_armed.is_some() || self.mapped_slot.is_some() {
            self.used.store(0, Ordering::Relaxed);
            Some("collector_busy")
        } else {
            None
        }
    }

    pub(crate) fn finish_frame_tagged(
        &mut self,
        encoder: &mut CommandEncoder,
        keys: Vec<crate::render_graph::PassKey>,
        origin: Option<(u64, u64)>,
    ) -> &'static str {
        if let Some(status) = self.skip_uncollectable_frame() {
            return status;
        }
        let used = self.used_slots();
        let slot = self.slot;
        encoder.resolve_query_set(&self.query_set, 0..used, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.staging[slot], 0, used as u64 * 8);
        self.map_armed = Some(slot);
        self.map_used = used;
        self.map_keys = Some(keys);
        self.map_origin = origin;
        self.slot = 1 - self.slot;
        self.used.store(0, Ordering::Relaxed);
        "queued"
    }

    /// Отмена кадра, чей resolve/CB так и не был отправлен (partial/aborted
    /// native submit). Возвращает зарезервированный staging-слот и сбрасывает
    /// курсор пар: следующая карта не должна читать незаписанный буфер и
    /// присваивать stale GPU-мс.
    pub fn abort_frame(&mut self) {
        if self.map_armed.take().is_some() {
            // finish_frame уже переключил slot — возвращаем его.
            self.slot = 1 - self.slot;
            self.map_used = 0;
            self.map_keys = None;
            self.map_origin = None;
        }
        self.used.store(0, Ordering::Relaxed);
    }

    /// После submit'а кадра (рендер-поток): resolve копии уже в очереди —
    /// стартуем map_async; в опросе устройства догоняем колбэк.
    pub fn begin_map(&mut self) {
        let Some(slot) = self.map_armed.take() else {
            return;
        };
        let (tx, rx) = mpsc::channel();
        self.staging[slot]
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                tx.send(r).ok();
            });
        self.map_rx = Some(rx);
        self.mapped_slot = Some(slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prep_regions_sum_repeated_refits_without_counting_render_stages() {
        use crate::render_graph::PassKey;
        let key = |stage, label: &str, occurrence| PassKey {
            stage,
            label: label.to_owned(),
            occurrence,
        };
        let keys = [
            key(PREP_STAGE, RT_BLAS_REFIT, 0),
            key(0, RT_BLAS_REFIT, 0),
            key(PREP_STAGE, RT_BLAS_BUILD, 0),
            key(PREP_STAGE, RT_BLAS_REFIT, 1),
        ];
        let times = [0.25, 99.0, 2.0, 0.75];
        assert_eq!(prep_region_ms(&times, &keys, RT_BLAS_REFIT), 1.0);
        assert_eq!(prep_region_ms(&times, &keys, RT_BLAS_BUILD), 2.0);
        assert_eq!(prep_region_ms(&times, &keys, RT_TLAS_BUILD), 0.0);
    }

    /// Тики → мс: период 1 нс, дельта 2_000_000 тиков = 2 мс.
    #[test]
    fn parse_converts_ticks_to_ms() {
        let ticks = [1_000_000u64, 3_000_000, 5_000_000, 5_500_000];
        let ms = parse_pass_ms(&ticks, 1.0);
        assert_eq!(ms.len(), 2);
        assert!((ms[0] - 2.0).abs() < 1e-6);
        assert!((ms[1] - 0.5).abs() < 1e-6);
        // Период в нс масштабирует: 32 нс/тик (типичный GPU) на 1M тиков = 32 мс.
        let ms = parse_pass_ms(&[0, 1_000_000], 32.0);
        assert!((ms[0] - 32.0).abs() < 1e-4);
    }

    #[test]
    fn profiler_samples_distinguish_real_zero_from_missing_and_invalid() {
        let ticks = [1_000u64, 1_000, 0, 0, 10, 9, 0, 1_000_000, 4];
        assert_eq!(
            parse_observed_ms(&ticks, 1.0).collect::<Vec<_>>(),
            [Some(0.0), None, None, Some(1.0)]
        );
    }

    /// Нечётный хвост (обрезанный resolve) и врапaround не паникуют.
    #[test]
    fn parse_tolerates_odd_and_wrap() {
        assert!(parse_pass_ms(&[42], 1.0).is_empty());
        let ms = parse_pass_ms(&[100, 50], 1.0);
        assert_eq!(ms, vec![0.0]);
    }

    /// Галка GPU: дефолт выкл, сеттер/геттер зеркалят.
    #[test]
    fn gpu_timing_flag_defaults_off() {
        set_gpu_timing(false);
        assert!(!gpu_timing_enabled());
        set_gpu_timing(true);
        assert!(gpu_timing_enabled());
        set_gpu_timing(false);
    }

    /// Атомарная раздача пар (этап 4): курсор общий для диапазонов стадий,
    /// пары уникальны, слоты исчерпываются ровно по capacity.
    #[test]
    fn pair_allocator_is_atomic_and_unique() {
        let cursor = AtomicU32::new(0);
        let capacity = 64; // 32 пары
        let mut got: Vec<u32> = (0..16)
            .filter_map(|_| alloc_pair(&cursor, capacity))
            .collect();
        assert_eq!(got.len(), 16);
        assert_eq!(cursor.load(Ordering::Relaxed), 32);
        // Ещё 16 пар — ровно до capacity; отказ не двигает курсор,
        // поэтому resolve никогда не выйдет за границы query-set.
        got.extend((0..16).filter_map(|_| alloc_pair(&cursor, capacity)));
        assert_eq!(got.len(), 32);
        assert!(alloc_pair(&cursor, capacity).is_none());
        assert_eq!(cursor.load(Ordering::Relaxed), capacity);
        got.sort_unstable();
        got.dedup();
        assert_eq!(got, (0..32).collect::<Vec<u32>>());
    }

    /// Параллельные диапазоны делят курсор без гонок: каждая пара встречается
    /// ровно один раз; порядок раздачи между кадрами не важен, потому что
    /// мс подбираются по логическому ключу пасса (см. render_graph).
    #[test]
    fn pair_allocator_under_threads_is_unique() {
        let cursor = AtomicU32::new(0);
        let pairs: Vec<Vec<u32>> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| s.spawn(|| (0..16).filter_map(|_| alloc_pair(&cursor, 128)).collect()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let mut all: Vec<u32> = pairs.into_iter().flatten().collect();
        let total = all.len();
        assert_eq!(total, 64, "все пары выданы");
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), 64, "пары уникальны между потоками");
        assert_eq!(all, (0..64).collect::<Vec<u32>>());
    }
}

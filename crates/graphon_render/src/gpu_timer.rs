//! GPU-таймер кадра (план «Профайлер», этап 3): таймстампы пассов через
//! общий query-set кадра, resolve в буфер, чтение на следующем кадре.
//!
//! Слоты query-set выдаются парами (begin/end) в порядке создания пассов —
//! тот же порядок, что у `FrameContext::note_pass`, по нему GPU-мс спариваются
//! со стадиями CPU-отчёта. Стоимость нулевая, пока [`gpu_timing_enabled`]
//! false: пассы пишут `timestamp_writes: None` (см. `FrameContext::gpu_stamp`).
//!
//! Чтение — двухкадровая схема без блокировки рендер-потока: кадр N
//! resolve'ит query-set и копирует его в staging внутри своего encoder'а;
//! кадр N+1 стартует map_async (колбэк — в опросе устройства), и как только
//! данные готовы, тики конвертируются в мс через `get_timestamp_period`.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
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
const MAX_PASSES: u32 = 128;

/// Доступ пассов к query-set кадра: живёт в `FrameContext`, заполняется
/// `encode_stages` только когда таймер активен. Счётчик — Cell: пассы
/// берут слоты через `FrameContext::gpu_stamp(&self)`, не конфликтуя с
/// заимствованиями ресурсов ctx (пайплайны/группы держат &ctx).
pub struct GpuTimerFrame<'a> {
    /// Общий query-set кадра (пары слотов begin/end).
    pub query_set: &'a QuerySet,
    /// Следующий свободный слот (чётный: begin; нечётный: end).
    pub cursor: &'a Cell<u32>,
    /// Число query-слотов (включая end-слоты): переполнение — без тайминга.
    pub capacity: u32,
}

/// Разбор resolve-буфера (тики → мс на пасс) — чистая функция для тестов.
/// `ticks` — сырые u64 в порядке слотов; берутся пары (begin, end) с шага 0.
/// `period_ns` — наносекунд на тик (`Queue::get_timestamp_period`).
pub fn parse_pass_ms(ticks: &[u64], period_ns: f32) -> Vec<f32> {
    ticks
        .chunks_exact(2)
        .map(|pair| {
            let (begin, end) = (pair[0], pair[1]);
            if end >= begin {
                (end - begin) as f32 * period_ns / 1e6
            } else {
                0.0 // врапaround/битый слот — не паникуем
            }
        })
        .collect()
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
    /// Период таймера устройства, нс на тик.
    period_ns: f32,
    /// Период уже прочитан с очереди (ensure_period).
    period_set: bool,
    /// Слоты, занятые текущим кадром.
    used: Cell<u32>,
    /// Слоты кадра, чей resolve ждёт маппинга (used обнуляется в конце
    /// кадра — разбор идёт по этой копии).
    map_used: u32,
    /// Мс по пассам последнего разобранного кадра (порядок = порядок stamp).
    pub last_pass_ms: Vec<f32>,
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
            capacity,
            resolve,
            staging,
            slot: 0,
            map_armed: None,
            mapped_slot: None,
            map_rx: None,
            period_ns: 1.0,
            period_set: false,
            used: Cell::new(0),
            map_used: 0,
            last_pass_ms: Vec::new(),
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
        let ready = self
            .map_rx
            .as_ref()
            .is_some_and(|rx| rx.try_recv().map(|r| r.is_ok()).unwrap_or(false));
        if !ready {
            return;
        }
        self.map_rx = None;
        let parsed = self
            .staging
            .get(self.mapped_slot.unwrap_or(0))
            .and_then(|buf| {
                buf.slice(..)
                    .get_mapped_range()
                    .map(|data| {
                        let ticks: Vec<u64> = data
                            .chunks_exact(8)
                            .map(|b| {
                                u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
                            })
                            .collect();
                        parse_pass_ms(&ticks[..self.map_used as usize], self.period_ns)
                    })
                    .ok()
            })
            .unwrap_or_default();
        if let Some(slot) = self.mapped_slot.take() {
            self.staging[slot].unmap();
        }
        self.last_pass_ms = parsed;
    }

    /// Раздача слотов пассам (через `FrameContext::gpu_stamp`). &self:
    /// сосуществует с заимствованиями ресурсов у вызывающего.
    pub fn frame_view(&self) -> GpuTimerFrame<'_> {
        GpuTimerFrame {
            query_set: &self.query_set,
            cursor: &self.used,
            capacity: self.capacity,
        }
    }

    /// Конец кадра (в `encode_stages`, encoder ещё жив): resolve занятых
    /// слотов и копия в свободный staging-слот. Маппинг — НЕ здесь: буфер
    /// ещё будет использован этим же submit'ом (wgpu штрафует map_async
    /// до submit'а), см. [`Self::begin_map`]. Оба слота заняты — кадр без
    /// GPU-таймингов (корректность не страдает).
    pub fn finish_frame(&mut self, encoder: &mut CommandEncoder) {
        let used = self.used.get();
        if used == 0 {
            return;
        }
        if self.map_armed.is_some() || self.mapped_slot.is_some() {
            // Слот кандидат занят: ждём подъёма прошлых.
            self.used.set(0);
            return;
        }
        let slot = self.slot;
        encoder.resolve_query_set(&self.query_set, 0..used, &self.resolve, 0);
        encoder.copy_buffer_to_buffer(&self.resolve, 0, &self.staging[slot], 0, used as u64 * 8);
        self.map_armed = Some(slot);
        self.map_used = used;
        self.slot = 1 - self.slot;
        self.used.set(0);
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
}

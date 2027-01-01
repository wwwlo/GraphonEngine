//! Рендер-поток (фаза 4, приём Bevy «pipelined rendering»): симуляция и
//! extract живут на главном потоке, весь GPU-путь (acquire → encode →
//! submit → present) — в выделенном. Мир и рендер разделены каналом:
//! по нему летит только [`Job`] с owned-снапшотом, без ссылок и локов.

use graphon_runtime_config::Key as RuntimeKey;
use std::sync::Arc;
use std::time::{Duration, Instant};

use winit::window::Window;

use graphon_gfx::{Gfx, OutputDepth, VSync};
use graphon_render::mesh::MeshId;
use graphon_render::stage::FrameCommands;
use graphon_render::{RenderSnapshot, Renderer};

use crate::content_browser::{PreviewStore, SgComputePreviewRequest, SgPreviewRequest};
use crate::editor::UiFrame;

/// Запрос GPU-бейка канваса дизайнера `.gui` (волна 4.13): панель шлёт
/// кадр своего `UiRuntime` + вид, рендер-поток печатает его в Rgba8Unorm
/// (`graphon_render::ui_designer`) и отвечает TextureId нативной текстуры
/// egui + ёмкостью текстуры (панель считает UV). Не более одного на кадр;
/// при слиянии очереди выживает запрос свежайшего кадра — панель просто
/// ждёт следующего ответа со старым кадром на экране.
pub struct UiDesignerBakeRequest {
    pub frame: Box<graphon_ui::RenderFrame>,
    /// Используемый кусок текстуры, px (видимый прямоугольник в зуме).
    pub size: [u32; 2],
    /// Вид: [zoom, offset_x, offset_y] (out_px = design_px * zoom + offset).
    pub view: [f32; 4],
    pub respond: std::sync::mpsc::Sender<(egui::TextureId, [u32; 2])>,
}

/// Запрос бейка reflection-пробы (этап В плана «отражения объектами
/// сцены»): ближайший кадр захватит слот `slot` куб-кэша (форс вместо
/// rolling), после submit пиксели слоя (6 граней × 8 мипов RGBA16F,
/// layout тела .gecube) уйдут в `respond`. Не более одного на кадр;
/// при слиянии очереди живой запрос не затирается пустым (как ui_designer).
pub struct ProbeBakeRequest {
    /// Слот куб-кэша = индекс пробы в снапшоте кадра (reflection_probes).
    pub slot: usize,
    pub respond: std::sync::mpsc::Sender<Result<Vec<u8>, String>>,
}

/// Задание рендер-потоку.
pub enum Job {
    /// Кадр: owned-снапшот (extract уже сделан на главном потоке); `photo` —
    /// сохранить кадр в PNG (фототест теней, клавиши P/T); `ui` — готовые
    /// примитивы панели редактора (этап 2), рисуются поверх сцены;
    /// `previews` — запросы 3D-превью мешей (id, имя) для Content Browser
    /// (этап 9c); `sg_previews` — превью материал-шаров (SG7d). И те и
    /// другие обрабатываются ≤2 за кадр.
    Frame {
        snapshot: Box<RenderSnapshot>,
        /// Stage 11 cloth inputs captured after main-thread Play/animation.
        cloth: Vec<crate::deformable_runtime::ClothPlayFrame>,
        soft_body: Vec<crate::deformable_runtime::SoftBodyPlayFrame>,
        rods: Vec<crate::deformable_runtime::RodPlayFrame>,
        /// Замеры фаз главного потока для FrameReport.
        update_ms: f32,
        extract_ms: f32,
        photo: Option<std::path::PathBuf>,
        ui: Option<UiFrame>,
        previews: Vec<(u32, String)>,
        sg_previews: Vec<SgPreviewRequest>,
        sg_compute_previews: Vec<SgComputePreviewRequest>,
        ui_designer: Option<UiDesignerBakeRequest>,
        /// One-shot capture of the exact selected sky for a diffuse probe bake.
        apv_sky: Option<crate::probes::bake::ProbeSkyReply>,
        probe_bake: Option<ProbeBakeRequest>,
    },
    /// Окно изменило размер.
    Resize(u32, u32),
    /// Настройки вывода: режим vsync, глубина цвета и лимитер FPS. Свойство
    /// свопчейна рендер-потока — летит отдельным заданием (не в снапшоте
    /// кадра), смена применяется через [`Gfx::set_vsync`] /
    /// [`Gfx::set_output_depth`].
    RenderSettings {
        vsync: VSync,
        output_depth: OutputDepth,
        max_fps: f32,
    },
    /// Завершение.
    Exit,
}

/// Ручка рендер-потока. Drop отправителя останавливает поток.
pub struct RenderThread {
    pub(crate) noise_gpu: crate::blue_noise::gpu::EditorGpu,
    tx: Option<std::sync::mpsc::Sender<Job>>,
    pub(crate) navigation_tx: std::sync::mpsc::SyncSender<crate::navigation_candidates::Request>,
    simulation_tx: std::sync::mpsc::SyncSender<crate::simulation_gpu::SpatialBatch>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl RenderThread {
    pub fn spawn(
        surface: wgpu::Surface<'static>,
        instance: wgpu::Instance,
        window: Arc<Window>,
        initial: (u32, u32),
        render_scale: f32,
        previews: PreviewStore,
        report_slot: graphon_render::ReportSlot,
        occlusion_slot: graphon_render::render_graph::OcclusionSlot,
        rt_preview: std::sync::Arc<crate::rt_preview::RtPreview>,
        on_first_present: Option<Box<dyn FnOnce(crate::startup_scene::FirstFrameOutcome) + Send>>,
    ) -> Self {
        let (tx, rx) = std::sync::mpsc::channel::<Job>();
        let (navigation_tx, navigation_rx) = std::sync::mpsc::sync_channel(1);
        let (simulation_tx, simulation_rx) = std::sync::mpsc::sync_channel(1);
        let noise_gpu: crate::blue_noise::gpu::EditorGpu = Default::default();
        let worker_gpu = noise_gpu.clone();
        let handle = std::thread::Builder::new()
            .name("graphon-render".into())
            .spawn(move || {
                run(
                    rx,
                    simulation_rx,
                    navigation_rx,
                    worker_gpu,
                    surface,
                    instance,
                    window,
                    initial,
                    render_scale,
                    previews,
                    report_slot,
                    occlusion_slot,
                    rt_preview,
                    crate::startup_scene::FirstFrameSignal::new(on_first_present),
                )
            })
            .expect("не удалось запустить рендер-поток");
        Self {
            noise_gpu,
            tx: Some(tx),
            simulation_tx,
            navigation_tx,
            handle: Some(handle),
        }
    }

    pub fn try_simulation_batch(
        &self,
        job: crate::simulation_gpu::SpatialBatch,
    ) -> Result<(), crate::simulation_gpu::SpatialBatch> {
        self.simulation_tx.try_send(job).map_err(|e| match e {
            std::sync::mpsc::TrySendError::Full(job)
            | std::sync::mpsc::TrySendError::Disconnected(job) => job,
        })
    }

    pub fn send(&self, job: Job) {
        if let Some(tx) = &self.tx {
            if let Err(job) = tx.send(job) {
                // Рендер-поток умер: задание уйдёт вместе с каналом — гасим
                // дельты UI, иначе epaint паникует на Drop.
                if let Job::Frame {
                    ui: Some(mut ui), ..
                } = job.0
                {
                    ui.textures_delta.clear();
                }
            }
        }
    }
}

impl Drop for RenderThread {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(Job::Exit);
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Задание в разобранном виде: снапшот opaque (`S`), чтобы слияние очереди
/// было тестируемым без GPU-типов.
enum Pending<S> {
    Resize(u32, u32),
    RenderSettings {
        vsync: VSync,
        output_depth: OutputDepth,
        max_fps: f32,
    },
    Frame {
        snapshot: S,
        cloth: Vec<crate::deformable_runtime::ClothPlayFrame>,
        soft_body: Vec<crate::deformable_runtime::SoftBodyPlayFrame>,
        rods: Vec<crate::deformable_runtime::RodPlayFrame>,
        update_ms: f32,
        extract_ms: f32,
        photo: Option<std::path::PathBuf>,
        ui: Option<UiFrame>,
        previews: Vec<(u32, String)>,
        sg_previews: Vec<SgPreviewRequest>,
        sg_compute_previews: Vec<SgComputePreviewRequest>,
        ui_designer: Option<UiDesignerBakeRequest>,
        apv_sky: Option<crate::probes::bake::ProbeSkyReply>,
        probe_bake: Option<ProbeBakeRequest>,
    },
    Exit,
}

fn pending(job: Job) -> Pending<Box<RenderSnapshot>> {
    match job {
        Job::Resize(w, h) => Pending::Resize(w, h),
        Job::RenderSettings {
            vsync,
            output_depth,
            max_fps,
        } => Pending::RenderSettings {
            vsync,
            output_depth,
            max_fps,
        },
        Job::Exit => Pending::Exit,
        Job::Frame {
            snapshot,
            cloth,
            soft_body,
            rods,
            update_ms,
            extract_ms,
            photo,
            ui,
            previews,
            sg_previews,
            sg_compute_previews,
            ui_designer,
            apv_sky,
            probe_bake,
        } => Pending::Frame {
            snapshot,
            cloth,
            soft_body,
            rods,
            update_ms,
            extract_ms,
            photo,
            ui,
            previews,
            sg_previews,
            sg_compute_previews,
            ui_designer,
            apv_sky,
            probe_bake,
        },
    }
}

/// Кадр в разобранном виде (поля [`Job::Frame`]).
struct FrameJob<S> {
    snapshot: S,
    cloth: Vec<crate::deformable_runtime::ClothPlayFrame>,
    soft_body: Vec<crate::deformable_runtime::SoftBodyPlayFrame>,
    rods: Vec<crate::deformable_runtime::RodPlayFrame>,
    update_ms: f32,
    extract_ms: f32,
    photo: Option<std::path::PathBuf>,
    ui: Option<UiFrame>,
    previews: Vec<(u32, String)>,
    sg_previews: Vec<SgPreviewRequest>,
    sg_compute_previews: Vec<SgComputePreviewRequest>,
    ui_designer: Option<UiDesignerBakeRequest>,
    apv_sky: Option<crate::probes::bake::ProbeSkyReply>,
    probe_bake: Option<ProbeBakeRequest>,
}

/// Итог слияния очереди за одно пробуждение рендер-потока.
struct Batch<S> {
    resize: Option<(u32, u32)>,
    render_settings: Option<(VSync, OutputDepth, f32)>,
    frame: Option<FrameJob<S>>,
    exit: bool,
}

/// Новых превью каждого типа (mesh/SG-материал/compute) за кадр.
const PREVIEWS_PER_FRAME: usize = 2;
/// Потолок одновременных readback одного типа: пока слот N дочитывается,
/// следующий кадр ставит копию в другой — длинного простоя нет, а очередь
/// GPU-работы не растёт.
const PREVIEW_INFLIGHT_MAX: usize = 2;

/// Decodes the camera parameters from a distinct request key.
/// Fixed thumbnails keep their original keys and rendering path.
fn parse_orbit_preview_key(key: &str) -> Option<(f32, f32, f32)> {
    let source = key.strip_prefix("orbit:")?;
    let mut fields = source.splitn(4, ':');
    let yaw: f32 = fields.next()?.parse().ok()?;
    let pitch: f32 = fields.next()?.parse().ok()?;
    let distance: f32 = fields.next()?.parse().ok()?;
    let tail = fields.next()?;
    // A generation names the source version and separates old readbacks.
    // The render thread only needs the camera; preserve legacy file keys.
    let base_key = if let Some(versioned) = tail.strip_prefix('g') {
        let (version, file) = versioned.split_once(':')?;
        version.parse::<u64>().ok()?;
        file
    } else {
        tail
    };
    if !base_key.starts_with("file:") || ![yaw, pitch, distance].into_iter().all(f32::is_finite) {
        return None;
    }
    Some((yaw, pitch.clamp(-1.35, 1.35), distance.clamp(1.7, 8.0)))
}

/// Carry-over очередь запросов превью. `VecDeque`, а не `Vec`: прежний
/// обход `iter().take(2)` терял третью и далее цель SG/compute до прихода
/// следующего кадра, а при непрерывном потоке запросов — навсегда.
/// Голова снимается не больше [`PREVIEWS_PER_FRAME`] за кадр, остаток ждёт
/// следующего. Ключ — имя меша / «sgpreview:{uid}»: повтор того же ключа
/// не дублируется.
struct PreviewQueue<T> {
    pending: std::collections::VecDeque<(String, T)>,
}

impl<T> PreviewQueue<T> {
    fn new() -> Self {
        Self {
            pending: std::collections::VecDeque::new(),
        }
    }

    /// Кладёт запрос в хвост, если ключа нет ни в очереди, ни в `taken`
    /// (готов в PreviewStore или уже в полёте).
    fn push(&mut self, key: String, req: T, taken: impl Fn(&str) -> bool) {
        if self.pending.iter().any(|(k, _)| *k == key) || taken(&key) {
            return;
        }
        self.pending.push_back((key, req));
    }

    fn pop(&mut self) -> Option<(String, T)> {
        self.pending.pop_front()
    }

    #[cfg(test)]
    fn pending_len(&self) -> usize {
        self.pending.len()
    }
}

/// Очередь + in-flight readback одного типа превью.
struct PreviewState<T> {
    queue: PreviewQueue<T>,
    inflight: Vec<(String, graphon_render::preview::PreviewReadback)>,
}

impl<T> PreviewState<T> {
    fn new() -> Self {
        Self {
            queue: PreviewQueue::new(),
            inflight: Vec::new(),
        }
    }
}

/// Only one mesh inspector is active. Drop old ready/pending orbit keys on a
/// camera or generation change, never normal thumbnail keys. In-flight GPU
/// work cannot be cancelled; filter it by the newest request before publishing.
#[derive(Default)]
struct CurrentOrbit(Option<String>);

impl CurrentOrbit {
    fn accepts(&self, key: &str) -> bool {
        !key.starts_with("orbit:") || self.0.as_deref() == Some(key)
    }

    fn observe<T>(
        &mut self,
        requests: &[(u32, String)],
        queue: &mut PreviewQueue<T>,
        store: &PreviewStore,
    ) {
        let Some((_, newest)) = requests
            .iter()
            .rev()
            .find(|(_, key)| key.starts_with("orbit:"))
        else {
            return;
        };
        if self.0.as_ref() == Some(newest) {
            return;
        }
        if let Some(old) = self.0.replace(newest.clone()) {
            crate::content_browser::previews_lock(store).remove(&old);
        }
        queue.pending.retain(|(key, _)| self.accepts(key));
    }
}

/// Ключ уже готов в PreviewStore.
fn preview_ready(store: &PreviewStore, key: &str) -> bool {
    crate::content_browser::previews_lock(store).contains_key(key)
}

/// Подбор готовых readback одного типа (колбэки map_async подняты одним
/// `device.poll(Poll)` вызывающего). Успех публикуется в PreviewStore,
/// ошибка map — слот очищается: зависания и вечно занятого слота нет.
fn collect_previews(
    inflight: &mut Vec<(String, graphon_render::preview::PreviewReadback)>,
    store: &PreviewStore,
    accept: impl Fn(&str) -> bool,
) {
    let mut i = 0;
    while i < inflight.len() {
        match inflight[i].1.try_take() {
            None => i += 1,
            Some(Ok(rgba)) => {
                let (key, readback) = inflight.swap_remove(i);
                if !accept(&key) {
                    continue;
                }
                let [w, h] = readback.size();
                let image =
                    egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
                crate::content_browser::previews_lock(store).insert(key, image);
            }
            Some(Err(reason)) => {
                let (key, _) = inflight.swap_remove(i);
                log::warn!("превью «{key}»: {reason}");
            }
        }
    }
}

/// Ставит до [`PREVIEWS_PER_FRAME`] новых превью, пока in-flight не упёрся
/// в [`PREVIEW_INFLIGHT_MAX`]. `start` = None — запрос отброшен (ошибка
/// рендера/невалидный id); повтор придёт с новым ключом.
fn start_previews<T>(
    queue: &mut PreviewQueue<T>,
    inflight: &mut Vec<(String, graphon_render::preview::PreviewReadback)>,
    mut start: impl FnMut(&T) -> Option<graphon_render::preview::PreviewReadback>,
) {
    let mut started = 0;
    while started < PREVIEWS_PER_FRAME && inflight.len() < PREVIEW_INFLIGHT_MAX {
        let Some((key, req)) = queue.pop() else { break };
        if let Some(readback) = start(&req) {
            inflight.push((key, readback));
            started += 1;
        }
    }
}

/// Схлопывает накопившиеся задания: ресайзы — в последний (промежуточные
/// configure'ы при драге незачем), кадры — в самый свежий (устаревший
/// снапшот кодировать незачем). Редкие запросы не теряются: фото
/// объединяется, превью копятся с дедупом. `Exit` прерывает разбор — всё
/// после него игнорируется.
fn coalesce<S>(first: Pending<S>, rest: impl IntoIterator<Item = Pending<S>>) -> Batch<S> {
    let mut batch = Batch {
        resize: None,
        render_settings: None,
        frame: None,
        exit: false,
    };
    for job in std::iter::once(first).chain(rest.into_iter()) {
        match job {
            Pending::Resize(w, h) => batch.resize = Some((w, h)),
            Pending::RenderSettings {
                vsync,
                output_depth,
                max_fps,
            } => {
                batch.render_settings = Some((vsync, output_depth, max_fps));
            }
            Pending::Exit => {
                batch.exit = true;
                break;
            }
            Pending::Frame {
                snapshot,
                cloth,
                soft_body,
                rods,
                update_ms,
                extract_ms,
                photo,
                ui,
                previews,
                sg_previews,
                sg_compute_previews,
                ui_designer,
                apv_sky,
                probe_bake,
            } => {
                let exact_bake_frame = apv_sky.is_some();
                batch.frame = Some(match batch.frame.take() {
                    None => FrameJob {
                        snapshot,
                        cloth,
                        soft_body,
                        rods,
                        update_ms,
                        extract_ms,
                        photo,
                        ui,
                        previews,
                        sg_previews,
                        sg_compute_previews,
                        ui_designer,
                        apv_sky,
                        probe_bake,
                    },
                    Some(mut prev) => {
                        prev.snapshot = snapshot;
                        prev.apv_sky = apv_sky;
                        prev.cloth = cloth;
                        prev.soft_body = soft_body;
                        prev.rods = rods;
                        prev.update_ms = update_ms;
                        prev.extract_ms = extract_ms;
                        prev.photo = prev.photo.or(photo);
                        // Бейк дизайнера — от свежего кадра; пустой запрос
                        // (панель не просила) не затирает живой.
                        if ui_designer.is_some() {
                            prev.ui_designer = ui_designer;
                        }
                        // Бейк пробы — та же дисциплина (редкий запрос).
                        if probe_bake.is_some() {
                            prev.probe_bake = probe_bake;
                        }
                        for req in previews {
                            if req.1.starts_with("orbit:") {
                                prev.previews.retain(|(_, key)| !key.starts_with("orbit:"));
                            }
                            if !prev.previews.contains(&req) {
                                prev.previews.push(req);
                            }
                        }
                        for req in sg_previews {
                            if !prev.sg_previews.iter().any(|r| r.key == req.key) {
                                prev.sg_previews.push(req);
                            }
                        }
                        for req in sg_compute_previews {
                            if !prev.sg_compute_previews.iter().any(|r| r.key == req.key) {
                                prev.sg_compute_previews.push(req);
                            }
                        }
                        // Примитивы и масштаб — от свежего кадра; дельты
                        // текстур копятся: свежие примитивы могут ссылаться
                        // на текстуры промежуточных кадров, а epaint
                        // паникует на Drop с необработанными дельтами
                        // (панику рендер-потока при ресайзе окна ловили).
                        match (prev.ui.as_mut(), ui) {
                            (Some(old), Some(new)) => {
                                old.textures_delta.append(new.textures_delta);
                                old.primitives = new.primitives;
                                old.build_id = new.build_id;
                                old.pixels_per_point = new.pixels_per_point;
                            }
                            // Панель скрыта: примитивы гасим, но дельты
                            // остаются — paint_ui применяет их даже при
                            // пустых примитивах (free освобождает GPU-
                            // текстуры).
                            (Some(old), None) => {
                                old.primitives.clear();
                                old.build_id = None;
                            }
                            (None, Some(new)) => prev.ui = Some(new),
                            (None, None) => {}
                        }
                        prev
                    }
                });
                // A manual APV bake captures the lights/geometry on this UI
                // frame. Stop draining here so its sky matches exactly. Jobs
                // after this one are still in the channel for the next tick.
                if exact_bake_frame {
                    break;
                }
            }
        }
    }
    batch
}

/// Свопчейн → текущий размер окна (нулевые размеры — свёрнутое окно —
/// игнорируются внутри [`Gfx::resize`]).
fn sync_size(gfx: &mut Gfx, window: &Window) {
    let size = window.inner_size();
    gfx.resize(size.width, size.height);
}

/// Пауза ожидания задания, после которой цикл «present → redraw → frame»
/// считается оборванным (см. `run`).
const REDRAW_WATCHDOG: Duration = Duration::from_millis(100);
/// Пауза между перезаказами redraw по вотчдогу. Затык конвейера длиннее
/// вотчдога иначе давал бы по лишнему redraw на каждые 100 мс ожидания —
/// главный поток выгребал бы их пачкой за ~2 мс, и темп кадров дёргался
/// (снимок profiler_history.csv: dt 2.4–3.3 мс × 3 раз в секунду).
const WATCHDOG_RETRY: Duration = Duration::from_millis(500);

/// timeBeginPeriod(1) на время жизни рендер-потока. Без этого Sleep на
/// Windows даёт шаг ~15.6 мс: пейсер «½ частоты» (33 мс на 60 Гц) и лимитер
/// FPS промахивались бы мимо слота — кадры дёргались. Обратное действие —
/// в Drop; возвращённый код запоминаем, чтобы не занижать счётчик периодов.
#[cfg(windows)]
struct TimerResolution(u32);

#[cfg(windows)]
impl TimerResolution {
    fn raise() -> Self {
        TimerResolution(unsafe { windows_sys::Win32::Media::timeBeginPeriod(1) })
    }
}

#[cfg(windows)]
impl Drop for TimerResolution {
    fn drop(&mut self) {
        if self.0 == 0 {
            unsafe { windows_sys::Win32::Media::timeEndPeriod(1) };
        }
    }
}

/// Подъём приоритета рендер-потока (Windows): ABOVE_NORMAL — конкурент за
/// ядро с нормальным приоритетом (браузер с видео даже на паузе — снимки
/// 11-14/15: prep 9→29 мс, спайки dt до 100) перестаёт отъедать слоты
/// планировщика у кодирования кадра. GRAPHON_THREAD_PRIO=0 — выключить
/// (A/B), =2 — HIGHEST. Псевдохэндло GetCurrentThread достаточно: валиден
/// в вызывающем потоке, вызов — из тела рендер-потока.
fn boost_thread_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
            THREAD_PRIORITY_HIGHEST,
        };
        let level = match RuntimeKey::ThreadPriority.text().as_ref() {
            "0" => return,
            "2" => THREAD_PRIORITY_HIGHEST,
            _ => THREAD_PRIORITY_ABOVE_NORMAL,
        };
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), level) };
        if ok == 0 {
            log::warn!("приоритет рендер-потока не поднят (SetThreadPriority)");
        }
    }
}

/// Пин рендер-потока к ядрам (Windows), opt-in: GRAPHON_THREAD_AFFINITY —
/// список индексов и диапазонов через запятую («0-3,8»). По умолчанию выкл:
/// планировщик сам разъезжает нити по ядрам, а пин хрупок на гибридных CPU
/// (P/E-ядра) — включать осознанно при разборе чужих нагрузок. Маска больше
/// 64 ядер (второй процессорной группы) не выражается — см.
/// [`parse_affinity`]. Псевдохэндло GetCurrentThread достаточно, как в
/// [`boost_thread_priority`].
fn pin_thread_affinity() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
        let Some(mask) = parse_affinity(&RuntimeKey::ThreadAffinity.text()) else {
            return;
        };
        let prev = unsafe { SetThreadAffinityMask(GetCurrentThread(), mask as usize) };
        if prev == 0 {
            log::warn!("аффинити рендер-потока не применена (SetThreadAffinityMask)");
        } else {
            log::info!("аффинити рендер-потока: ядра {}", cores_str(mask));
        }
    }
}

/// Разбор спецификации ядер «0-3,8» (индексы и диапазоны, включительно) в
/// маску. Границы и пустые куски — ошибка: опечатка не должна тихо пинить
/// не к тем ядрам.
fn parse_affinity(spec: &str) -> Option<u64> {
    graphon_runtime_config::parse_affinity(spec)
}

/// Маска → «0-3, 8» (для лога).
#[cfg(windows)]
fn cores_str(mask: u64) -> String {
    let mut runs: Vec<(u32, u32)> = Vec::new();
    for i in 0..64u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.1 + 1 == i => run.1 = i,
            _ => runs.push((i, i)),
        }
    }
    runs.iter()
        .map(|(a, b)| {
            if a == b {
                a.to_string()
            } else {
                format!("{a}-{b}")
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Не-Windows: сон и так миллисекундный, заглушка сохраняет сигнатуру.
#[cfg(not(windows))]
struct TimerResolution;

#[cfg(not(windows))]
impl TimerResolution {
    fn raise() -> Self {
        TimerResolution
    }
}

/// Темп вывода рендер-потока: режим vsync (свойство свопчейна, живёт в
/// [`Gfx`]) плюс ограничения сверху — пейсер «каждый второй vblank» и
/// пользовательский лимитер FPS.
struct OutputPacing {
    vsync: VSync,
    max_fps: f32,
    /// Момент последнего present'а (после блокировки Fifo — граница vblank).
    last_present: Option<Instant>,
    /// Конец последней паузы — якорь замера задержки конвейера (отсюда до
    /// present следующего кадра: redraw → extract → encode → превью).
    wait_end: Option<Instant>,
    /// EMA той задержки, мс. Слот целим раньше на неё: пауза «до слота»
    /// без компенсации давала бы период «интервал + задержка» — фаза
    /// present'ов уползала бы с сетки vblank, кадры дёргали.
    pipeline_ms: f32,
}

impl OutputPacing {
    fn new() -> Self {
        Self {
            vsync: VSync::default(),
            max_fps: 0.0,
            last_present: None,
            wait_end: None,
            pipeline_ms: 5.0,
        }
    }

    /// Пометка момента present'а: якорь следующего слота плюс замер
    /// задержки конвейера с прошлого конца паузы (EMA).
    fn on_present(&mut self) -> Option<f32> {
        let now = Instant::now();
        let interval = self
            .last_present
            .map(|last| (now - last).as_secs_f32() * 1e3);
        if let Some(wait_end) = self.wait_end {
            let ms = (now - wait_end).as_secs_f32() * 1e3;
            self.pipeline_ms = (0.9 * self.pipeline_ms + 0.1 * ms).clamp(0.0, 50.0);
        }
        self.last_present = Some(now);
        interval
    }

    /// Целевой темп, кадров/с: действуют оба ограничения, берётся более
    /// строгий; None — темп не ограничиваем (Fifo сам держит vblank).
    fn target_fps(&self, window: &Window) -> Option<f32> {
        let cap = (self.max_fps > 0.0).then_some(self.max_fps);
        let half = (self.vsync == VSync::HalfVBlank).then(|| {
            // Частота монитора может быть неизвестна winit (None/0) или
            // брехливой (RDP/виртуальные дисплеи рапортуют 1 Гц) — фолбэк
            // 60 Гц. Пересчитывается каждый кадр: окно переезжает между
            // мониторами с разной частотой без смены режима.
            let hz = window
                .current_monitor()
                .and_then(|m| m.refresh_rate_millihertz())
                .filter(|&hz| hz >= 15_000)
                .unwrap_or(60_000);
            hz as f32 / 2000.0
        });
        match (cap, half) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    /// Пауза после present'а до целевого слота. Слот целим на измеренную
    /// задержку конвейера + 2 мс раньше: рано — Fifo-present блокируется
    /// до vblank слота (бесплатно), поздно — кадр уезжает на следующий
    /// vblank и период дёргается. Уходит в сон на остаток интервала (шаг
    /// таймера поднят в [`TimerResolution`]).
    fn wait(&mut self, window: &Window) {
        let (Some(target), Some(last)) = (self.target_fps(window), self.last_present) else {
            return;
        };
        let interval = Duration::from_secs_f32(1.0 / target);
        let early = interval
            .saturating_sub(Duration::from_secs_f32(self.pipeline_ms * 1e-3))
            .saturating_sub(Duration::from_millis(2));
        let rest = early.checked_sub(last.elapsed());
        if let Some(rest) = rest.filter(|r| !r.is_zero()) {
            std::thread::sleep(rest);
        }
        self.wait_end = Some(Instant::now());
    }
}

fn run(
    rx: std::sync::mpsc::Receiver<Job>,
    simulation_rx: std::sync::mpsc::Receiver<crate::simulation_gpu::SpatialBatch>,
    navigation_rx: std::sync::mpsc::Receiver<crate::navigation_candidates::Request>,
    noise_gpu: crate::blue_noise::gpu::EditorGpu,
    surface: wgpu::Surface<'static>,
    instance: wgpu::Instance,
    window: Arc<Window>,
    initial: (u32, u32),
    render_scale: f32,
    previews: PreviewStore,
    report_slot: graphon_render::ReportSlot,
    occlusion_slot: graphon_render::render_graph::OcclusionSlot,
    rt_preview: std::sync::Arc<crate::rt_preview::RtPreview>,
    mut on_first_present: crate::startup_scene::FirstFrameSignal,
) {
    // Surface создан на главном потоке; адаптер/устройство — уже здесь.
    let _timer_resolution = TimerResolution::raise();
    boost_thread_priority();
    pin_thread_affinity();
    // Драйвер NVIDIA под редакторской нагрузкой (30-40% утилизации) не
    // поднимает частоты и застревает в P5 — кадр раздувается втрое-вчетверо.
    // Профиль DRS «максимальная производительность» для своего exe пишется
    // один раз на запуск (эффект — со следующего запуска процесса).
    #[cfg(windows)]
    crate::nvapi_perf::prefer_maximum_performance();
    let mut gfx = Gfx::new(
        instance,
        surface,
        initial.0,
        initial.1,
        OutputDepth::default(),
    );
    // HDR-цепочка сцены (light buffer/TAA/пост/bloom): формат выбрал адаптер
    // (R11G11B10 при поддержке blend, иначе RGBA16F). Фиксируем до первого
    // Renderer::new — таргеты и пайплайны читают его при создании.
    let _ = noise_gpu.set((gfx.device.clone(), gfx.queue.clone()));
    graphon_render::passes::gbuffer::init_light_buffer_format(gfx.light_buffer_format);
    log::info!(
        "вывод: свопчейн {:?}, HDR-цепочка {:?}",
        gfx.surface_format(),
        gfx.light_buffer_format
    );
    // Track graphics-tail completions only while GPU profiling is enabled.
    // Bounded queue; never wait for callbacks or submit extra GPU commands.
    let mut queue_markers: std::collections::VecDeque<(
        u64,
        Instant,
        std::sync::mpsc::Receiver<Instant>,
    )> = Default::default();
    let mut queue_completed_frame = 0u64;
    let mut queue_completion_latency = None;
    let mut pacing = OutputPacing::new();
    // Момент последнего перезаказа redraw по вотчдогу (rate-limit,
    // см. [`WATCHDOG_RETRY`]).
    let mut last_watchdog_redraw: Option<Instant> = None;
    let mut renderer = Renderer::new(&gfx.device, gfx.surface_format(), initial, render_scale);
    renderer.prewarm_requested_ray_pipelines(&gfx.device);
    let mut cloth_runtime = crate::deformable_runtime::ClothGpuRuntime::default();
    let mut soft_body_runtime = crate::deformable_runtime::SoftBodyGpuRuntime::default();
    let mut rod_runtime = crate::deformable_runtime::RodGpuRuntime::default();
    let mut interobject =
        match crate::deformable_interobject::InterObjectGpuContacts::new(&gfx.device) {
            Ok(scene) => Some(scene),
            Err(error) => {
                log::error!("Stage 17 GPU deformable inter-object initialization: {error}");
                None
            }
        };
    // Отчёт кадра (RG-a): цикл забирает его из рендерера после render(),
    // дозаписывает кадровые тайминги (submit/present/pacing) и публикует
    // в ячейку целиком: UI не видит полупустой отчёт (гонка чтения между
    // render и present давала призраков с encode/submit = 0).
    // Оверлей панели редактора (этап 2): low-level рендерер egui-wgpu.
    // Формат — ВСЕГДА Bgra8UnormSrgb: egui-wgpu поддерживает только sRGB8
    // таргеты (паника на прочих), а свопчейн теперь может быть 10-битным
    // Rgb10a2Unorm. egui рисует в отдельную overlay-текстуру (полного
    // размера), финальный блит сцены блендит её поверх кадра (output_final).
    let mut egui_renderer = egui_wgpu::Renderer::new(
        &gfx.device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        egui_wgpu::RendererOptions::default(),
    );
    // GPU-бейк канваса дизайнера .gui (волна 4.13): Rgba8Unorm-текстура,
    // регистрируется в egui_renderer как нативная (TextureId отдаётся
    // панели через ответ запроса).
    let mut ui_designer = graphon_render::ui_designer::UiDesignerBaker::new(&gfx.device);
    let mut ui_designer_tex: Option<egui::TextureId> = None;
    // Превью Content Browser: carry-over очереди + неблокирующий readback.
    // Запросы, не влезшие в кадр, ждут следующего (хвост SG/compute не
    // теряется), готовые map-результаты подбираются через try_recv.
    let mut mesh_previews = PreviewState::<(u32, String)>::new();
    let mut current_orbit = CurrentOrbit::default();
    let mut sg_previews = PreviewState::<SgPreviewRequest>::new();
    let mut sg_compute_previews = PreviewState::<SgComputePreviewRequest>::new();
    let mut pending_photos = Vec::new();
    let mut deferred_photos = std::collections::VecDeque::new();
    let mut png_writer = crate::photo::PngWriter::new();

    log::info!(
        "рендер-поток: GPU {} ({:?}), backend {:?}",
        gfx.adapter_info.name,
        gfx.adapter_info.device_type,
        gfx.adapter_info.backend
    );
    if let Some(_compute) = gfx.compute_queue.as_ref() {
        log::info!("async compute: выделенная compute-очередь включена (opt-in)");
    } else if gfx.async_compute_unavailable {
        log::warn!("GRAPHON_ASYNC_COMPUTE=1: адаптер не дал выделенную compute-семью — sync-путь");
    }

    let mut fps = (Instant::now(), 0u64);
    let (mut encode_ms, mut encode_n) = (0.0f32, 0u64);
    // Окклюзионный куллинг: readback статистики раз в секунду (синхронный,
    // дёшев только на редкой частоте).
    let mut occl_log = Instant::now();
    // Первый кадр: GPU готов — будим главный цикл. Дальше кадры гоняются
    // по кругу «present → request_redraw → extract → Frame», темп задаёт
    // рендер-поток (vsync), а главный поток не успевает за очередью.
    window.request_redraw();
    // Separate bounded work channel; frame coalescing cannot discard a batch.
    let mut navigation_gpu = crate::navigation_candidates::RenderCandidates::default();
    let mut simulation_gpu: Option<crate::simulation_gpu::SpatialGpuExecutor> = None;
    loop {
        navigation_gpu.pump(&gfx.device, &gfx.queue, &navigation_rx);
        if let Some(executor) = simulation_gpu.as_mut() {
            if executor.busy() {
                let _ = gfx.device.poll(wgpu::PollType::Poll);
            }
            executor.poll();
        }
        if simulation_gpu.as_ref().is_none_or(|e| !e.busy()) {
            if let Ok(job) = simulation_rx.try_recv() {
                simulation_gpu
                    .get_or_insert_with(|| {
                        crate::simulation_gpu::SpatialGpuExecutor::new(&gfx.device)
                    })
                    .submit(&gfx.device, &gfx.queue, job);
            }
        }
        // Ждём с таймаутом, а не вечно: request_redraw может быть молча
        // проглочен обработчиком WM_PAINT в winit (флаг перезаписывается на
        // входе, висящий internal-paint поглощает DefWindowProcW). Один
        // потерянный запрос рвал цепочку кадров насмерть — на драге окна её
        // реанимировал поток WM_SIZE, а на maximize событие одно, и окно
        // замирало до следующего ресайза. Таймаут перезаказывает redraw;
        // при живом цикле он не срабатывает — кадр приходит за один vsync.
        let first = match rx.recv_timeout(REDRAW_WATCHDOG) {
            Ok(job) => job,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                // Цепочка кадров оборвалась (погибший request_redraw или
                // затык конвейера) — перезаказываем redraw, но не чаще
                // WATCHDOG_RETRY: длинный затык иначе плодит по запросу
                // на каждый таймаут, а главный поток выгребает их пачкой
                // (рывок темпа вместо одного позднего кадра). У свёрнутого
                // окна кадров и не должно быть: молчим, оживит WM_SIZE при
                // восстановлении окна.
                let due = last_watchdog_redraw.is_none_or(|t| t.elapsed() >= WATCHDOG_RETRY);
                if due && window.is_minimized() != Some(true) {
                    log::warn!(
                        "watchdog: кадр не пришёл за {REDRAW_WATCHDOG:?} — перезаказ redraw"
                    );
                    last_watchdog_redraw = Some(Instant::now());
                    window.request_redraw();
                }
                continue;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break, // отправитель умер
        };
        // Дренируем накопившееся без блокировки: при драге окна в канале
        // копятся ресайзы и устаревшие кадры — достаточно самого свежего.
        let batch = coalesce(
            pending(first),
            std::iter::from_fn(|| rx.try_recv().ok().map(pending)),
        );
        if batch.exit {
            // Уходящие кадры (слитый в батче и хвост очереди) умрут вместе
            // с каналом: гасим дельты UI, иначе epaint паникует на Drop
            // при завершении.
            if let Some(FrameJob {
                ui: Some(mut ui), ..
            }) = batch.frame
            {
                ui.textures_delta.clear();
            }
            for job in rx.try_iter() {
                if let Job::Frame {
                    ui: Some(mut ui), ..
                } = job
                {
                    ui.textures_delta.clear();
                }
            }
            break;
        }
        if let Some((w, h)) = batch.resize {
            gfx.resize(w, h);
        }
        if let Some((vsync, output_depth, max_fps)) = batch.render_settings {
            let mode = gfx.set_vsync(vsync);
            if vsync == VSync::Off && mode == wgpu::PresentMode::Fifo {
                log::info!("vsync «Выкл»: Immediate не поддержан, остаёмся на Fifo");
            }
            // Глубина цвета: смена формата свопчейна устаревает таргеты и
            // пост-пайплайны рендера (target_format проброшен в их создание) —
            // пересоздаём Renderer целиком (истории TAA/PT сбрасываются,
            // как при старте; переключение — редкое ручное действие).
            let prev_format = gfx.surface_format();
            let format = gfx.set_output_depth(output_depth);
            if output_depth == OutputDepth::TenBit && format != wgpu::TextureFormat::Rgb10a2Unorm {
                log::warn!(
                    "вывод «10 бит»: Rgb10a2Unorm не поддержан поверхностью, фолбэк на {format:?}"
                );
            }
            if format != prev_format {
                log::info!("формат свопчейна: {prev_format:?} → {format:?} — пересоздание рендера");
                renderer = Renderer::new(
                    &gfx.device,
                    format,
                    (gfx.config.width, gfx.config.height),
                    render_scale,
                );
                renderer.prewarm_requested_ray_pipelines(&gfx.device);
            }
            pacing.vsync = vsync;
            pacing.max_fps = max_fps;
        }
        let Some(mut frame_job) = batch.frame else {
            // Кадра нет (только ресайз): главный поток готовит следующий.
            window.request_redraw();
            continue;
        };

        // Свёрнутое окно: в GPU-путь не заходим. На иконном окне DXGI
        // перестаёт потреблять кадры свопчейна — acquire/present
        // блокируются, и восстановление окна их не отпускает: картинка
        // замирала до реального ресайза (баг «разворачивание из панели
        // задач»). Дельты UI всё равно доводим до GPU; кадр пропущен,
        // redraw не заказываем — при восстановлении оживит WM_SIZE.
        if window.is_minimized() == Some(true) {
            if let Some(mut ui) = frame_job.ui.take() {
                paint_ui_deltas(&mut egui_renderer, &gfx, &mut ui);
            }
            continue;
        }

        // Окно могло измениться, пока кадр ехал по каналу: свопчейн
        // приводим к текущему размеру ДО acquire — презентуемый кадр всегда
        // совпадает с окном, DWM не растягивает устаревшую картинку.
        sync_size(&mut gfx, &window);
        // Acquire с повтором на месте: Outdated при драге — норма, круг
        // «рендер → главный → рендер» на каждый тик мыши незачем.
        let observe_queue = graphon_render::gpu_timer::gpu_timing_enabled();
        let mut queue_observation = graphon_render::render_graph::GpuQueueObservation::default();
        let mut poll_markers = |device: &wgpu::Device,
                                markers: &mut std::collections::VecDeque<(
            u64,
            Instant,
            std::sync::mpsc::Receiver<Instant>,
        )>| {
            let start = Instant::now();
            let _ = device.poll(wgpu::PollType::Poll);
            while let Some((frame, submitted, receiver)) = markers.front() {
                match receiver.try_recv() {
                    Ok(completed) => {
                        queue_completed_frame = *frame;
                        queue_completion_latency = Some(
                            completed
                                .saturating_duration_since(*submitted)
                                .as_secs_f32()
                                * 1e3,
                        );
                        markers.pop_front();
                    }
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        markers.pop_front();
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => break,
                }
            }
            start.elapsed().as_secs_f32() * 1e3
        };
        if observe_queue {
            queue_observation.poll_ms = poll_markers(&gfx.device, &mut queue_markers);
            queue_observation.pending_before = queue_markers.len() as u32;
            queue_observation.oldest_pending_ms =
                queue_markers.front().map_or(0.0, |(_, submitted, _)| {
                    submitted.elapsed().as_secs_f32() * 1e3
                });
            queue_observation.saturated = queue_markers.len() >= 64;
        } else {
            queue_markers.clear();
        }
        let acquire_start = Instant::now();
        let mut acquire_profile = graphon_gfx::AcquireProfile::default();
        let mut frame = None;
        for _ in 0..4 {
            match gfx.acquire_frame_profiled(&mut acquire_profile) {
                wgpu::CurrentSurfaceTexture::Success(f)
                | wgpu::CurrentSurfaceTexture::Suboptimal(f) => {
                    frame = Some(f);
                    break;
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    sync_size(&mut gfx, &window);
                    // sync_size переконфигурирует только при смене размера;
                    // после окклюзии (сворачивание) размер мог остаться тем
                    // же — конфигурируем принудительно.
                    gfx.reconfigure();
                }
                status => {
                    log::warn!("surface status: {status:?}");
                    // Пауза, чтобы вечный отказ surface не превратился
                    // в горячий цикл main ↔ render.
                    std::thread::sleep(Duration::from_millis(10));
                    // Окклюзия «отравляет» свопчейн: acquire вечно отдаёт
                    // Timeout, даже когда окно снова видно и размер не
                    // менялся. Лечится переконфигурацией; кадр будет
                    // повторен через request_redraw ниже.
                    gfx.reconfigure();
                    break;
                }
            }
        }
        let acquire_ms = acquire_start.elapsed().as_secs_f32() * 1e3;
        if observe_queue {
            queue_observation.poll_ms += poll_markers(&gfx.device, &mut queue_markers);
            queue_observation.pending_after = queue_markers.len() as u32;
            queue_observation.completed_frame = queue_completed_frame;
            queue_observation.completion_latency_ms = queue_completion_latency;
        } else {
            queue_completed_frame = 0;
            queue_completion_latency = None;
        }
        let Some(frame) = frame else {
            // Кадр не получен (например, серия Outdated на шторме
            // maximize/restore): сцену пропускаем, но дельты текстур UI
            // обязаны доехать до GPU — epaint паникует на Drop с
            // необработанными дельтами, а примитивы следующего кадра ссылаются
            // на эти текстуры. Гасим как в paint_ui, без отрисовки.
            if let Some(mut ui) = frame_job.ui.take() {
                paint_ui_deltas(&mut egui_renderer, &gfx, &mut ui);
            }
            window.request_redraw();
            continue;
        };
        let FrameJob {
            mut snapshot,
            cloth,
            soft_body,
            rods,
            update_ms,
            extract_ms,
            photo,
            ui,
            previews: requests,
            sg_previews: sg_requests,
            sg_compute_previews: sg_compute_requests,
            ui_designer: ui_designer_request,
            apv_sky,
            probe_bake,
        } = frame_job;
        // Unified scene-wide broadphase. GPU positions remain owned by each
        // fixed-step instance; the peer BVH is refitted once per owner solve.
        let broadphase_start = Instant::now();
        let active_ids: std::collections::BTreeSet<u64> = cloth
            .iter()
            .map(|f| f.object_id)
            .chain(soft_body.iter().map(|f| f.object_id))
            .chain(rods.iter().map(|f| f.object_id))
            .collect();
        let peer_meshes = cloth_runtime
            .peer_meshes()
            .into_iter()
            .chain(soft_body_runtime.peer_meshes())
            .chain(rod_runtime.peer_meshes())
            .filter(|mesh| active_ids.contains(&mesh.object_id))
            .collect::<Vec<_>>();
        if let Some(scene) = interobject.as_mut() {
            if let Err(error) = scene.prepare(&gfx.device, &gfx.queue, &peer_meshes) {
                log::error!("Stage 17 GPU deformable broadphase: {error}");
            }
        }
        let broadphase_ms = broadphase_start.elapsed().as_secs_f32() * 1e3;
        if let Err(error) = cloth_runtime.update_and_publish_with_peers(
            &gfx.device,
            &gfx.queue,
            &mut renderer,
            &mut snapshot,
            &cloth,
            interobject.as_ref(),
        ) {
            log::error!("Stage 11 cloth runtime: {error}");
        }
        if let Err(error) = soft_body_runtime.update_and_publish_with_peers(
            &gfx.device,
            &gfx.queue,
            &mut renderer,
            &mut snapshot,
            &soft_body,
            interobject.as_ref(),
        ) {
            log::error!("Stage 12 soft body runtime: {error}");
        }
        if let Err(error) = rod_runtime.update_and_publish_with_peers(
            &gfx.device,
            &gfx.queue,
            &mut renderer,
            &mut snapshot,
            &rods,
            interobject.as_ref(),
        ) {
            log::error!("Stage 13 rod/hair runtime: {error}");
        }

        // Бейк reflection-пробы (этап В): форс-слот до кодирования кадра
        // (prepare подхватит), ответ — после submit (service_probe_bake).
        if let Some(req) = probe_bake {
            renderer.request_probe_bake(req.slot, req.respond);
        }
        // Бейк канваса дизайнера ДО кодирования кадра: его submission
        // уходит раньше overlay-пасса egui, который эту текстуру сэмплит.
        if let Some(req) = ui_designer_request {
            if let Some((view, recreated)) =
                ui_designer.bake(&gfx.device, &gfx.queue, &req.frame, req.size, req.view)
            {
                let id = match ui_designer_tex {
                    None => {
                        let id = egui_renderer.register_native_texture(
                            &gfx.device,
                            view,
                            wgpu::FilterMode::Linear,
                        );
                        ui_designer_tex = Some(id);
                        id
                    }
                    Some(id) => {
                        if recreated {
                            egui_renderer.update_egui_texture_from_wgpu_texture(
                                &gfx.device,
                                view,
                                wgpu::FilterMode::Linear,
                                id,
                            );
                        }
                        id
                    }
                };
                // Отказ ответа (канал умер вместе с панелью) — не страшно.
                let _ = req.respond.send((id, ui_designer.capacity()));
            }
        }
        let target = frame.texture.create_view(&Default::default());

        let size = (gfx.config.width, gfx.config.height);
        // Оверлей панелей рисуем ДО кодирования сцены: финальный блит
        // (blit_to_swapchain) сэмплит overlay-текстуру и блендит поверх
        // кадра. Submission'ы одной очереди исполняются по порядку — overlay
        // к моменту блита готов. egui-таргет sRGB8 вне зависимости от
        // формата свопчейна (egui-wgpu паникует на не-sRGB8). Размер —
        // полный (оверлей вне зависимости от render scale).
        let editor_build_id = ui.as_ref().and_then(|frame| frame.build_id);
        if let Some(ui) = ui {
            let overlay = renderer.overlay_view(&gfx.device, size);
            paint_ui(&mut egui_renderer, &gfx, &overlay, size, ui);
        } else {
            // Кадр без UI (захваченная камера/плеер): оверлей чистим,
            // иначе прошлый UI остался бы поверх сцены.
            let overlay = renderer.overlay_view(&gfx.device, size);
            clear_overlay(&gfx, &overlay);
        }

        // Очередь фото ограничена отдельно от in-flight: переполнение не
        // выбрасывает снимок и не выключает editor overlay зря.
        if let Some(path) = photo {
            if deferred_photos.len() < 16 {
                deferred_photos.push_back(path);
            } else {
                log::warn!("фото отклонено: очередь запросов переполнена");
            }
        }
        let photo = if pending_photos.len() < PHOTO_INFLIGHT_MAX {
            deferred_photos.pop_front()
        } else {
            None
        };

        // Аспект извлечён на главном потоке от размера окна — он
        // масштаб-инвариантен (внутренние таргеты той же пропорции).
        let t0 = Instant::now();
        // Фото — кадр без бленда оверлея (frame.output.y): фототесты
        // получают чистую картинку без панелей. Показанный кадр в этот
        // раз пропускает UI на один кадр — незаметно (фото редки).
        let commands = if gfx.compute_queue.is_some() {
            // Native async compute (opt-in): split-энкод, ssao — в выделенной
            // compute-очереди. Гейты (debug/free_compute) откатывают кадр в
            // legacy одним submit внутри самого рендерера.
            renderer.render_batched_split_async(
                &gfx.device,
                &gfx.queue,
                &snapshot,
                &target,
                size,
                photo.is_some(),
                gfx.compute_queue.as_ref(),
            )
        } else {
            // Без флага/очереди — прежний one-queue render_batched и один submit.
            FrameCommands::legacy(renderer.render_batched(
                &gfx.device,
                &gfx.queue,
                &snapshot,
                &target,
                size,
                photo.is_some(),
            ))
        };
        let encode_frame_ms = t0.elapsed().as_secs_f32() * 1e3;
        encode_ms += encode_frame_ms;
        encode_n += 1;
        // Отчёт кадра — из рендерера в руки цикла: тайминги хвоста
        // (submit/present/ожидание пейсера) известны только после них,
        // дозапишем и опубликуем целиком.
        let mut pending_report = renderer.take_frame_report();
        let t_submit = Instant::now();
        // Централизованная отправка: fallback/one-queue — ровно один submit
        // (upload → scene); native — D0 → C0(wait_for F1) → D1 → D2, join по
        // shared ssao. Ошибка compute-очереди логируется честно: graphics-часть
        // кадра уже отправлена и кадр обязан завершиться.
        let submit_ok = match commands.submit(&gfx.queue, gfx.compute_queue.as_ref()) {
            Ok(submissions) => {
                if submissions.native {
                    log::debug!(
                        "async compute submit: submits={} F1={:?} C0={:?} D1={:?} D2={:?}",
                        submissions.submits,
                        submissions.graphics_first,
                        submissions.compute,
                        submissions.graphics_mid,
                        submissions.graphics_tail
                    );
                }
                true
            }
            Err(error) => {
                // Partial frame (D0 ушёл, C0 упал) или невалидный native-кадр:
                // present/фото запрещены, иначе на экран уйдёт кадр без AO.
                // Откатываем историю кадра (frame_index/prev_*/reset keys,
                // timer arm), чтобы recovery не дал ghosting и stale GPU-мс.
                log::error!("{error}");
                renderer.abort_frame();
                if gfx.compute_queue.take().is_some() {
                    log::error!(
                        "async compute отключён до перезапуска: дальнейшие кадры — sync fallback"
                    );
                }
                false
            }
        };
        let submit_ms = t_submit.elapsed().as_secs_f32() * 1e3;
        if observe_queue && submit_ok {
            if let Some(report) = pending_report.as_ref() {
                if queue_markers.len() < 64 {
                    let submitted = Instant::now();
                    let (tx, rx) = std::sync::mpsc::channel();
                    gfx.queue.on_submitted_work_done(move || {
                        let _ = tx.send(Instant::now());
                    });
                    queue_markers.push_back((report.frame_index, submitted, rx));
                } else {
                    queue_observation.saturated = true;
                }
            }
        }
        let mut readback_wait_ms = 0.0;
        // Бейк reflection-пробы: слой куба захвачен и префильтрован этим
        // кадром — readback и ответ заказчику (редкий синхронный, как
        // capture_png). На неполном кадре запрос остаётся на следующий.
        let t_readback = Instant::now();
        if let Some(reply) = apv_sky {
            let frame = if submit_ok {
                renderer
                    .freeze_probe_sky(&gfx.device, &gfx.queue, &snapshot)
                    .map(|sky| {
                        let air = snapshot.sky_source.atmosphere();
                        let optics = snapshot.celestial.gpu(
                            air,
                            snapshot.camera.position.y,
                            snapshot.sun.map_or(1., |s| s.dir_to_light.y),
                        );
                        let sun = snapshot
                            .sun
                            .filter(|s| {
                                s.intensity > 0.
                                    && (!snapshot.celestial.automatic || s.dir_to_light.y > 0.)
                            })
                            .map(|s| {
                                let t = air.map_or(glam::Vec3::ONE, |a| {
                                    a.transmittance(
                                        (snapshot.camera.position.y - a.sea_level_m).max(0.)
                                            * 0.001,
                                        s.dir_to_light.y,
                                    )
                                });
                                (
                                    s.dir_to_light.to_array(),
                                    (s.color * s.intensity * t).to_array(),
                                )
                            });
                        crate::probes::bake::ProbeSkyFrame {
                            optics,
                            sun,
                            override_sun: snapshot.celestial.automatic,
                            device: gfx.device.clone(),
                            queue: gfx.queue.clone(),
                            sampled: sky.map(|t| (t, snapshot.sky_env_intensity)),
                        }
                    })
            } else {
                Err("Кадр запекания не был отправлен на GPU".to_string())
            };
            let _ = reply.send(frame);
        }
        if submit_ok {
            renderer.service_probe_bake(&gfx.device, &gfx.queue);
        }
        readback_wait_ms += t_readback.elapsed().as_secs_f32() * 1e3;
        // GPU-таймер: resolve кадра в очереди — стартуем маппинг staging
        // и поднимаем готовые тайминги прошлого кадра (этап 3).
        renderer.service_gpu_timer(&gfx.device);
        // Окклюзия: readback флагов (неблокирующий, паттерн таймера).
        renderer.service_occlusion_flags(
            &gfx.device,
            &gfx.queue,
            snapshot.occlusion.enabled && !snapshot.occlusion.two_phase,
        );
        // Окклюзия: раз в секунду стартуем readback статистики, готовое
        // подбирают последующие кадры (неблокирующе — см.
        // service_occlusion_stats) и уходят в лог (окно «Консоль»).
        let occl_due = snapshot.occlusion.enabled
            && snapshot.occlusion.diagnostics
            && occl_log.elapsed().as_secs_f32() >= 1.0;
        if occl_due {
            occl_log = Instant::now();
        }
        if let Some([occluded, overflow, early, outside, recovered, candidates]) =
            renderer.service_occlusion_stats(&gfx.device, &gfx.queue, occl_due)
        {
            log::info!(
                "GPU occlusion: early={early}, candidates={candidates}, recovered={recovered}, final_occluded={occluded}, frustum={outside}, overflow={overflow}"
            );
        }
        // Миниатюра ресурса для панели «Конвейер» (RG-d): copy ставится сразу,
        // map/decode подбираются следующими кадрами без блокировки. На
        // неполном кадре таргеты неполные — пропускаем.
        if submit_ok {
            crate::rt_preview::service(&gfx, &renderer, &rt_preview, snapshot.scene_serial);
        }
        // Фото — копия показанного кадра (финальный композит с CAS).
        // Копия обязана уйти в очередь до present: после present
        // текстура свопчейна невалидна. Оверлей в кадре фото подавлен
        // флагом frame.output.y — фототесты получают чистый кадр без панелей.
        // Неполный кадр не фотографируем: запрос возвращается в очередь.
        if let Some(path) = photo {
            if submit_ok {
                let encoding = SwapEncoding::of(gfx.surface_format());
                pending_photos.push(start_photo(
                    &gfx.device,
                    &gfx.queue,
                    &frame.texture,
                    size,
                    encoding,
                    path,
                ));
            } else {
                deferred_photos.push_front(path);
            }
        }
        // Окно могло свернуться, пока кадр кодировался: present на
        // иконном окне блокируется DXGI-окклюзией и восстановлением
        // окна не отпускается (кадры замирали до реального ресайза).
        // Такой кадр отбрасываем — следующий пройдёт через проверку
        // минимизации в начале цикла.
        let t_present = Instant::now();
        let present_interval_ms = if submit_ok && window.is_minimized() != Some(true) {
            if on_first_present.pending() {
                match gfx.queue.present_checked(frame) {
                    Some(wgpu::SurfaceStatus::Good | wgpu::SurfaceStatus::Suboptimal) => {
                        on_first_present.presented(true);
                        pacing.on_present()
                    }
                    Some(status) => {
                        log::debug!("startup: first scene present not accepted: {status:?}");
                        None
                    }
                    None => {
                        // Custom/web backends do not expose the native status.
                        on_first_present.presented(false);
                        pacing.on_present()
                    }
                }
            } else {
                gfx.queue.present(frame);
                pacing.on_present()
            }
        } else {
            None
        };
        let present_ms = t_present.elapsed().as_secs_f32() * 1e3;

        // Превью Content Browser (меш/материал-шар/compute): неблокирующе.
        // Copy и map_async запущены предыдущими кадрами — сперва подбираем
        // готовое (один poll(Poll) на все слоты) и публикуем в PreviewStore;
        // затем ставим не больше PREVIEWS_PER_FRAME НОВЫХ каждого типа из
        // carry-over очереди, пока in-flight не упёрся в потолок. Хвост
        // очереди (третья и далее цель) переезжает на следующий кадр.
        let post_present_start = Instant::now();
        let _ = gfx.device.poll(wgpu::PollType::Poll);
        collect_photos(&mut pending_photos, &mut png_writer);
        current_orbit.observe(&requests, &mut mesh_previews.queue, &previews);
        collect_previews(&mut mesh_previews.inflight, &previews, |key| {
            current_orbit.accepts(key)
        });
        collect_previews(&mut sg_previews.inflight, &previews, |_| true);
        collect_previews(&mut sg_compute_previews.inflight, &previews, |_| true);

        let taken = |key: &str| {
            preview_ready(&previews, key)
                || mesh_previews.inflight.iter().any(|(k, _)| k == key)
                || sg_previews.inflight.iter().any(|(k, _)| k == key)
                || sg_compute_previews.inflight.iter().any(|(k, _)| k == key)
        };
        for (id, name) in requests {
            if current_orbit.accepts(&name) {
                mesh_previews.queue.push(name.clone(), (id, name), taken);
            }
        }
        for req in sg_requests {
            sg_previews.queue.push(req.key.clone(), req, taken);
        }
        for req in sg_compute_requests {
            sg_compute_previews.queue.push(req.key.clone(), req, taken);
        }

        // 3D-превью мешей (этап 9c): рендер + copy + map_async; результат
        // подберёт следующий кадр — poll(wait_indefinitely) в цикле нет.
        start_previews(
            &mut mesh_previews.queue,
            &mut mesh_previews.inflight,
            |(id, key)| {
                if let Some((yaw, pitch, distance)) = parse_orbit_preview_key(key) {
                    renderer.render_preview_orbit_async(
                        &gfx.device,
                        &gfx.queue,
                        &snapshot.meshes,
                        MeshId(*id),
                        yaw,
                        pitch,
                        distance,
                    )
                } else {
                    renderer.render_preview_async(
                        &gfx.device,
                        &gfx.queue,
                        &snapshot.meshes,
                        MeshId(*id),
                    )
                }
            },
        );

        // Превью материал-шаров (SG7d): ключ «sgpreview:{uid}»; граф запечён
        // на главном потоке.
        start_previews(&mut sg_previews.queue, &mut sg_previews.inflight, |req| {
            renderer.render_material_preview_async(
                &gfx.device,
                &gfx.queue,
                req.uid,
                &req.graph,
                &snapshot.textures,
                &snapshot.textures_data,
                &mut |p| {
                    // Слой + data-флаг (44b): линейные карты — data-массив.
                    let data = crate::texture_import::is_data_map(p);
                    let layer = if data {
                        snapshot.textures_data.id_of(p)
                    } else {
                        snapshot.textures.id_of(p)
                    }?;
                    Some((layer, data))
                },
                &req.overrides,
                req.mesh,
            )
        });

        // Превью compute-графов (П.2): dispatch в 256². Отказ (движковые
        // ресурсы) — в лог, ключ отброшен: ретрай бессмыслен, пока граф не
        // изменится (новый хэш-ключ).
        start_previews(
            &mut sg_compute_previews.queue,
            &mut sg_compute_previews.inflight,
            |req| match renderer.render_compute_preview_async(
                &gfx.device,
                &gfx.queue,
                &req.graph,
                &snapshot.textures,
                &snapshot.textures_data,
            ) {
                Ok(readback) => Some(readback),
                Err(reason) => {
                    log::info!("превью compute {}: {reason}", req.uid);
                    None
                }
            },
        );

        let post_present_ms = post_present_start.elapsed().as_secs_f32() * 1e3;

        // Пейсер «½ частоты» / лимитер FPS: пауза до целевого слота
        // перед заказом следующего кадра — главный поток тоже ждёт
        // (extract стартует после redraw), темп держит весь конвейер.
        pacing.wait(&window);

        // Профайлер: дозапись кадровых CPU-таймингов и публикация отчёта
        // целиком (до этого момента ячейка пуста — UI ждёт полный отчёт).
        // Несданный кадр не публикуем: слот сохраняет прошлый успешный отчёт.
        if let Some(mut report) = pending_report.take().filter(|_| submit_ok) {
            let present_wait_ms = match (pacing.last_present, pacing.wait_end) {
                (Some(last), Some(end)) => (end - last).as_secs_f32() * 1e3,
                _ => 0.0,
            };
            report.editor_build_id = editor_build_id;
            report.render_present_interval_ms = present_interval_ms;
            report.acquire_profile = Some(acquire_profile);
            report.queue_observation = observe_queue.then_some(queue_observation);
            report.cloth = cloth_runtime.profile();
            if report.cloth.objects > 0 {
                report.cloth.broadphase_ms = broadphase_ms;
            }
            report.set_frame_timing(encode_frame_ms, present_wait_ms, submit_ms);
            report.set_main_timing(update_ms, extract_ms);
            report.set_tail_timing(readback_wait_ms, present_ms, acquire_ms, post_present_ms);
            if let Ok(mut slot) = report_slot.lock() {
                *slot = Some(report);
            }
        }
        // Флаги окклюзии: readback поднялся — публикуем для extract. При
        // выключенной окклюзии слот тоже очищается, иначе вернутся старые id.
        if let Ok(mut slot) = occlusion_slot.lock() {
            *slot = renderer.occlusion_flags();
        }

        // Кадр на экране — можно готовить следующий: темп кадра
        // задаёт vsync, очередь в канале не растёт.
        window.request_redraw();

        fps.1 += 1;
        let elapsed = fps.0.elapsed();
        if elapsed >= Duration::from_secs(1) {
            log::info!(
                "fps: {:.0} (рендер-поток), encode {:.2} ms/кадр",
                fps.1 as f32 / elapsed.as_secs_f32(),
                encode_ms / encode_n.max(1) as f32,
            );
            fps = (Instant::now(), 0);
            (encode_ms, encode_n) = (0.0, 0);
        }
    }
    finish_photos(&gfx.device, pending_photos, &mut png_writer);
}

/// Применение дельт текстур UI (upload set, free) без отрисовки. Обязано
/// выполняться для каждого UiFrame, даже когда кадр не будет показан:
/// epaint паникует на Drop с необработанными дельтами, а примитивы
/// следующего кадра ссылаются на эти текстуры.
fn paint_ui_deltas(renderer: &mut egui_wgpu::Renderer, gfx: &Gfx, ui: &mut UiFrame) {
    // Дельты текстур (первый кадр — атлас шрифтов; браузер — превью и
    // миниатюры): upload через очередь. set — SmallVec: патчи приходят
    // кусочками.
    for (id, deltas) in &ui.textures_delta.set {
        for delta in deltas {
            renderer.update_texture(&gfx.device, &gfx.queue, *id, delta);
        }
    }
    for id in &ui.textures_delta.free {
        renderer.free_texture(id);
    }
    // egui 0.36: TexturesDelta паникует на Drop с необработанными дельтами —
    // выше они применены, помечаем как поглощённые.
    ui.textures_delta.clear();
}

/// Отрисовка примитивов панели редактора в overlay-текстуру (этап 2).
/// Текстуры (атлас шрифтов) обновляются через очередь сразу, вершины/индексы
/// и render pass идут одним encoder'ом; submit выполняет вызывающий код —
/// ДО кодирования сцены: финальный блит блендит overlay поверх кадра.
/// Формат таргета — всегда sRGB8 (Bgra8UnormSrgb): egui-wgpu не принимает
/// 10-битный свопчейн.
/// Каждый кадр оверлей очищается в прозрачный (LoadOp::Clear): egui
/// перерисовывает ТОЛЬКО свои виджеты, а область вокруг них (фон вьюпорта)
/// в прошлом пути каждый кадр перезаписывала сцена. С LoadOp::Load там
/// оставалось старое содержимое — «призраки» панелей/гизмо на местах,
/// которые UI уже покинул (баг «призрак интерфейса»).
fn paint_ui(
    renderer: &mut egui_wgpu::Renderer,
    gfx: &Gfx,
    overlay: &wgpu::TextureView,
    size: (u32, u32),
    mut ui: UiFrame,
) {
    paint_ui_deltas(renderer, gfx, &mut ui);

    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [size.0, size.1],
        pixels_per_point: ui.pixels_per_point,
    };
    let mut encoder = gfx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("egui overlay"),
        });
    let user_cmds = if ui.primitives.is_empty() {
        // Кадр без примитивов: оверлей всё равно очищаем (иначе прошлый
        // UI остался бы «висеть» поверх сцены до следующей отрисовки).
        Vec::new()
    } else {
        renderer.update_buffers(
            &gfx.device,
            &gfx.queue,
            &mut encoder,
            &ui.primitives,
            &screen,
        )
    };
    // forget_lifetime: render() egui-wgpu требует RenderPass<'static>
    // (ресурсы держит сам).
    let mut rpass = encoder
        .begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui overlay"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: overlay,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        })
        .forget_lifetime();
    renderer.render(&mut rpass, &ui.primitives, &screen);
    drop(rpass);
    let mut cmds = user_cmds;
    cmds.push(encoder.finish());
    gfx.queue.submit(cmds);
}

/// Очистка overlay-текстуры в прозрачный (кадры без UiFrame: захваченная
/// камера, плеер). Иначе последний отрисованный UI «висел» бы поверх сцены,
/// пока примитивы снова не придут (призрак интерфейса).
fn clear_overlay(gfx: &Gfx, overlay: &wgpu::TextureView) {
    let mut encoder = gfx
        .device
        .create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("egui overlay clear"),
        });
    {
        let _rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui overlay clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: overlay,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
                depth_slice: None,
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    gfx.queue.submit([encoder.finish()]);
}

/// Пиксельная раскладка формата свопчейна на выходе capture_png: порядок
/// байт каналов и упаковка (для 10-битного Rgb10a2Unorm — распаковка).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SwapEncoding {
    /// BGRA-порядок байт (8-битный sRGB/UNORM свопчейн): своп B↔R.
    Bgra,
    /// RGBA-порядок байт (8-битный): как есть.
    Rgba,
    /// 10-битный Rgb10a2Unorm: u32 LE, R — биты 20..29, G — 10..19, B — 0..9.
    Rgb10a2,
}

impl SwapEncoding {
    fn of(format: wgpu::TextureFormat) -> Self {
        match format {
            wgpu::TextureFormat::Bgra8UnormSrgb | wgpu::TextureFormat::Bgra8Unorm => {
                SwapEncoding::Bgra
            }
            wgpu::TextureFormat::Rgb10a2Unorm => SwapEncoding::Rgb10a2,
            _ => SwapEncoding::Rgba,
        }
    }
}

/// Распаковать строку пикселей Rgb10a2Unorm (4 байта/пиксель, u32 LE) в
/// RGBA8. Раскладка — Vulkan A2B10G10R10_PACK32/WebGPU rgb10a2-unorm:
/// R = биты 0..9, G = 10..19, B = 20..29, A = 30..31 (R — в МЛАДШИХ
/// битах). Канал квантуется старшими 8 из 10 бит (PNG 8 бит/канал,
/// «как показано»).
fn unpack_rgb10a2_row(src: &[u8], dst: &mut [u8]) {
    for (px, out) in src.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let v = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
        out[0] = ((v >> 2) & 0xFF) as u8; // R: биты 2..9
        out[1] = ((v >> 12) & 0xFF) as u8; // G: биты 12..19
        out[2] = ((v >> 22) & 0xFF) as u8; // B: биты 22..29
        out[3] = 0xFF;
    }
}

const PHOTO_INFLIGHT_MAX: usize = 4;

struct PendingPhoto {
    path: std::path::PathBuf,
    encoding: SwapEncoding,
    readback: graphon_render::preview::PreviewReadback,
}

/// Copy показанного кадра запускается до present; map и PNG-запись ждут
/// следующие кадры, поэтому рендер-поток не останавливается на readback.
fn start_photo(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    size: (u32, u32),
    encoding: SwapEncoding,
    path: std::path::PathBuf,
) -> PendingPhoto {
    PendingPhoto {
        path,
        encoding,
        readback: graphon_render::preview::PreviewReadback::start_rect(
            device, queue, texture, size,
        ),
    }
}

fn decode_photo(
    encoding: SwapEncoding,
    size: [u32; 2],
    bytes_per_row: usize,
    data: &[u8],
) -> Result<Vec<u8>, String> {
    let (w, h) = (size[0] as usize, size[1] as usize);
    let row = w * 4;
    let needed = bytes_per_row * h.saturating_sub(1) + row;
    if data.len() < needed {
        return Err(format!(
            "фото: короткий readback: {} < {needed}",
            data.len()
        ));
    }
    let mut rgba = vec![0u8; row * h];
    match encoding {
        SwapEncoding::Bgra => {
            for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks(bytes_per_row)) {
                dst.copy_from_slice(&src[..row]);
            }
            for px in rgba.chunks_exact_mut(4) {
                px.swap(0, 2);
            }
        }
        SwapEncoding::Rgba => {
            for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks(bytes_per_row)) {
                dst.copy_from_slice(&src[..row]);
            }
        }
        SwapEncoding::Rgb10a2 => {
            let mut packed = vec![0u8; row];
            for (dst, src) in rgba.chunks_exact_mut(row).zip(data.chunks(bytes_per_row)) {
                packed.copy_from_slice(&src[..row]);
                unpack_rgb10a2_row(&packed, dst);
            }
        }
    }
    Ok(rgba)
}

fn publish_photo(
    pending: PendingPhoto,
    result: Result<Vec<u8>, String>,
    writer: &mut crate::photo::PngWriter,
) {
    let PendingPhoto {
        path,
        encoding,
        readback,
    } = pending;
    let size = readback.size();
    let result = result.and_then(|data| decode_photo(encoding, size, readback.row_bytes(), &data));
    match result {
        Ok(rgba) => writer.submit(path, size[0], size[1], rgba),
        Err(error) => log::warn!("{error}"),
    }
}

fn collect_photos(photos: &mut Vec<PendingPhoto>, writer: &mut crate::photo::PngWriter) {
    let mut index = 0;
    while index < photos.len() {
        let result = photos[index].readback.try_take();
        if let Some(result) = result {
            let pending = photos.remove(index);
            publish_photo(pending, result, writer);
        } else {
            index += 1;
        }
    }
}

/// Последний кадр мог только поставить фото в очередь. При остановке разрешаем
/// редкое ожидание map, чтобы принятый снимок не потерялся; PngWriter затем
/// дожидается файловых задач в порядке FIFO.
fn finish_photos(
    device: &wgpu::Device,
    photos: Vec<PendingPhoto>,
    writer: &mut crate::photo::PngWriter,
) {
    for pending in photos {
        let PendingPhoto {
            path,
            encoding,
            readback,
        } = pending;
        let size = readback.size();
        let bytes_per_row = readback.row_bytes();
        let result = readback
            .wait(device)
            .and_then(|data| decode_photo(encoding, size, bytes_per_row, &data));
        match result {
            Ok(rgba) => writer.submit(path, size[0], size[1], rgba),
            Err(error) => log::warn!("{error}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Распаковка Rgb10a2Unorm: раскладка A2B10G10R10 (R — младшие биты);
    /// канал квантуется в u8 старшими 8 из 10 бит.
    #[test]
    fn unpack_rgb10a2_layout_and_scale() {
        // R=0x3FF (биты 0..9), G=0x155 (биты 10..19), B=0.
        let v = 0x3FFu32 | (0x155 << 10);
        let src = v.to_le_bytes();
        let mut dst = [0u8; 4];
        unpack_rgb10a2_row(&src, &mut dst);
        assert_eq!(
            dst,
            [0xFF, 0x55, 0x00, 0xFF],
            "0x3FF→0xFF, 0x155→0x55 (старшие 8 бит)"
        );

        // Все нули → чёрный непрозрачный; альфа в битах 30..31 не лезет в RGB.
        let src = [0u8; 4];
        let mut dst = [1u8; 4];
        unpack_rgb10a2_row(&src, &mut dst);
        assert_eq!(dst, [0, 0, 0, 0xFF]);
    }

    /// SwapEncoding::of различает BGRA/RGBA/10-битный форматы свопчейна.
    #[test]
    fn swap_encoding_of_formats() {
        assert_eq!(
            SwapEncoding::of(wgpu::TextureFormat::Bgra8UnormSrgb),
            SwapEncoding::Bgra
        );
        assert_eq!(
            SwapEncoding::of(wgpu::TextureFormat::Bgra8Unorm),
            SwapEncoding::Bgra
        );
        assert_eq!(
            SwapEncoding::of(wgpu::TextureFormat::Rgb10a2Unorm),
            SwapEncoding::Rgb10a2
        );
        assert_eq!(
            SwapEncoding::of(wgpu::TextureFormat::Rgba8UnormSrgb),
            SwapEncoding::Rgba
        );
    }

    fn fr(snapshot: i32, photo: Option<&str>, ui: bool, previews: &[(u32, &str)]) -> Pending<i32> {
        Pending::Frame {
            snapshot,
            cloth: Vec::new(),
            soft_body: Vec::new(),
            rods: Vec::new(),
            update_ms: snapshot as f32,
            extract_ms: snapshot as f32 + 0.5,
            photo: photo.map(std::path::PathBuf::from),
            ui: ui.then_some(UiFrame {
                build_id: Some(snapshot as u64),
                pixels_per_point: 1.0,
                textures_delta: Default::default(),
                primitives: Vec::new(),
            }),
            previews: previews
                .iter()
                .map(|(id, n)| (*id, n.to_string()))
                .collect(),
            sg_previews: Vec::new(),
            sg_compute_previews: Vec::new(),
            ui_designer: None,
            apv_sky: None,
            probe_bake: None,
        }
    }

    /// Вешает free-дельту текстуры на кадр (для тестов слияния).
    fn with_free_delta(mut job: Pending<i32>, id: u64) -> Pending<i32> {
        if let Pending::Frame { ui: Some(ui), .. } = &mut job {
            ui.textures_delta.free.insert(egui::TextureId::User(id));
        }
        job
    }

    /// Спецификация аффинити: диапазоны включительно, битый ввод — None.
    #[test]
    fn parse_affinity_ranges_and_garbage() {
        assert_eq!(parse_affinity("0-3,8"), Some(0b1_0000_1111));
        assert_eq!(parse_affinity("2"), Some(0b100));
        assert_eq!(parse_affinity("7, 1-2"), Some(0b1000_0110));
        assert_eq!(parse_affinity("63"), Some(1u64 << 63));
        assert_eq!(parse_affinity(""), None);
        assert_eq!(parse_affinity("0,,1"), None);
        assert_eq!(parse_affinity("3-1"), None); // перепутаны границы
        assert_eq!(parse_affinity("64"), None); // за пределами первой группы
        assert_eq!(parse_affinity("x"), None);
    }

    #[test]
    fn coalesce_preserves_exact_apv_sky_frame_and_leaves_later_frames_queued() {
        let (tx, _rx) = std::sync::mpsc::channel();
        let mut bake_frame = fr(2, None, false, &[]);
        if let Pending::Frame { apv_sky, .. } = &mut bake_frame {
            *apv_sky = Some(tx);
        }
        let mut queued = [bake_frame, fr(3, None, false, &[])].into_iter();
        let result = coalesce(fr(1, None, false, &[]), &mut queued)
            .frame
            .unwrap();
        assert_eq!(result.snapshot, 2);
        assert!(result.apv_sky.is_some());
        assert!(matches!(
            queued.next(),
            Some(Pending::Frame { snapshot: 3, .. })
        ));
    }

    #[test]
    fn coalesce_keeps_only_last_resize_and_frame() {
        let batch = coalesce(
            Pending::Resize(5, 5),
            [
                Pending::Resize(10, 10),
                fr(1, None, false, &[]),
                Pending::Resize(30, 40),
                fr(2, None, false, &[]),
            ],
        );
        assert_eq!(batch.resize, Some((30, 40)));
        assert_eq!(batch.frame.expect("кадр").snapshot, 2);
        assert!(!batch.exit);
    }

    #[test]
    fn frame_merge_latest_wins_rare_requests_accumulate() {
        let batch = coalesce(
            with_free_delta(fr(1, Some("a.png"), true, &[(1, "cube")]), 7),
            [fr(2, None, false, &[(1, "cube"), (2, "fox")])],
        );
        let f = batch.frame.expect("кадр");
        assert_eq!(f.snapshot, 2);
        assert_eq!((f.update_ms, f.extract_ms), (2.0, 2.5));
        // Фото редкое — не теряется при слиянии.
        assert_eq!(f.photo.as_deref(), Some(std::path::Path::new("a.png")));
        // Панель скрыли: примитивы погашены, но дельты выживают — их
        // применяет paint_ui даже при пустых примитивах.
        let mut ui = f.ui.expect("дельты не потеряны");
        assert!(ui.primitives.is_empty());
        assert_eq!(ui.build_id, None);
        assert!(ui.textures_delta.free.contains(&egui::TextureId::User(7)));
        // В paint_ui дельты гасятся после применения — повторяем здесь,
        // иначе epaint паникует на Drop с необработанными дельтами.
        ui.textures_delta.clear();
        assert_eq!(
            f.previews,
            vec![(1, "cube".to_string()), (2, "fox".to_string())]
        );
    }

    #[test]
    fn frame_merge_appends_textures_deltas_takes_fresh_ui() {
        let mut second = fr(2, None, true, &[]);
        if let Pending::Frame { ui: Some(ui), .. } = &mut second {
            ui.pixels_per_point = 2.0;
            ui.textures_delta.free.insert(egui::TextureId::User(2));
        }
        let batch = coalesce(with_free_delta(fr(1, None, true, &[]), 1), [second]);
        let mut ui = batch.frame.expect("кадр").ui.expect("ui");
        // Обе дельты доезжают до paint_ui, масштаб — от свежего кадра.
        assert!(ui.textures_delta.free.contains(&egui::TextureId::User(1)));
        assert!(ui.textures_delta.free.contains(&egui::TextureId::User(2)));
        assert_eq!(ui.pixels_per_point, 2.0);
        assert_eq!(ui.build_id, Some(2));
        ui.textures_delta.clear();
    }

    #[test]
    fn exit_stops_parsing_rest() {
        let batch = coalesce(
            fr(1, None, false, &[]),
            [Pending::Exit, Pending::Resize(9, 9)],
        );
        assert!(batch.exit);
        assert!(batch.frame.is_some());
        assert_eq!(batch.resize, None);
    }

    /// Настройки вывода при слиянии — последние выигрывают (как ресайз) и
    /// доживают до применения даже без кадра в батче.
    #[test]
    fn render_settings_merge_last_wins() {
        // S = i32: батч без кадров — тип снапшота не выводится.
        let batch = coalesce::<i32>(
            Pending::RenderSettings {
                vsync: VSync::Off,
                output_depth: OutputDepth::Auto,
                max_fps: 60.0,
            },
            [
                Pending::RenderSettings {
                    vsync: VSync::HalfVBlank,
                    output_depth: OutputDepth::TenBit,
                    max_fps: 0.0,
                },
                Pending::Resize(10, 10),
            ],
        );
        assert_eq!(
            batch.render_settings,
            Some((VSync::HalfVBlank, OutputDepth::TenBit, 0.0))
        );
        assert_eq!(batch.resize, Some((10, 10)));
        assert!(batch.frame.is_none());
    }

    /// Carry-over: запросы сверх двух за кадр не теряются. Прежний
    /// `iter().take(2)` оставлял SG/compute-хвост необработанным до
    /// следующего запроса (а при непрерывном потоке — навсегда).
    #[test]
    fn preview_queue_carries_tail_across_frames() {
        let mut q = PreviewQueue::<u32>::new();
        for i in 0..5 {
            q.push(format!("k{i}"), i, |_| false);
        }
        assert_eq!(q.pending_len(), 5);

        let first: Vec<u32> = (0..PREVIEWS_PER_FRAME)
            .filter_map(|_| q.pop().map(|(_, v)| v))
            .collect();
        assert_eq!(first, vec![0, 1]);
        assert_eq!(q.pending_len(), 3, "хвост ждёт следующего кадра");

        let second: Vec<u32> = (0..PREVIEWS_PER_FRAME)
            .filter_map(|_| q.pop().map(|(_, v)| v))
            .collect();
        assert_eq!(second, vec![2, 3]);
        assert_eq!(q.pop().map(|(_, v)| v), Some(4));
        assert!(q.pop().is_none());
    }

    /// Дедуп по ключу и отсев уже готовых/полётных запросов.
    #[test]
    fn preview_queue_dedups_and_skips_taken() {
        let mut q = PreviewQueue::<u32>::new();
        q.push("a".into(), 1, |_| false);
        q.push("a".into(), 1, |_| false);
        assert_eq!(q.pending_len(), 1, "повтор того же ключа не дублируется");
        // «b» уже готов (в PreviewStore или в полёте) — не ставим.
        q.push("b".into(), 2, |k| k == "b");
        assert_eq!(q.pending_len(), 1);
        assert_eq!(q.pop(), Some(("a".to_string(), 1)));
    }

    /// Снятая голова не переставляется: `pop` отдаёт запросы в порядке
    /// прихода, ключ едет вместе с запросом (публикация по нему).
    #[test]
    fn preview_queue_preserves_fifo_with_keys() {
        let mut q = PreviewQueue::<(u64, &'static str)>::new();
        q.push("sgpreview:7".into(), (7, "a"), |_| false);
        q.push("sgpreview:3".into(), (3, "b"), |_| false);
        assert_eq!(q.pop(), Some(("sgpreview:7".to_string(), (7, "a"))));
        assert_eq!(q.pop(), Some(("sgpreview:3".to_string(), (3, "b"))));
    }
}

#[cfg(test)]
mod orbit_preview_key_tests {
    use super::*;
    #[test]
    fn superseded_orbit_cannot_overwrite_the_active_preview_or_evict_thumbnails() {
        let store = PreviewStore::default();
        let image = egui::ColorImage::from_rgba_unmultiplied([1, 1], &[1, 2, 3, 255]);
        let mut current = CurrentOrbit::default();
        let mut pending = PreviewQueue::new();
        let old = "orbit:0:0:2:g1:file:mesh";
        let new = "orbit:0:0:2:g2:file:mesh";
        let thumb = "file:mesh";
        current.observe(&[(0, old.into())], &mut pending, &store);
        for key in [old, thumb] {
            pending.push(key.into(), (), |_| false);
            crate::content_browser::previews_lock(&store).insert(key.into(), image.clone());
        }
        current.observe(&[(0, old.into()), (0, new.into())], &mut pending, &store);
        assert!(current.accepts(thumb) && current.accepts(new) && !current.accepts(old));
        assert_eq!(pending.pop().unwrap().0, thumb);
        assert!(pending.pop().is_none());
        assert!(preview_ready(&store, thumb) && !preview_ready(&store, old));
    }

    #[test]
    fn camera_parameters_are_decoded_and_clamped() {
        let values = parse_orbit_preview_key("orbit:1.5:0.4:3.2:file:meshes/a.gem").unwrap();
        assert_eq!(values, (1.5, 0.4, 3.2));
        assert_eq!(
            parse_orbit_preview_key("orbit:1.5:0.4:3.2:g400:file:meshes/new.gem#Part"),
            Some(values),
        );
        assert!(parse_orbit_preview_key("orbit:1:0:2:gX:file:meshes/new.gem").is_none());
        assert!(parse_orbit_preview_key("orbit:1:0:2:g1:sgpreview:5").is_none());
        let clamped = parse_orbit_preview_key("orbit:1:99:999:file:meshes/a.gem").unwrap();
        assert_eq!(clamped, (1.0, 1.35, 8.0));
        assert!(parse_orbit_preview_key("file:meshes/a.gem").is_none());
        assert!(parse_orbit_preview_key("orbit:NaN:0:2.6:file:meshes/a.gem").is_none());
    }
}

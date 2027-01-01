//! Главный цикл приложения (окно, мир → рендер) — общий для редактора и
//! плеера (Б1, «Сборка/публикация игры»): бинарник редактора стартует
//! [`run`] с [`Mode::Editor`], плеер — с [`Mode::Player`] (без EditorUi,
//! вход в Play сразу после создания окна; выход — quit-app/крестик).
//!
//! Фаза 4, pipelined rendering (приём Bevy): главный поток — симуляция и
//! extract, GPU-путь живёт в рендер-потоке (render_thread). Потоки связаны
//! каналом owned-заданий, без ссылок и локов. Темп кадра задаёт рендер-поток:
//! после present он заказывает следующий кадр (request_redraw), а главный
//! цикл спит — очередь заданий не растёт, extract идёт по свежим данным.
//!
//! Управление: `ПКМ` — захват камеры (свободный полёт), `WASD/Q/E` — полёт,
//! мышь — взгляд, `Esc` — ключ игры (в Play при захвате отпускает курсор,
//! app не выходит). Короткий клик ЛКМ —
//! выбор объекта под курсором (этап 3, оранжевый силуэт) / снятие выделения.
//! `F1` — панель редактора (этап 2): статистика, debug-навигация кнопками,
//! тумблеры эффектов; клик по панели не захватывает камеру.
//!
//! Фототест теней: `стрелки` — дискретный сдвиг камеры 0.5,
//! `Space` — пауза анимаций, `P` — фото в artifacts/, `T` —
//! авто-серия (тень вкл/выкл + 4 сдвига с фото после каждого).

use graphon_runtime_config::Key as RuntimeKey;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use glam::vec3;

use crate::editor::{GuardAction, PendingGuard};
use crate::render_thread::{Job, RenderThread};
use crate::world::World;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalPosition,
    event::{DeviceEvent, ElementState, KeyEvent, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, ModifiersState, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

mod hotkeys;

/// Конфиг плеера (Б5): data/player.cfg рядом с project.gproj. Fail-safe:
/// файла нет/битый — дефолты (borderless fullscreen, vsync, без лимита FPS).
/// Поля правятся в окне «Проект» → «Сборка» (project.gproj, BuildSettings),
/// в билд файл кладёт package — когда конфиг не дефолтный.
#[derive(serde::Serialize, serde::Deserialize, Clone, PartialEq, Debug)]
pub struct PlayerCfg {
    /// Полноэкранный (borderless) режим. Legacy: читается из старых
    /// player.cfg, в новые не пишется — вместо него `mode`.
    #[serde(default = "default_true", skip_serializing)]
    pub fullscreen: bool,
    /// Режим окна; None = наследовать legacy-флаг `fullscreen`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<crate::window_mode::WindowMode>,
    /// Выбор видеорежима для эксклюзивного полного экрана
    /// (None — нативное разрешение максимальной частоты).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video_mode: Option<crate::window_mode::VideoModeSel>,
    /// Базовое разрешение окна (fullscreen берёт монитор).
    #[serde(default = "default_w")]
    pub width: u32,
    #[serde(default = "default_h")]
    pub height: u32,
    /// Вертикальная синхронизация.
    #[serde(default = "default_true")]
    pub vsync: bool,
    /// Лимит кадров/с (0 — без лимита, темп держит vsync).
    #[serde(default)]
    pub max_fps: f32,
    /// Автосейв слота «autosave» при выходе (Э4 сейвов): Esc и закрытие
    /// окна пишут `saves/autosave.gesave`.
    #[serde(default)]
    pub autosave_on_exit: bool,
    /// Продолжить с последнего сейва saves/ (свежайший по mtime) вместо
    /// чистого старта стартовой сцены (Э4 сейвов).
    #[serde(default)]
    pub continue_last_save: bool,
}

fn default_true() -> bool {
    true
}
fn default_w() -> u32 {
    1280
}
fn default_h() -> u32 {
    720
}

impl Default for PlayerCfg {
    fn default() -> Self {
        Self {
            fullscreen: true,
            mode: None,
            video_mode: None,
            width: default_w(),
            height: default_h(),
            vsync: true,
            max_fps: 0.0,
            autosave_on_exit: false,
            continue_last_save: false,
        }
    }
}

impl PlayerCfg {
    /// Все поля по умолчанию — project.gproj не пишет player-секцию,
    /// package не кладёт player.cfg в билд.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Эффективный режим окна: новое поле `mode` приоритетнее legacy-флага
    /// `fullscreen` (старые player.cfg без `mode` читаются как раньше).
    pub fn effective_mode(&self) -> crate::window_mode::WindowMode {
        self.mode.unwrap_or(if self.fullscreen {
            crate::window_mode::WindowMode::Fullscreen
        } else {
            crate::window_mode::WindowMode::Windowed
        })
    }
}

/// Чтение player.cfg из CWD (плеер перешёл в data/ до вызова).
fn load_player_cfg() -> PlayerCfg {
    match std::fs::read_to_string("player.cfg") {
        Ok(text) => serde_yaml_ng::from_str(&text).unwrap_or_else(|e| {
            log::warn!("player.cfg: {e} — дефолты");
            PlayerCfg::default()
        }),
        Err(_) => PlayerCfg::default(),
    }
}

/// Запись player.cfg в CWD (data/ плеера): рантайм-переключение режима
/// окна (Alt+Enter) сохраняется — следующий запуск стартует в нём.
/// Legacy-поле `fullscreen` не сериализуется (skip_serializing) — файл
/// живёт на `mode`.
fn save_player_cfg(cfg: &PlayerCfg) {
    let mut cfg = cfg.clone();
    cfg.mode = Some(cfg.effective_mode());
    match serde_yaml_ng::to_string(&cfg) {
        Ok(text) => {
            if let Err(e) = std::fs::write("player.cfg", text) {
                log::warn!("player.cfg: {e} — режим окна не сохранён");
            }
        }
        Err(e) => log::warn!("player.cfg: сериализация: {e}"),
    }
}

/// Режим приложения (Б1): редактор — полный UI, плеер — только игра.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    Editor,
    Player,
}

/// Точка входа главного цикла. Логгер ставит вызывающий бинарник
/// (редактор — консольный композитный, плеер — ещё и в файл рядом с exe).
pub fn run(mode: Mode) {
    let event_loop = EventLoop::new().expect("не удалось создать event loop");
    let mut app = App::new(mode);
    event_loop.run_app(&mut app).expect("ошибка event loop");
}

/// Корень данных плеера (Б1): `<exe_dir>/data` — единый корень для
/// project.gproj и assets/. Плеер переключает CWD на него: все относительные
/// пути движка (ASSETS_ROOT, default_project_path и т.д.) продолжают работать
/// без рефакторинга, а ярлык может задать любой CWD.
///
/// None — data/ рядом с exe нет: плеер способен работать только в смоук-
/// режиме (GRAPHON_PROJECT/GRAPHON_SCENE задают пути явно, CWD не трогаем).
pub fn resolve_data_root(exe_dir: &std::path::Path) -> Option<std::path::PathBuf> {
    let data = exe_dir.join("data");
    data.is_dir().then_some(data)
}

/// Иконка окна и exe (Б5): assets/player_icon.ico. Кадр вшит в бинарь
/// (include_bytes) — окну не нужен файл на диске; тот же файл линкует
/// winres в ресурсы exe (build.rs). Генератор дефолта — bin/icon_gen.rs,
/// автор может подложить свой .ico тем же путём.
const WINDOW_ICON_ICO: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/assets/player_icon.ico"
));

/// Иконка окна (декод .ico → RGBA один раз за процесс; None — битый файл,
/// окно живёт с системной). Применяется к атрибутам окна редактора и плеера.
fn window_icon() -> Option<winit::window::Icon> {
    static ICON: std::sync::OnceLock<Option<winit::window::Icon>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let img = image::load_from_memory(WINDOW_ICON_ICO).ok()?.to_rgba8();
        let (w, h) = (img.width(), img.height());
        winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
    })
    .clone()
}

// Стартовый размер окна — WindowPrefs::default в editor_settings.rs
// (этап 27): окно восстанавливается из настроек.
// FOV_DEG / NEAR / FAR — в world.rs (общая точка правды с probe/гизмо);
// чувствительность мыши редактора — EditorSettings.editor_cam
// (дефолт: editor_settings::DEFAULT_EDITOR_MOUSE_SENS).

/// Шаг дискретного сдвига камеры фототеста (стрелки), юнитов.
pub(crate) const SHIFT_UNITS: f32 = 0.5;
/// Порог «клик vs драг» для выбора объекта (сумма |Δx|+|Δy| мыши за жест).
const CLICK_MAX_DELTA: f64 = 4.0;
/// Колесо мыши: юнитов полёта за одно «деление» (этап 8).
const ZOOM_UNITS_PER_STEP: f32 = 1.0;
/// The initiating button owns the gesture until release, even if Alt changes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum CameraGesture { Fly, Orbit, Dolly }
/// Фиксированный dt пошагового исполнения на паузе (F10): шаг кадра
/// симуляции не зависит от реального времени кадра (как физический шаг).
const STEP_DT: f32 = 1.0 / 60.0;
/// Кадров стабилизации перед фото в авто-серии: истории TAA и теневого TAA
/// сходятся (0.85^40 < 0.1% остатка).
const SETTLE_FRAMES: u32 = 40;

/// Шаг авто-серии фототеста (клавиша T).
enum SeqStep {
    /// Пропустить N кадров (сходимость TAA после смены позы/тени).
    Settle(u32),
    /// Снять кадр с именем-сценарием.
    Photo(&'static str),
    /// Тени вкл/выкл.
    Shadows(bool),
    /// Дискретный сдвиг камеры: (вперёд, вбок) в юнитах.
    Shift(f32, f32),
}

/// Папка снимков фототеста (общая с offscreen-бинками).
fn artifacts_path(name: &str) -> PathBuf {
    std::path::Path::new("artifacts").join(name)
}

/// Режим захвата курсора. Определяет, откуда брать дельты мыши.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Grab {
    /// Захвата нет.
    None,
    /// Курсор зажат в одной точке (путь Windows): `CursorMoved` больше не
    /// приходит с новыми позициями, дельты берём из raw input
    /// (`DeviceEvent::MouseMotion`).
    Locked,
    /// Фолбэк: курсор бегает внутри окна — дельты берём из `CursorMoved`.
    Confined,
}

struct App {
    window: Option<Arc<Window>>,
    render: Option<RenderThread>,
    /// Отчёт последнего кадра (RG-a): пишет рендер-поток, читает панель
    /// «Конвейер». Клон уходит в RenderThread::spawn, оригинал — здесь.
    report_slot: graphon_render::ReportSlot,
    /// Флаги окклюзии последнего готового readback'а: пишет рендер-поток,
    /// extract мира читает (фильтр окклюзированных инстансов).
    occlusion_slot: graphon_render::render_graph::OcclusionSlot,
    /// Панель редактора (этап 2): egui-контекст на главном потоке.
    editor: Option<crate::editor::EditorUi>,
    /// Звук (этап 11a): OpenAL Soft, живёт на главном потоке.
    audio: graphon_audio::AudioSystem,
    world: World,
    last_frame: Instant,
    /// Зажатые аккорды (клавиатура): спрос held-действий карты хоткеев
    /// (полёт камеры) на каждом кадре. Exact-match по модификаторам; на
    /// отпускании чистим по привязке целиком — уходящий модификатор не
    /// оставляет «вечно летящую» камеру (бывший самозвон keys[] при
    /// отпускании клавиши под зажатым Ctrl).
    held_chords: std::collections::HashSet<crate::editor_hotkeys::Chord>,
    /// Геймплей-ввод Play: менеджер по карте ввода (.geim, назначается в
    /// project.gproj) + per-user оверрайды ребиндинга. Собирается из
    /// winit-событий, уходит в `World::play_update` снимком за кадр.
    input: crate::input_map::InputBindings,
    /// Текущий режим захвата курсора (свободная камера активна при != None).
    grab: Grab,
    /// Мир был в Play в прошлом кадре: детектор выхода — вернуть курсор,
    /// взятый автозахватом при входе (Esc/F5/Стоп — любой путь).
    was_playing: bool,
    audio_preview_scene_serial: u64,
    /// Курсор был захвачен при постановке паузы (F6): снятие вернёт захват.
    /// Графы на паузе не тикают — заявок ui-cursor-captured не прилетит,
    /// флаг не может разъехаться с фактическим grab.
    pause_grabbed: bool,
    /// Накопленная дельта мыши с прошлого кадра.
    mouse_delta: (f64, f64),
    cursor_last: Option<(f64, f64)>,
    /// Позиция свободного курсора (клики, панорама, кисть). При Locked
    /// курсор зажат в точке и молчит — центр экрана.
    cursor_pos: Option<(f64, f64)>,
    /// Выбор кликом (этап 3): точка начала жеста ЛКМ (свободный курсор или
    /// центр экрана при захвате) и накопленная дельта мыши за жест.
    /// Жест с малой дельтой = клик → выбор/снятие выделения; с большой —
    /// обычный вращение камеры, выделение не трогается.
    click_origin: Option<(f64, f64)>,
    click_delta: f64,
    /// Жест ПКМ (этап 30c): точка нажатия (прицел контекст-меню на release
    /// без движения) и накопленный путь мыши за жест — тот же порог
    /// CLICK_MAX_DELTA, что различает клик и рамку у ЛКМ.
    rmb_press: Option<(f64, f64)>,
    rmb_dragged: f64,
    camera_gesture: Option<CameraGesture>,
    /// Панорама камеры (этап 8): позиция курсора при зажатой средней
    /// кнопке — дельты CursorMoved едут в `World::pan_camera`.
    pan_last: Option<(f64, f64)>,
    /// Чтобы не спамить лог на каждом кадре главного цикла.
    log_throttle: f32,
    /// Счётчик ручных фото (P) для имён файлов.
    photo_counter: u32,
    /// Фото, заказанное клавишей P, — уйдёт с ближайшим Job::Frame.
    pending_photo: Option<PathBuf>,
    /// Авто-серия (T): очередь шагов + счётчик кадров ожидания.
    photo_seq: Option<(VecDeque<SeqStep>, u32)>,
    /// Текущие модификаторы клавиатуры (Shift — Ctrl+Shift+O, Shift+P).
    mods: ModifiersState,
    /// Файловый вотчер assets/ (этап 15d): авто-реимпорт внешних правок.
    watcher: Option<crate::watcher::Watcher>,
    /// Настройки редактора (этап 27): консервируются при закрытии
    /// редактора (sync_settings) — не на периодическом тике.
    settings: crate::editor_settings::EditorSettings,
    /// Заголовок окна с прошлого кадра: set_title зовётся только когда
    /// строка поменялась (смена сцены), а не каждый кадр.
    last_title: String,
    /// Настройки вывода, уже отправленные рендер-потоку: дифф против
    /// world.vsync/max_fps — Job::RenderSettings летит только при расхождении.
    sent_render_settings: Option<(graphon_gfx::VSync, graphon_gfx::OutputDepth, f32)>,
    /// Режим (Б1): редактор или плеер.
    mode: Mode,
    /// Конфиг плеера (Б5): fullscreen/разрешение/vsync/лимит FPS из player.cfg.
    player_cfg: PlayerCfg,
    /// Текущий режим окна (рантайм-переключение Alt+Enter/«Настройки →
    /// Окно»): стартовый — из player.cfg/WindowPrefs, дальше живёт здесь;
    /// плеер сливает в player.cfg при выходе, редактор — в WindowPrefs.
    window_mode: crate::window_mode::WindowMode,
    /// Размер окна до входа в полный экран: восстанавливается при возврате
    /// в оконный режим (WM не всегда сам возвращает нормальный размер).
    saved_window_size: Option<winit::dpi::PhysicalSize<u32>>,
    /// Кастомный курсор игры (меню «как в Сталкере»): желаемое состояние,
    /// кеш CustomCursor и что реально стоит на окне. Применяется в конце
    /// frame() — после egui (иначе handle_platform_output перезапишет).
    cursor: crate::cursor::CursorManager,
    /// WindowLevel::AlwaysOnTop применён (fullscreen поверх панели задач).
    /// На неактивном окне topmost ломает композицию (чёрный клиент) —
    /// ставим его только в рантайм-переходах из активного окна
    /// (apply_window_mode), стартовый fullscreen обходим иначе.
    topmost_applied: bool,
    /// Стартовый fullscreen (attrs) ждёт первой активации: повторный
    /// set_fullscreen перезванивает MarkFullscreenWindow на активном окне
    /// (shell убирает панель задач за окно). Без topmost — он на старте
    /// ломает композицию.
    startup_fullscreen_pending: bool,
    /// Геймпад-навигация UI (Этап 4.9): gilrs. None — бэкенд не поднялся
    /// (нет геймпад-драйвера): навигация просто неактивна, warn при старте.
    gilrs: Option<gilrs::Gilrs>,
    /// Состояние повтора левого стика (квантование 8-way + автоповтор).
    pad_stick: pad_nav::PadStick,
}

impl App {
    fn new(mode: Mode) -> Self {
        // Последняя сцена (этап 27): GRAPHON_SCENE сильнее настроек; файла
        // на диске нет — штатный фолбэк на demo.ges внутри World::new уже
        // сработал. Реестр — тот же, что у Ctrl+O (uid-ссылки резолвятся
        // при спавне).
        let settings = if mode == Mode::Editor {
            crate::editor_settings::EditorSettings::load()
        } else {
            // Плеер: настроек редактора нет (синхронизация выключена) —
            // дефолтная геометрия окна и вывода.
            crate::editor_settings::EditorSettings::default()
        };
        if mode == Mode::Editor {
            graphon_runtime_config::install_editor(&settings.runtime);
            crate::blend::set_editor_path(&settings.blender_path);
        }
        let mut world = World::new();
        // Восстановление последней сцены — редакторская фича; плеер стартует
        // из стартовой сцены проекта (load_start_scene ниже).
        if mode == Mode::Editor && std::env::var("GRAPHON_SCENE").is_err() {
            if let Some(last) = settings.last_scene.as_deref() {
                // world.scene_path совпадает — World::new уже загрузил её
                // (дефолт demo.ges), повторная загрузка не нужна.
                if last != world.scene_path && std::path::Path::new(last).is_file() {
                    match crate::scene::SceneData::load(last, &world.assets) {
                        Ok(scene) => {
                            // Рендер-тоглы и ассет-база переживают замену
                            // (иначе база пустая до ручного рескана).
                            world.replace_with_scene(&scene);
                            world.scene_path = last.to_string();
                            log::info!("восстановлена последняя сцена: {last}");
                        }
                        Err(e) => {
                            world.scene_load_error = Some(format!("{last}: {e}"));
                            log::warn!("последняя сцена: {e}");
                        }
                    }
                } else {
                    log::warn!("последняя сцена не найдена: {last}");
                }
            }
        }
        // Стресс-тест фазы 5: GRAPHON_ROCKS=N — поле из N «камней»
        // (GPU-driven indirect-батчи + BVH GI-прокси).
        if let Ok(n) = std::env::var("GRAPHON_ROCKS") {
            if let Ok(n) = n.parse::<usize>() {
                world.populate_rocks(n);
            }
        }
        // Ракурс камеры стартовой сцены (между сессиями): снимок из карты
        // настроек поверх дефолтов загрузки. Новой сцены в карте нет —
        // остаются дефолты сцены.
        if mode == Mode::Editor {
            if let Some(prefs) = settings.scene_cameras.get(&world.scene_path).copied() {
                world.apply_editor_camera_prefs(&prefs);
                log::info!("ракурс камеры сцены восстановлен: {}", world.scene_path);
            }
            // Рендер-переключатели и debug-режим (между сессиями): дефолты
            // секции совпадают с константами загрузки — пустая секция ничего
            // не меняет.
            world.apply_render_prefs(&settings.render);
            if RuntimeKey::BehaviorMt.external().is_none() {
                world.behavior_multithreading = settings.behavior_runtime.multithreading;
            }
            if RuntimeKey::BehaviorThreads.external().is_none() {
                let _ = world.set_behavior_worker_threads(settings.behavior_runtime.worker_threads);
            }
        }
        // Плеер: стартовая сцена проекта (GRAPHON_SCENE обработал мир выше)
        // и конфиг окна/вывода из player.cfg (Б5).
        let player_cfg = if mode == Mode::Player {
            load_start_scene(&mut world);
            let cfg = load_player_cfg();
            if !cfg.vsync {
                world.vsync = graphon_gfx::VSync::Off;
            }
            world.max_fps = cfg.max_fps.max(0.0);
            cfg
        } else {
            PlayerCfg::default()
        };
        // Стартовый режим окна: плеер — из player.cfg, редактор —
        // из WindowPrefs (атрибуты — в resumed).
        let window_mode = if mode == Mode::Player {
            player_cfg.effective_mode()
        } else {
            settings.window.mode
        };
        let mut app = Self {
            window: None,
            render: None,
            report_slot: graphon_render::render_graph::report_slot(),
            occlusion_slot: graphon_render::render_graph::occlusion_slot(),
            editor: None,
            audio: graphon_audio::AudioSystem::new_with_device(
                settings.audio_output_device.as_deref(),
            ),
            world,
            last_frame: Instant::now(),
            held_chords: Default::default(),
            input: crate::input_map::InputBindings::new(),
            grab: Grab::None,
            was_playing: false,
            audio_preview_scene_serial: 0,
            pause_grabbed: false,
            mouse_delta: (0.0, 0.0),
            cursor_last: None,
            cursor_pos: None,
            click_origin: None,
            click_delta: 0.0,
            rmb_press: None,
            rmb_dragged: 0.0,
            camera_gesture: None,
            pan_last: None,
            log_throttle: 0.0,
            photo_counter: 0,
            pending_photo: None,
            photo_seq: None,
            mods: ModifiersState::empty(),
            // Вотчер ассетов — редактору (горячий реимпорт). В билде
            // исходников нет и править нечего — плеер обходится без него.
            watcher: if mode == Mode::Editor {
                crate::watcher::Watcher::spawn(std::path::Path::new(crate::asset_ids::ASSETS_ROOT))
            } else {
                None
            },
            settings,
            mode,
            player_cfg,
            window_mode,
            saved_window_size: None,
            cursor: crate::cursor::CursorManager::default(),
            topmost_applied: false,
            startup_fullscreen_pending: false,
            last_title: String::new(),
            sent_render_settings: None,
            gilrs: match gilrs::Gilrs::new() {
                Ok(g) => Some(g),
                Err(e) => {
                    log::warn!("геймпад (gilrs): {e} — геймпад-навигация UI неактивна");
                    None
                }
            },
            pad_stick: pad_nav::PadStick::new(),
        };
        // Активная карта ввода из project.gproj (None — встроенный дефолт).
        app.input
            .assign_if_changed(app.world.project.input_map.as_deref());
        app.input.sync();
        app
    }

    /// Заголовок окна: имя текущей сцены и тип сборки (debug/release).
    /// ● — несохранённые правки (страж мультисценности): заголовок виден
    /// всегда, даже когда все панели редактора скрыты.
    fn update_title(&mut self) {
        let Some(window) = self.window.clone() else {
            return;
        };
        let dirty = self.editor.as_ref().is_some_and(|e| e.session.is_dirty());
        let title = self.title_string(dirty);
        if self.last_title != title {
            self.last_title = title.clone();
            window.set_title(&title);
        }
    }

    /// Строка заголовка: редактор — «сцена · debug/release · ●», плеер —
    /// «имя проекта · сцена» (тип сборки игрока не интересует).
    fn title_string(&self, dirty: bool) -> String {
        let scene = std::path::Path::new(&self.world.scene_path)
            .file_stem()
            .map_or_else(
                || "нет сцены".to_string(),
                |s| s.to_string_lossy().into_owned(),
            );
        if self.mode == Mode::Player {
            let name = if self.world.project.name.is_empty() {
                "Graphon"
            } else {
                self.world.project.name.as_str()
            };
            return format!("{name} · {scene}");
        }
        let build = if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        };
        let mark = if dirty { " ●" } else { "" };
        format!("GraphonEngine · {scene}{mark} · {build}")
    }

    /// Автосейв плеера при выходе (Э4 сейвов): слот «autosave» в
    /// data/saves/ (CWD плеера). Только Player + cfg + живой Play —
    /// редактор не пишет сейвы, павший кадр — тоже (нет пути выхода).
    fn player_autosave(&mut self) {
        if self.mode != Mode::Player || !self.player_cfg.autosave_on_exit || !self.world.playing {
            return;
        }
        let path = World::save_slot_path("autosave");
        match self.world.save_to_file(&path, "autosave") {
            Ok(()) => log::info!("плеер: автосейв: {}", path.display()),
            Err(e) => log::warn!("плеер: автосейв: {e}"),
        }
    }

    /// Плеер: рантайм-переключение режима окна (Alt+Enter) пишется в
    /// player.cfg при выходе — следующий запуск стартует в нём. Режим
    /// не меняли (`mode` остался None) — файл не трогаем: package не кладёт
    /// дефолтный конфиг в билд, это свойство сохраняем.
    fn persist_player_window_mode(&mut self) {
        if self.mode != Mode::Player || self.player_cfg.mode.is_none() {
            return;
        }
        save_player_cfg(&self.player_cfg);
    }

    /// Применить режим окна к живому окну (главный поток) и записать в
    /// рабочие копии (player_cfg / session.window_prefs). Выбор видеорежима
    /// для эксклюзивного режима берётся из рабочей копии самим методом.
    /// Размер окна запоминается перед входом в полный экран — восстанавли-
    /// вается при возврате в оконный режим.
    fn set_window_mode(&mut self, mode: crate::window_mode::WindowMode) {
        let decorated = match self.mode {
            Mode::Editor => self
                .editor
                .as_ref()
                .is_some_and(|e| e.session.window_prefs.native_frame),
            Mode::Player => true,
        };
        let sel = if mode == crate::window_mode::WindowMode::Exclusive {
            match self.mode {
                Mode::Editor => self
                    .editor
                    .as_ref()
                    .and_then(|e| e.session.window_prefs.video_mode),
                Mode::Player => self.player_cfg.video_mode,
            }
        } else {
            None
        };
        let Some(window) = self.window.as_ref() else {
            return;
        };
        if matches!(
            mode,
            crate::window_mode::WindowMode::Fullscreen | crate::window_mode::WindowMode::Exclusive
        ) && !matches!(
            self.window_mode,
            crate::window_mode::WindowMode::Fullscreen | crate::window_mode::WindowMode::Exclusive
        ) {
            self.saved_window_size = Some(window.inner_size());
        }
        let actual = crate::window_mode::apply_window_mode(
            window,
            mode,
            sel,
            decorated,
            self.saved_window_size,
        );
        self.window_mode = actual;
        self.topmost_applied = matches!(
            actual,
            crate::window_mode::WindowMode::Fullscreen | crate::window_mode::WindowMode::Exclusive
        );
        if sel.is_some() {
            match self.mode {
                Mode::Editor => {
                    if let Some(e) = &mut self.editor {
                        e.session.window_prefs.video_mode = sel;
                    }
                }
                Mode::Player => self.player_cfg.video_mode = sel,
            }
        }
        // Фактический режим (эксклюзивный мог откатиться на borderless)
        // зеркалим в рабочую копию — иначе дифф в frame() будет дёргать
        // повторное применение каждый кадр.
        match self.mode {
            Mode::Editor => {
                if let Some(e) = &mut self.editor {
                    e.session.window_prefs.mode = actual;
                }
            }
            Mode::Player => self.player_cfg.mode = Some(actual),
        }
    }

    /// Alt+Enter: оконные режимы → полный экран (borderless), полный
    /// экран → обратно в окно. Рабочие копии: player_cfg у плеера
    /// (на диск — persist_player_window_mode при выходе), у редактора
    /// session.window_prefs (sync_settings при выходе).
    fn toggle_window_mode(&mut self) {
        let mode = crate::window_mode::toggled(self.window_mode);
        self.set_window_mode(mode);
    }

    /// Консервация настроек редактора при закрытии: собираем текущее
    /// состояние UI/вьюпорта/окна плюс избранное браузера в EditorSettings
    /// и пишем файл. Периодического тика нет (ракурсы между сценами
    /// обслуживает сессия в момент переключения, scene_io.rs) — запись на
    /// диск ровно одна, на выходе; падение редактора теряет настройки
    /// текущей сессии.
    fn sync_settings(&mut self) {
        if self.mode == Mode::Player {
            return; // настроек редактора в плеере нет — писать нечего
        }
        let (window, editor) = match (&self.window, &self.editor) {
            (Some(w), Some(e)) => (w, e),
            _ => return,
        };
        if editor.session.in_prefab_stage(){return;} // Transient stage is not a startup scene or a profile.
        let mut current = self.settings.clone();
        // Избранное живёт в browser.settings (этап 15e) — притягиваем сюда,
        // чтобы у файла был единственный писатель с полной картиной.
        current.favorite_folders = editor.session.browser.settings.favorite_folders.clone();
        current.favorite_assets = editor.session.browser.settings.favorite_assets.clone();
        // Избранные ноды палитры шейдер-графа — из того же browser.settings.
        current.favorite_nodes = editor.session.browser.settings.favorite_nodes.clone();
        current.saved_searches = editor.session.browser.settings.saved_searches.clone();
        current.recent_assets = editor.session.browser.settings.recent_assets.clone();
        current.asset_collections = editor.session.browser.settings.asset_collections.clone();
        current.asset_collections_uid = editor
            .session
            .browser
            .settings
            .asset_collections_uid
            .clone();
        current.asset_collection_order = editor
            .session
            .browser
            .settings
            .asset_collection_order
            .clone();
        current.asset_tags = editor.session.browser.settings.asset_tags.clone();
        current.ui = editor.session.ui_snapshot();
        current.viewport = editor.session.viewport_snapshot();
        if RuntimeKey::Icons.external().is_some() {
            current.viewport.show_icons = self.settings.viewport.show_icons;
        }
        current.runtime = editor.session.runtime_settings.overrides.clone();
        if RuntimeKey::BehaviorMt.external().is_none() {
            current.behavior_runtime.multithreading = self.world.behavior_multithreading;
        }
        if RuntimeKey::BehaviorThreads.external().is_none() {
            current.behavior_runtime.worker_threads = self.world.behavior_worker_threads;
        }
        current.last_scene = if editor.session.scene_path.is_empty() {
            None
        } else {
            Some(editor.session.scene_path.clone())
        };
        // Мультисцена (МС-5): неактивные сцены набора — для восстановления
        // набора при следующем старте (активная — в last_scene).
        current.additive_scenes = editor
            .session
            .scenes
            .iter()
            .filter(|sc| sc.handle != editor.session.active_scene && !sc.path.is_empty())
            .map(|sc| sc.path.clone())
            .collect();
        // Камера редактора: кэш ракурсов сессии сливается в настройки
        // (записи сцен, посещённых в этой сессии), поверх — текущий ракурс,
        // он свежее снимка, взятого при последнем переключении.
        for (path, prefs) in &editor.session.scene_camera_views {
            current.scene_cameras.insert(path.clone(), *prefs);
        }
        if !self.world.scene_path.is_empty() && !self.world.playing {
            current.scene_cameras.insert(
                self.world.scene_path.clone(),
                self.world.editor_camera_prefs(),
            );
        }
        current.render = self.world.render_prefs();
        // Управление камерой редактора — рабочая копия из сессии
        // (правится окном «Настройки», сеется при старте редактора).
        current.editor_cam = editor.session.editor_cam;
        // Ребинды хоткеев — рабочая копия из сессии (правится секцией
        // «Горячие клавиши» окна «Настройки», сеется при старте).
        current.hotkeys = editor.session.hotkey_rebinds.clone();
        // Окно: в максимизации размер/позиция не обновляются — храним
        // нормальное (восстановленное) состояние; минимизация — не трогаем.
        // В полном экране inner_size — геометрия монитора: снимать нельзя,
        // иначе «окно» после выхода из fullscreen станет размером с экран.
        if window.fullscreen().is_none() && window.is_minimized() != Some(true) {
            if window.is_maximized() {
                current.window.maximized = true;
            } else {
                current.window.maximized = false;
                let size = window.inner_size();
                current.window.size = [size.width, size.height];
                current.window.pos = window.outer_position().ok().map(|p| [p.x, p.y]);
            }
        }
        // Рамка/режим окна ОС — из сессии: их правит окно «Настройки»
        // (рамка применяется при пересоздании окна, режим — мгновенно),
        // а геометрия выше — от живого окна.
        current.window.native_frame = editor.session.window_prefs.native_frame;
        current.window.mode = editor.session.window_prefs.mode;
        current.window.video_mode = editor.session.window_prefs.video_mode;
        current.audio_output_device = editor.session.audio_output_device.clone();
        current.blender_path = editor.session.blender.path.trim().to_owned();
        // Запись безусловно: прогон один, за сессию напрямую мутации
        // (закладки) тоже должны попасть в файл.
        self.settings = current;
        self.settings.save();
    }

    fn frame(&mut self) {
        // Arc-клон вместо заёма: тик серии ниже берёт &mut self целиком.
        let Some(window) = self.window.clone() else {
            return;
        };

        // A system close may arrive during a viewport drag, before egui sees a release.
        // Leave the save prompt with a visible cursor and no held movement/shortcuts.
        if self
            .editor
            .as_ref()
            .is_some_and(|e| crate::editor::save_prompt::pending(&e.session) || crate::texture_picker::is_open(&e.ctx))
        {
            if self.grab != Grab::None || self.click_origin.is_some() || self.pan_last.is_some() {
                Self::release_cursor(&window, self);
            } else {
                self.held_chords.clear();
            }
        }
        let now = Instant::now();
        let frame_dt = now.duration_since(self.last_frame).as_secs_f32();
        let dt = frame_dt.min(0.1);
        self.last_frame = now;
        // Play: ввод подаётся ДО update — поведения (FPS-контроллер) и
        // физика тикают этим же кадром.
        crate::component_cpu::begin(self.editor.as_ref().is_some_and(|e| e.session.profiler_panel.capture));
        let update_start = Instant::now();
        if self.world.playing {
            // Карта ввода: смена назначения в project.gproj (окно «Проект»)
            // или внешняя правка .geim → пересборка эффективной карты.
            self.input
                .assign_if_changed(self.world.project.input_map.as_deref());
            if self.input.needs_sync() {
                self.input.sync();
            }
            // Автозахват ТОЛЬКО на переходе в Play (was_playing ещё false —
            // обновится в детекторе ниже): дальше свободой управляют Esc,
            // пауза и нода ui-cursor-captured. Per-frame ре-захват отменял
            // бы любое отпускание следующим кадром — Esc не отпускал бы
            // мышь, клики по меню работали бы через кадр.
            if !self.was_playing && self.grab == Grab::None {
                Self::capture_cursor_centered(&window, self);
            }
            if self.grab != Grab::None {
                let (dx, dy) = self.mouse_delta;
                self.mouse_delta = (0.0, 0.0);
                let look = &mut self.input.manager.state_mut().look;
                look.0 += dx as f32;
                look.1 += dy as f32;
            }
            // Геймпад (4.9 навигация UI + 4.14 геймплейный ввод): gilrs-
            // события кадра → UI-навигация (общий путь с клавиатурой) и
            // менеджеру ввода (карта .geim: Pad/PadAxis). Помпа без гейта
            // на наличие UI — игра геймпад читает и без экранного канваса.
            // Оси копятся за кадр и применяются одним пакетом после событий:
            // квантование + автоповтор навигации — в PadStick (иначе дробный
            // поток AxisChanged дёргал бы фокус на каждый тик).
            let mut stick = (0.0f32, 0.0f32);
            if let Some(g) = self.gilrs.as_mut() {
                // gilrs 0.11: next_event сам обновляет состояние —
                // отдельного update() у Gilrs нет.
                while let Some(ev) = g.next_event() {
                    match ev.event {
                        gilrs::EventType::ButtonPressed(b, _) => {
                            if let Some(nav) = pad_nav::pad_button_nav(b) {
                                ui_nav_dispatch(&mut self.world, nav);
                            }
                            self.input.manager.set_pad_button(b, true);
                        }
                        gilrs::EventType::ButtonRepeated(b, _) => {
                            if let Some(nav) = pad_nav::pad_button_nav(b) {
                                ui_nav_dispatch(&mut self.world, nav);
                            }
                        }
                        gilrs::EventType::ButtonReleased(b, _) => {
                            self.input.manager.set_pad_button(b, false);
                        }
                        // Аналоговые кнопки (триггеры XInput шлют значение
                        // сюда) — как оси: PadAxisLeftZ/RightZ.
                        gilrs::EventType::ButtonChanged(b, v, _) => {
                            if let Some(a) = pad_nav::trigger_axis(b) {
                                self.input.manager.set_pad_axis(a, v);
                            }
                        }
                        gilrs::EventType::AxisChanged(gilrs::Axis::LeftStickX, v, _) => stick.0 = v,
                        gilrs::EventType::AxisChanged(gilrs::Axis::LeftStickY, v, _) => stick.1 = v,
                        gilrs::EventType::AxisChanged(a, v, _) => {
                            self.input.manager.set_pad_axis(a, v);
                        }
                        // Отключение пада — снять залипшие кнопки/оси.
                        gilrs::EventType::Disconnected => {
                            self.input.manager.release_all();
                        }
                        _ => {}
                    }
                }
            }
            if self.world.ui.borrow().is_some() {
                if let Some(nav) = self.pad_stick.feed(stick.0, stick.1, now) {
                    ui_nav_dispatch(&mut self.world, nav);
                }
            }
            self.world.play_update(self.input.manager.state(), dt);
            self.input.manager.end_frame();
        }
        // Выход из Play возвращает курсор при любом пути (Esc уже делает
        // это сам; F5/кнопка Стоп — здесь): захват брался ради Play.
        // Флаг паузы тоже гасим — следующий Play начнётся с чистого.
        if self.was_playing && !self.world.playing {
            if self.grab != Grab::None {
                Self::release_cursor(&window, self);
            }
            self.pause_grabbed = false;
        }
        if self.was_playing != self.world.playing || self.audio_preview_scene_serial != self.world.scene_serial {
            self.audio.stop_preview();
            self.audio_preview_scene_serial = self.world.scene_serial;
        }
        self.was_playing = self.world.playing;
        // Пошаговое исполнение на паузе (отладчик графов, F10): шаг идёт
        // с фиксированным dt — независимо от реального времени кадра.
        let sim_dt = if self.world.paused { STEP_DT } else { dt };
        self.world.update(sim_dt);
        let update_ms = update_start.elapsed().as_secs_f32() * 1e3;

        // Заголовок (сцена · тип сборки) переставляется сам при смене
        // строки — в том числе когда Play переключают кликом по ленте.
        self.update_title();

        // Авто-серия фототеста: тик по кадрам главного цикла.
        let (seq_photo, seq_done) = self.photo_seq_tick();
        if seq_done {
            self.photo_seq = None;
            self.world.paused = false;
            log::info!("фотосерия готова: artifacts/photo_1_shadow_on … photo_6_right.png");
        }
        let photo = self.pending_photo.take().or(seq_photo);

        // Свободная камера редактора: дельта мыши → взгляд, WASD → полёт.
        // Ввод применяется только при активном захвате курсора. В Play
        // ввод уходит в мир ДО update (см. выше) — здесь только редактор.
        // Взгляд через камеру сцены (35c) навигация выключает: пользователь
        // «взял управление» — возврат к редакторской камере.
        // Управление камерой и клип-плоскости — из настроек редактора
        // (рабочая копия в сессии; без сессии — дефолты бывших констант).
        // Клип синкаем безусловно, до probe/extract: view_params() читают
        // и кадр, и пикинг, и значки — у всех должен быть свежий ракурс.
        let cam_prefs = self
            .editor
            .as_ref()
            .map(|e| e.session.editor_cam)
            .unwrap_or_default();
        let near = cam_prefs.near.max(0.001);
        self.world.sync_editor_clip(near,cam_prefs.far.max(near + 0.1));
        if !self.world.playing && self.grab != Grab::None {
            self.update_editor_navigation(dt, cam_prefs);
            self.log_throttle -= dt;
            if self.log_throttle <= 0.0 {
                self.log_throttle = 0.5;
                let (pos, yaw, pitch) = self.world.free_cam_debug();
                log::debug!("free cam: yaw {yaw:.2} pitch {pitch:.2} pos {pos:.1?}");
            }
        }

        let size = window.inner_size();
        let aspect = size.width as f32 / size.height.max(1) as f32;
        // Игровой UI (Этап 1, docs/ui.md): viewport в px для раскладки
        // (physical, y вниз — та же система, что у rect'ов элементов).
        // В редакторском Play раскладка — по ректу свободного места между
        // док-панелями (дырка вьюпорта): сцена блитится в полный свопчейн,
        // панели поверх, и центр UI обязан совпадать с центром видимой
        // области, а не окна (регресс «кнопки меню не по центру вьюпорта»).
        // Оффсет — ввод и вывод переводят через UiRuntime.set_origin.
        if let Some(ui) = self.world.ui.borrow_mut().as_mut() {
            let hole = self
                .editor
                .as_ref()
                .filter(|_| self.world.playing)
                .and_then(|e| e.session.ui_hole_px);
            match hole {
                Some([x, y, w, h]) => {
                    ui.set_viewport([w.max(1.0), h.max(1.0)]);
                    ui.set_origin([x.max(0.0), y.max(0.0)]);
                }
                None => {
                    ui.set_viewport([size.width as f32, size.height as f32]);
                    ui.set_origin([0.0, 0.0]);
                }
            }
        }

        // Вотчер ассетов (этап 15d): пачка затихших событий → реимпорт
        // изменившихся ассетов на месте / структурный рескан, до сборки UI —
        // браузер и панели видят свежие библиотеки уже этим кадром.
        let mut watcher_events = self.watcher.as_mut().map(|w| w.drain()).unwrap_or_default();
        // Process a rename's existing destination before its vanished
        // source so UID, discovery time and tags follow the new path.
        watcher_events.sort_by_cached_key(|event| match event {
            crate::watcher::AssetEvent::TreeChanged(rel)
                if std::path::Path::new(crate::content_browser::ROOT)
                    .join(rel)
                    .is_dir() =>
            {
                0
            }
            crate::watcher::AssetEvent::Changed(rel)
                if std::path::Path::new(crate::content_browser::ROOT)
                    .join(rel)
                    .is_file() =>
            {
                1
            }
            crate::watcher::AssetEvent::Changed(_) => 2,
            crate::watcher::AssetEvent::TreeChanged(_) => 3,
            crate::watcher::AssetEvent::Structural => 4,
        });
        if !watcher_events.is_empty() {
            let mut structural = false;
            let mut refresh_consumers = false;
            for event in watcher_events {
                match event {
                    crate::watcher::AssetEvent::Changed(rel) => {
                        // SG11a: превью график-шара протухает при внешней
                        // правке .gsg (uid тот же — снимаем кэш до реимпорта).
                        let sg_uid = self.world.shader_uid_of(&rel);
                        // Собственное удаление из браузера шлёт Changed по
                        // уже отсутствующему файлу — реимпортировать нечего
                        // (иначе мусорный warn «файла нет на диске» на каждое
                        // удаление; invalidate_asset ниже идемпотентен).
                        let root = std::path::Path::new(crate::content_browser::ROOT);
                        let Some(path) = crate::asset_ids::checked_index_path(root, &rel) else {
                            continue;
                        };
                        let gone = match std::fs::symlink_metadata(&path) {
                            Ok(meta) => !meta.is_file(),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
                            Err(_) => continue,
                        };
                        let mut reimport_ok = !gone;
                        self.world.queue_prefab_reload(&rel);
                        if gone {
                            self.world.remove_asset_record(&rel);
                        } else {
                            if let Err(e) = self.world.reimport_asset_from_watcher(root, &rel) {
                                log::warn!("{e}");
                                reimport_ok = false;
                            }
                        }
                        if gone {
                            let root = std::path::Path::new(crate::content_browser::ROOT);
                            if self.world.is_selected_sky_path(&rel) {
                                if let Err(e) = self.world.reload_selected_sky(root) {
                                    log::warn!("Scene sky: {e}");
                                }
                            }
                            self.world.reload_cloud_thickness_if_changed(root, &rel);
                            self.world.reload_selected_lut_if_changed(root, &rel);
                            self.world.reload_selected_dirt_if_changed(root, &rel);
                        }
                        if gone && (rel.ends_with(".gsg") || rel.ends_with(".wgsl")) {
                            if let Some(uid) =
                                sg_uid.or_else(|| self.world.shader_code_uid_of(&rel))
                            {
                                self.world.camera_post_unavailable.insert(uid);
                            }
                        }
                        // Карта ввода .geim: мир её не кэширует (данные) —
                        // менеджер перечитает эффективную карту со следующего
                        // кадра Play/синка.
                        if rel.ends_with(".geim") {
                            self.input.request_sync();
                        }
                        if let Some(editor) = &mut self.editor {
                            editor.session.browser.invalidate_asset(&rel);
                            editor.session.refs_dirty = true;
                            if reimport_ok && rel.ends_with(".gstyle") {
                                editor.session.ui_panel.on_style_asset_changed(&rel);
                            }
                            if let Some(uid) = sg_uid {
                                let key = format!("sgpreview:{uid}");
                                editor.session.browser.thumbs.remove(&key);
                                editor.session.browser.pending_previews.remove(&key);
                                crate::content_browser::previews_lock(&editor.previews)
                                    .remove(&key);
                            }
                        }
                    }
                    crate::watcher::AssetEvent::TreeChanged(rel) => {
                        match self.world.reconcile_asset_subtree(&rel) {
                            Ok(changes) => {
                                for path in changes.removed.iter().chain(&changes.upserted) { self.world.queue_prefab_reload(path); }
                                refresh_consumers |=
                                    !changes.removed.is_empty() || !changes.upserted.is_empty();
                                if let Some(editor) = &mut self.editor {
                                    editor.session.browser.invalidate();
                                    for path in changes.removed.iter().chain(&changes.upserted) {
                                        editor.session.browser.invalidate_asset(path);
                                    }
                                    editor.session.refs_dirty = true;
                                }
                            }
                            Err(error) => {
                                log::warn!("incremental subtree reconciliation {rel}: {error}");
                                structural = true;
                            }
                        }
                    }
                    crate::watcher::AssetEvent::Structural => structural = true,
                }
            }
            if refresh_consumers && !structural {
                self.world
                    .refresh_asset_consumers_in(std::path::Path::new(crate::content_browser::ROOT));
            }
            if structural {
                self.world.rescan_assets();
                self.world.queue_all_prefab_reloads();
                if let Some(editor) = &mut self.editor {
                    editor.session.browser.invalidate();
                    editor.session.refs_dirty = true;
                }
            }
        }

        // Панель редактора: кнопки мутируют мир до extract — изменения
        // (пауза, тени, debug-режим) уходят в рендер уже этим кадром.
        // Захваченная камера скрывает гизмо (egui-указатель заморожен).
        if let Some(editor) = &mut self.editor {
            editor.session.drain_prefab_reloads(&mut self.world);
        }
        let mut pending_bookmark_jump = None;
        let ui = match (self.window.as_ref(), self.editor.as_mut()) {
            (Some(window), Some(editor)) => {
                // Попап закладок ленты (таб «Вид»): подписи слотов из
                // настроек — лента App не видит, снапшотом через сессию.
                let scene = self.world.scene_path.clone();
                editor.session.bookmark_slots =
                    crate::ribbon::bookmark_labels(self.settings.scene_bookmarks.get(&scene));
                let frame = editor.build(
                    window,
                    &mut self.world,
                    dt,
                    frame_dt,
                    self.grab != Grab::None,
                    &mut self.input,
                );
                pending_bookmark_jump = editor.session.pending_bookmark_jump.take();
                editor.session.blender.process_input();
                Some(frame)
            }
            // Плеер: UI нет — ни редактор, ни HUD.
            _ => None,
        };
        // Выбранная в попапе закладка: ракурс применяем после кадра UI —
        // та же семантика, что у хоткея 1..9 (view_camera снимается).
        if let Some(slot) = pending_bookmark_jump {
            self.camera_bookmark_restore(slot);
        }

        // Настройки редактора: периодического сохранения больше нет —
        // файл пишется один раз при закрытии (CloseRequested/Esc).

        // Vsync/глубина цвета/лимит FPS — свойство свопчейна рендер-потока:
        // летит отдельным Job при расхождении с отправленным (не в снапшоте
        // кадра). Первый кадр отправляет стартовые значения из настроек.
        let output = (
            self.world.vsync,
            self.world.output_depth,
            self.world.max_fps,
        );
        if self.sent_render_settings != Some(output) {
            if let Some(render) = &self.render {
                render.send(Job::RenderSettings {
                    vsync: output.0,
                    output_depth: output.1,
                    max_fps: output.2,
                });
                self.sent_render_settings = Some(output);
            }
        }

        // Режим окна: рабочая копия редактора — session.window_prefs
        // (правит секция «Окно» окна «Настройки»), у плеера — self.window_mode
        // (Alt+Enter). Расхождение — применяем к живому окну (рельс и для
        // UI, и для хоткея: единая точка исполнения миграций режима).
        let session_mode = self.editor.as_ref().map(|e| e.session.window_prefs.mode);
        if let Some(m) = session_mode {
            if m != self.window_mode {
                self.set_window_mode(m);
            }
        }

        // Перечисление устройств — вне egui, только по запросу.
        if let Some(editor) = &mut self.editor {
            if std::mem::take(&mut editor.session.audio_output_refresh)
                || (editor.session.settings_open && editor.session.audio_output_devices.is_none())
            {
                editor.session.audio_output_devices =
                    Some(graphon_audio::AudioDevice::output_devices());
            }
        }

        // Звук: слушатель = камера этого же кадра (extract ниже), эмиттеры —
        // этап 11b. Отсутствие устройства уже учтено внутри (холостой режим).
        // One-shot поведений (37b): очередь мира дренируется здесь же —
        // play_oneshot до update ставит источники в позицию текущего кадра.
        // Громкость × шина микшера (mute/неизвестная — через gain_of).
        self.world.simulation_process_audio(&mut self.audio);
        let audio_frame = {
            let _scope = crate::component_cpu::scope(crate::component_cpu::Section::Audio);
            self.world.audio_frame()
        };
        // Requests may use a sound decoded during this very frame (e.g.
        // Mechanism activation). `play_oneshot_ex` builds its logical voice
        // immediately, before `update`, so bind the new library first.
        self.audio.sync_library(&audio_frame.library);
        for req in self.world.play_sound_requests.drain(..) {
            let gain = req.gain * self.world.project.audio.gain_of(&req.bus);
            let mut options = req.options;
            if options.group == graphon_audio::OneShotGroup::Footstep {
                let reference = options.reference_distance.unwrap_or(1.0).max(0.01);
                let distance = req.pos.distance(audio_frame.listener_pos);
                options.audibility = gain * reference / distance.max(reference);
            }
            self.audio
                .play_oneshot_ex(&req.buffer, req.pos, gain, req.pitch, req.trim, options);
        }
        self.audio.update(&audio_frame);
        crate::component_cpu::set(crate::component_cpu::Count::Active, self.world.play_bg.len());
        crate::component_cpu::set(crate::component_cpu::Count::LogicalVoices, self.audio.logical_voice_count());
        crate::component_cpu::set(crate::component_cpu::Count::PhysicalSources, self.audio.physical_source_count());
        let component_sample = crate::component_cpu::finish();
        if let (Some(editor), Some(id)) = (self.editor.as_mut(), ui.as_ref().and_then(|u| u.build_id)) {
            editor.session.profiler_panel.component_sources.record(id, component_sample);
        }
        self.world.simulation_capture_loop_clocks(&self.audio);
        self.world.footsteps.stats.active_voices =
            self.audio
                .active_oneshots(graphon_audio::OneShotGroup::Footstep) as u32;

        // Вибрация геймпада (хвост 4.14): очередь мира → gilrs ff-эффект
        // на всех подключённых ff-падах. Fire-and-forget: сервер ff сам
        // гасит эффект по play_for; бэкенд отсутствует — тихий no-op.
        if !self.world.pad_rumble_requests.is_empty() {
            let reqs: Vec<crate::world::PadRumbleRequest> =
                self.world.pad_rumble_requests.drain(..).collect();
            if let Some(g) = self.gilrs.as_mut() {
                let ids: Vec<gilrs::GamepadId> = g
                    .gamepads()
                    .filter(|(_, p)| p.is_connected() && p.is_ff_supported())
                    .map(|(id, _)| id)
                    .collect();
                for req in reqs {
                    fire_pad_rumble(g, &ids, req);
                }
            }
        }

        // Параметры проекции — текущий источник вида (35c: просмотр через
        // камеру сцены / Play).
        let (vfov, vnear, vfar) = self.world.view_params();
        // Окклюзия: флаги последнего готового readback'а — фильтр в extract.
        if let Ok(mut slot) = self.occlusion_slot.lock() {
            self.world.occlusion_flags = slot.take();
        }
        let extract_start = Instant::now();
        let mut snapshot = self.world.extract(aspect, vfov, vnear, vfar);
        snapshot.capture_frame_execution = self.editor.as_ref().is_some_and(|e| e.session.render_graph_open);
        let extract_ms = extract_start.elapsed().as_secs_f32() * 1e3;
        // Выделение редактора живёт в EditorSession — в снапшот на кадр.
        // Мультиподсветка (этап 25c): якорь + все выделенные объекты
        // (пустышки/камеры не рендерятся — хулла у них нет).
        snapshot.selected = self
            .editor
            .as_ref()
            .map(|e| {
                let mut sel: Vec<u32> = Vec::new();
                if let Some(i) = e.session.selected {
                    if i < self.world.instances.len() {
                        sel.push(i as u32);
                    }
                }
                for id in &e.session.extra_selected {
                    if let Some(i) = self.world.instances.iter().position(|o| o.id == *id) {
                        sel.push(i as u32);
                    }
                }
                sel
            })
            .unwrap_or_default();
        // Сетка земли (этап 24a): только в редакторском вьюпорте вне Play
        // (скриншотный бин и Play не инжектируют — сетки там нет).
        snapshot.editor_grid = self
            .editor
            .as_ref()
            .filter(|e| e.session.show_grid && !self.world.playing)
            .map(|e| graphon_render::EditorGrid {
                center: [self.world.camera_target.x, self.world.camera_target.z],
                spacing: e.session.grid_step.max(0.05),
                half_extent: (e.session.grid_step * 24.0).max(48.0),
            });
        // Вспышка полигонов поверхности (клик в «Поверхностях»): 3 с
        // полной яркости, затем линейное затухание до нуля к пятой секунде.
        // Матрица — кадра: вспышка едет за объектом. Истёкшая снимается,
        // чтобы не держать Arc с треугольниками.
        if self.editor.as_ref().is_some_and(|e| {
            e.session.surface_flash.as_ref().is_some_and(|f| {
                f.started.elapsed().as_secs_f32() >= crate::editor::SURFACE_FLASH_TOTAL_S
            })
        }) {
            self.editor.as_mut().unwrap().session.surface_flash = None;
        }
        snapshot.surface_flash = self.editor.as_ref().and_then(|e| {
            let f = e.session.surface_flash.as_ref()?;
            let intensity =
                crate::editor::surface_flash_intensity(f.started.elapsed().as_secs_f32());
            let model = self.world.world_transform_of(f.object)?;
            Some(graphon_render::SurfaceFlashSnapshot {
                verts: f.verts.clone(),
                model,
                color: [1.25, 0.72, 0.22, intensity],
            })
        });

        if let Some(render) = &self.render {
            // Очередь 3D-превью браузера (этап 9c) — в тот же кадр.
            let preview_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.browser.take_preview_requests())
                .unwrap_or_default();
            // Превью материал-шаров (SG7d) — туда же (≤2/кадр в рендер-потоке).
            let sg_preview_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.browser.take_sg_preview_requests())
                .unwrap_or_default();
            // Превью compute-графов (П.2) — туда же (≤2/кадр).
            let sg_compute_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.browser.take_sg_compute_requests())
                .unwrap_or_default();
            // Play/stop превью звука (этап 11d) — прямиком аудиосистеме.
            let sound_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.browser.take_sound_requests())
                .unwrap_or_default();
            for key in sound_requests {
                self.audio.toggle_preview(&key);
            }
            // Превью трим-региона из панели поведения (waveform-трим):
            // тот же слот превью, играет срезанный буфер.
            let bg_sound_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.take_behavior_sound_preview())
                .unwrap_or_default();
            for (key, start, end) in bg_sound_requests {
                self.audio.toggle_preview_region(&key, start, end);
            }
            // GPU-бейк канваса дизайнера .gui (волна 4.13) — не чаще
            // одного запроса за кадр (панель держит один pending).
            let ui_designer_request = self
                .editor
                .as_mut()
                .and_then(|e| e.session.ui_panel.take_designer_request());
            // Бейк reflection-пробы (этап В): не более одного запроса
            // (инспектор держит один pending). Кадр с заказом обязан
            // захватывать пробы даже при выключенном тогле «Конвейера» —
            // форс enabled только на этот снапшот (мир не трогаем).
            let probe_bake_request = self
                .editor
                .as_mut()
                .and_then(|e| e.session.probe_cube_bake.as_mut())
                .and_then(|b| b.tx.take())
                .map(|tx| crate::render_thread::ProbeBakeRequest {
                    slot: self
                        .editor
                        .as_ref()
                        .and_then(|e| e.session.probe_cube_bake.as_ref())
                        .map(|b| b.slot)
                        .unwrap_or(0),
                    respond: tx,
                });
            if probe_bake_request.is_some() {
                snapshot.reflection_probes_enabled = true;
            }
            let (cloth, soft_body, rods) =
                crate::deformable_runtime::collect_play_frames(&self.world);
            self.world.sample_simulation_spatial(render);
            render.send(Job::Frame {
                snapshot: Box::new(snapshot),
                cloth,
                soft_body,
                rods,
                update_ms,
                extract_ms,
                photo,
                ui,
                previews: preview_requests,
                sg_previews: sg_preview_requests,
                sg_compute_previews: sg_compute_requests,
                ui_designer: ui_designer_request,
                apv_sky: self
                    .editor
                    .as_mut()
                    .and_then(|e| e.session.probe_bake.as_mut())
                    .and_then(|j| j.sky_request.take()),
                probe_bake: probe_bake_request,
            });
        } else if let Some(mut ui) = ui {
            // Рендера нет (закрытие окна): кадр умрёт здесь — гасим дельты,
            // иначе epaint паникует на Drop.
            ui.textures_delta.clear();
        }
        // Без request_redraw(): следующий кадр закажет рендер-поток после
        // present (render-driven пейсинг) — главный цикл спит до тех пор.

        // Кастомный курсор + захват из графов (ноды ui-set-cursor /
        // ui-cursor-captured): дрен one-shot запросов мира и применение.
        // apply — последним, после egui (handle_platform_output ставит свою
        // иконку каждый кадр — иначе перезапишет кастомный курсор).
        if let Some(spec) = self.world.cursor_request.take() {
            self.cursor.request(Some(spec));
        }
        if let Some(captured) = self.world.cursor_capture_request.take() {
            if !captured && self.grab != Grab::None {
                Self::release_cursor(&window, self);
            } else if captured && self.world.playing && self.grab == Grab::None {
                Self::capture_cursor(&window, self);
            }
        }
        let cursor_active =
            (self.editor.is_none() || self.world.playing) && self.grab == Grab::None;
        self.cursor.apply(&window, cursor_active);
    }

    /// Тик авто-серии фототеста: применяет шаги, чьё время пришло.
    /// Возвращает (путь фото на этом кадре, серия завершена).
    fn photo_seq_tick(&mut self) -> (Option<PathBuf>, bool) {
        let Some((steps, wait)) = &mut self.photo_seq else {
            return (None, false);
        };
        if steps.is_empty() && *wait == 0 {
            // Хвост серии (возврат камеры) доеден на прошлом тике.
            return (None, true);
        }
        if *wait > 0 {
            *wait -= 1;
            return (None, false);
        }
        let mut photo = None;
        while let Some(step) = steps.pop_front() {
            match step {
                SeqStep::Settle(n) => {
                    *wait = n;
                    break;
                }
                SeqStep::Photo(name) => {
                    photo = Some(artifacts_path(name));
                    break;
                }
                SeqStep::Shadows(on) => self.world.shadows_enabled = on,
                SeqStep::Shift(fwd, strafe) => self.world.shift_camera(fwd, strafe),
            }
        }
        (photo, false)
    }

    /// Ручное фото (P): путь цепляется к ближайшему Job::Frame.
    fn manual_photo(&mut self) {
        let name = format!("photo_manual_{:02}.png", self.photo_counter);
        self.photo_counter += 1;
        self.pending_photo = Some(artifacts_path(&name));
        log::info!("фото заказано: artifacts/{name}");
    }

    /// Авто-серия фототеста (T): сценарий «с тенью / без тени / 4 сдвига
    /// по 0.5 от базовой позиции». Мир ставится на паузу (иначе прыгающий
    /// куб уезжает между снимками), камера после каждого сдвига возвращается.
    fn start_photo_series(&mut self) {
        if !self.world.free_cam {
            log::warn!("фототест: сначала возьмите камеру (ЛКМ) и наведите ракурс на куб");
            return;
        }
        if self.photo_seq.is_some() {
            log::warn!("фототест: серия уже идёт");
            return;
        }
        use SeqStep::{Photo, Settle, Shadows, Shift};
        let s = SHIFT_UNITS;
        // Серия независима от предыстории: каноническая поза (старт орбиты,
        // взгляд на куб) и тени включены принудительно — клавиша N могла быть
        // нажата до этого, в любом состоянии.
        self.world
            .set_free_camera(vec3(9.5, 4.4, 0.0), vec3(0.0, 0.9, 0.0));
        let steps = VecDeque::from([
            Shadows(true),
            Settle(SETTLE_FRAMES),
            Photo("photo_1_shadow_on.png"),
            Shadows(false),
            Settle(SETTLE_FRAMES),
            Photo("photo_2_shadow_off.png"),
            Shadows(true),
            // Каждый сдвиг — от базовой позиции: сместились, сняли, вернулись.
            Shift(s, 0.0), // вперёд
            Settle(SETTLE_FRAMES),
            Photo("photo_3_fwd.png"),
            Shift(-s, 0.0),
            Shift(-s, 0.0), // назад
            Settle(SETTLE_FRAMES),
            Photo("photo_4_back.png"),
            Shift(s, 0.0),
            Shift(0.0, -s), // влево
            Settle(SETTLE_FRAMES),
            Photo("photo_5_left.png"),
            Shift(0.0, s),
            Shift(0.0, s), // вправо
            Settle(SETTLE_FRAMES),
            Photo("photo_6_right.png"),
            Shift(0.0, -s),
        ]);
        self.world.paused = true;
        self.photo_seq = Some((steps, 0));
        log::info!(
            "серия: каноническая поза камеры, пауза мира, тени вкл → выкл → сдвиги вперёд/назад/влево/вправо по {s} → 6 фото (TAA-пауза {SETTLE_FRAMES} кадров перед каждым)"
        );
        log::info!(
            "что смотреть: пара 1/2 различается только тенью; на 3–6 тень прижата к кубу — не плывёт, не мигает, не пропадает"
        );
    }

    fn update_editor_navigation(&mut self, dt: f32, prefs: crate::editor_settings::EditorCamPrefs) {
        use crate::editor_hotkeys::EditorAction::*;
        let Some(gesture) = self.camera_gesture else { return };
        let sens = prefs.mouse_sens;
        let axis = |pos,neg| (self.hotkey_held(pos) as i32 - self.hotkey_held(neg) as i32) as f32;
        let axes = glam::Vec3::new(axis(CameraRight,CameraLeft), axis(CameraAscend,CameraDescend), axis(CameraForward,CameraBack));
        if gesture == CameraGesture::Fly && self.rmb_dragged <= CLICK_MAX_DELTA && axes == glam::Vec3::ZERO {
            // A plain RMB click opens the context menu without changing the current view.
            return;
        }
        let (dx,dy) = std::mem::take(&mut self.mouse_delta);
        if dx == 0.0 && dy == 0.0 && gesture != CameraGesture::Fly { return; }
        self.world.begin_editor_navigation();
        match gesture {
            CameraGesture::Orbit if dx != 0.0 || dy != 0.0 => self.world.orbit_editor(dx as f32*sens, -dy as f32*sens),
            CameraGesture::Dolly if dy != 0.0 => self.world.dolly_editor(dy as f32*0.012),
            CameraGesture::Fly => {
                if axes != glam::Vec3::ZERO { self.rmb_dragged = self.rmb_dragged.max(CLICK_MAX_DELTA + 1.0); }
                if dx != 0.0 || dy != 0.0 { self.world.rotate_camera(dx as f32*sens, -dy as f32*sens); }
                self.world.fly_editor(axes,dt,self.mods.shift_key(),prefs);
            }
            _ => {}
        }
    }

    fn finish_editor_gesture(&mut self) {
        let prefs = self.editor.as_ref().map(|e| e.session.editor_cam).unwrap_or_default();
        self.update_editor_navigation(0.0,prefs);
        if let Some(window) = self.window.clone() { Self::release_cursor(&window,self); }
    }

    fn release_cursor(window: &Window, app: &mut Self) {
        app.grab = Grab::None;
        app.camera_gesture = None;
        app.pan_last = None;
        app.world.stop_editor_motion();
        app.cursor_last = None;
        // Полёт и взгляд живут только при захвате; залипшие аккорды и
        // недоразобранная дельта мыши не должны сработать после отпускания.
        app.held_chords.clear();
        app.input.manager.release_all();
        app.mouse_delta = (0.0, 0.0);
        app.click_origin = None;
        if let Some(editor) = &mut app.editor {
            editor.session.box_select = None;
            // Мазок кисти (П5b) тоже жест вьюпорта: потеря курсора
            // обрывает его без undo-команды (краска остаётся на CPU).
            editor.session.abort_brush_stroke();
            // Уже посаженные экземпляры принадлежат сцене: завершить один
            // изменившийся жест, в том числе при потере фокуса до MouseUp.
            editor.session.grass_release(&mut app.world);
        }
        let _ = window.set_cursor_grab(CursorGrabMode::None);
        window.set_cursor_visible(true);
    }

    /// Захват курсора (Locked, фолбэк Confined): как по ПКМ, так и
    /// автоматически при входе в Play. При неудаче — warn и Grab::None.
    fn capture_cursor(window: &Window, app: &mut Self) {
        app.grab = if window.set_cursor_grab(CursorGrabMode::Locked).is_ok() {
            Grab::Locked
        } else if window.set_cursor_grab(CursorGrabMode::Confined).is_ok() {
            Grab::Confined
        } else {
            log::warn!("не удалось захватить курсор — свободная камера выключена");
            Grab::None
        };
        if app.grab != Grab::None {
            window.set_cursor_visible(false);
            app.cursor_last = None;
            app.cursor_pos = None;
        }
    }

    /// Захват с телепортом курсора в центр окна (вход в Play, снятие паузы):
    /// Locked клеит ClipCursor-рект 1×1 в текущей точке — без warp выход
    /// оставил бы курсор там, где он был (панель, край окна).
    fn capture_cursor_centered(window: &Window, app: &mut Self) {
        let size = window.inner_size();
        let _ = window.set_cursor_position(PhysicalPosition::new(
            size.width as f64 / 2.0,
            size.height as f64 / 2.0,
        ));
        Self::capture_cursor(window, app);
    }

    /// Завершение жеста ЛКМ: короткий без дельты — клик по вьюпорту →
    /// выбор объекта под точкой начала жеста (или снятие выделения, если
    /// мимо геометрии). Длинный жест был вращением камеры — не трогаем.
    /// Shift-клик (этап 24e) — добавить/убрать в мультиселект.
    /// Значки сущностей (этап 26) приоритетнее мешей: хит-тест
    /// icon_hits прошлого кадра до пробы.
    fn finish_click(&mut self, window: Arc<Window>, origin: (f64, f64)) {
        let size = window.inner_size();
        let click = (origin.0 as f32, origin.1 as f32);
        let icon_slot = self
            .editor
            .as_mut()
            .and_then(|e| e.session.icon_hit_at(click));
        // Режим выбора цели привязки (ленты ribbon, этап 3): клик во
        // вьюпорте — это цель (значок, меш или лист иерархии); мимо —
        // отмена. Обычная смена выделения не выполняется.
        if let Some(editor) = &mut self.editor {
            if editor.session.attach_pick {
                let (pfov, pnear, pfar) = self.world.view_params();
                let target = icon_slot.or_else(|| {
                    let probe =
                        self.world
                            .probe(click, (size.width, size.height), pfov, pnear, pfar);
                    if probe.hit {
                        return Some(crate::world::EntitySlot::Object(probe.object_index));
                    }
                    let (ro, rd) =
                        self.world
                            .screen_ray(click, (size.width, size.height), pfov, pnear, pfar);
                    self.world
                        .pick_leaf(ro, rd, size.height as f32, pfov)
                        .map(|(_, slot)| slot)
                });
                match target {
                    Some(slot) => editor.session.attach_anchor_to(&mut self.world, slot),
                    None => editor.session.add_toast(
                        crate::toast::Kind::Warn,
                        "Привязка отменена (клик мимо сущностей)",
                    ),
                }
                editor.session.attach_pick = false;
                return;
            }
            if let Some(slot) = icon_slot {
                let name = self.world.entity_name(slot);
                // Ctrl/Shift — мультиселект-тогл, как клик по миру.
                if self.mods.shift_key() || self.mods.control_key() {
                    let id = self.world.get_entity(slot).map(|v| v.id());
                    if let Some(id) = id {
                        editor.session.toggle_extra_id(&self.world, id);
                    }
                } else {
                    editor.session.select_entity_slot(&self.world, slot);
                }
                log::info!("выбран значок: {name}");
                return;
            }
        }
        let (pfov, pnear, pfar) = self.world.view_params();
        let probe = self
            .world
            .probe(click, (size.width, size.height), pfov, pnear, pfar);
        let selected = probe.hit.then_some(probe.object_index);
        // Листья иерархии (40e): мимо мешей — сфера по композит-центру
        // света/эмиттера/частиц/декали с экранным радиусом значка.
        let leaf = if probe.hit {
            None
        } else {
            let (ro, rd) =
                self.world
                    .screen_ray(click, (size.width, size.height), pfov, pnear, pfar);
            self.world
                .pick_leaf(ro, rd, size.height as f32, pfov)
                .map(|(_, slot)| slot)
        };
        if let Some(editor) = &mut self.editor {
            // Ctrl — тогл, как в иерархии; Shift оставлен прежним тоглом
            // (диапазон по вьюпорту не выразим — нет порядка строк).
            if self.mods.shift_key() || self.mods.control_key() {
                if let Some(i) = selected {
                    editor.session.toggle_extra(&self.world, i);
                } else if let Some(slot) = leaf {
                    let id = self.world.get_entity(slot).map(|v| v.id());
                    if let Some(id) = id {
                        editor.session.toggle_extra_id(&self.world, id);
                    }
                }
            } else {
                // Якорь один (этап 26): клик по мешу снимает значковые
                // выделения; мультиселект не трогается.
                editor.session.clear_entity_selection();
                if let Some(slot) = leaf {
                    editor.session.select_entity_slot(&self.world, slot);
                } else {
                    editor.session.selected = selected;
                }
                if selected.is_none() && leaf.is_none() {
                    editor.session.extra_selected.clear();
                }
            }
        }
        if let Some(slot) = leaf {
            let name = self.world.entity_name(slot);
            log::info!("выбран лист: {name}");
        } else {
            match selected {
                Some(i) => log::info!("выбран [{}] {}", i, self.world.instances[i].name),
                None => log::info!("выделение снято (клик мимо геометрии)"),
            }
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        // Геометрия окна (этап 27): физический размер/позиция из настроек,
        // при первом запуске — дефолт 1280×720 и позиция на усмотрение ОС.
        // Плеер (Б5): режим из player.cfg (окно/без рамки/полный экран/
        // эксклюзивный) или базовое разрешение окна.
        let win_size = self.settings.window.size;
        let mut attrs = Window::default_attributes()
            .with_title(self.title_string(false))
            .with_inner_size(winit::dpi::PhysicalSize::new(win_size[0], win_size[1]))
            .with_window_icon(window_icon());
        // winit разделяет ICON_SMALL окна и ICON_BIG панели задач: без второго
        // вызова Windows показывает на панели системную иконку.
        #[cfg(target_os = "windows")]
        {
            use winit::platform::windows::WindowAttributesExtWindows as _;
            attrs = attrs.with_taskbar_icon(window_icon());
        }
        // Рамлесс-режимы (borderless/эксклюзивный тоже без рамки — она
        // скрывается полным экраном, декорации снимаем сразу).
        let borderless = match self.window_mode {
            crate::window_mode::WindowMode::Windowed => false,
            crate::window_mode::WindowMode::Borderless => true,
            crate::window_mode::WindowMode::Fullscreen => {
                attrs = attrs.with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
                false
            }
            crate::window_mode::WindowMode::Exclusive => {
                let sel = if self.mode == Mode::Player {
                    self.player_cfg.video_mode
                } else {
                    self.settings.window.video_mode
                };
                let picked = event_loop
                    .primary_monitor()
                    .or_else(|| event_loop.available_monitors().next())
                    .and_then(|m| crate::window_mode::pick_video_mode(m.video_modes(), sel));
                match picked {
                    Some(vm) => {
                        attrs =
                            attrs.with_fullscreen(Some(winit::window::Fullscreen::Exclusive(vm)));
                    }
                    None => {
                        log::warn!("эксклюзивный режим: видеорежим {sel:?} не найден — borderless");
                        attrs = attrs
                            .with_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
                        self.window_mode = crate::window_mode::WindowMode::Fullscreen;
                    }
                }
                false
            }
        };
        // Кастомный кэпшен (рамлесс + строка заголовка в ленте):
        // рамку и кнопки ОС рисует egui; native_frame в YAML — откат.
        // Нативная рамка для плеера принудительно: игровое окно без
        // кастомного кэпшена и грипсов редактора.
        let undecorated = if self.mode == Mode::Editor {
            borderless || !self.settings.window.native_frame
        } else {
            borderless
        };
        if undecorated {
            attrs = attrs.with_decorations(false);
        }
        // Оконный плеер берёт базовое разрешение из player.cfg.
        if self.mode == Mode::Player
            && matches!(
                self.window_mode,
                crate::window_mode::WindowMode::Windowed
                    | crate::window_mode::WindowMode::Borderless
            )
        {
            attrs = attrs.with_inner_size(winit::dpi::PhysicalSize::new(
                self.player_cfg.width.max(640),
                self.player_cfg.height.max(480),
            ));
        }
        if let Some([x, y]) = self.settings.window.pos {
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        if self.settings.window.maximized {
            attrs = attrs.with_maximized(true);
        }
        let window = Arc::new(
            event_loop
                .create_window(attrs)
                .expect("не удалось создать окно"),
        );
        // Рамлесс без тени выглядит парящей плашкой: DWM-тень (и
        // скругление углов Win11) для окна без рамки.
        #[cfg(target_os = "windows")]
        if undecorated {
            use winit::platform::windows::WindowExtWindows as _;
            window.set_undecorated_shadow(true);
        }
        // Стартовый fullscreen помечен для переприменения по первой
        // активации: MarkFullscreenWindow на свежесозданном НЕактивном окне
        // не опускает панель задач (чёрная полоса поверх окна). Повторный
        // set_fullscreen(None → Some) на уже активном окне перезванивает
        // его. Topmost не трогаем — на старте он ломает композицию.
        self.startup_fullscreen_pending = matches!(
            self.window_mode,
            crate::window_mode::WindowMode::Fullscreen | crate::window_mode::WindowMode::Exclusive
        );

        // Стартовый масштаб кадра (RenderPrefs; дальше — живой, через
        // snapshot). Env бьёт преф: дебаг/бисект без правки настроек.
        let render_scale = RuntimeKey::RenderScale
            .external()
            .and_then(|value| match value {
                graphon_runtime_config::Value::Float(value) => Some(value),
                _ => None,
            })
            .unwrap_or(self.settings.render.render_scale);
        // Surface обязан родиться на главном потоке (raw-хендлы окна).
        let (instance, surface) = graphon_gfx::Gfx::create_surface(window.clone());
        // Готовые 3D-превью мешей (этап 9c): общее хранилище редактора и
        // рендер-потока.
        let previews: crate::content_browser::PreviewStore = Default::default();
        // Миниатюры ресурсов (RG-d): рендер-поток пишет, панель читает.
        let rt_preview = Arc::new(crate::rt_preview::RtPreview::new());
        let render = RenderThread::spawn(
            surface,
            instance,
            window.clone(),
            (win_size[0], win_size[1]),
            render_scale,
            Arc::clone(&previews),
            self.report_slot.clone(),
            self.occlusion_slot.clone(),
            Arc::clone(&rt_preview),
        );

        if self.mode == Mode::Editor {
            self.editor = Some(crate::editor::EditorUi::new(
                &window,
                previews,
                self.report_slot.clone(),
                rt_preview,
                !self.settings.window.native_frame,
            ));
            if let Some(editor) = &self.editor {
                editor.ctx.data_mut(|d| {
                    d.insert_temp(egui::Id::new("noise.compute"), render.noise_gpu.clone())
                });
            }
        } else {
            // Плеер: UI редактора нет — хранилища превью не нужны.
            drop((previews, rt_preview));
        }
        // Путь сохранения по умолчанию — откуда сцена загружена.
        if let Some(editor) = &mut self.editor {
            editor.session.scene_path = if self.world.scene_path.is_empty() {
                "assets/scenes/scene.ges".to_string()
            } else {
                self.world.scene_path.clone()
            };
            // Реестр мультисцены засеивается стартовой сценой: исходные
            // данные перечитываются с диска (мир уже собран, предупреждения
            // парсера не дублируем — load_error/warnings выше/ниже).
            let path = editor.session.scene_path.clone();
            let source = crate::scene::SceneData::load(&path, &self.world.assets)
                .unwrap_or_else(|_| crate::scene::SceneData::empty());
            let world = &self.world;
            editor.session.reset_scenes(path, &source, world);
            // Мультисцена (МС-5): восстановление аддитивного набора
            // прошлой сессии (активная восстановлена выше/World::new).
            if self.mode == Mode::Editor {
                for additive in self.settings.additive_scenes.clone() {
                    if std::path::Path::new(&additive).is_file() {
                        editor
                            .session
                            .load_scene_additive(&mut self.world, &additive);
                    } else {
                        log::warn!("сцена набора не найдена: {additive}");
                    }
                }
            }
            // Ошибка стартовой загрузки (битый файл/капы) — окном в редакторе.
            // Ошибка project.gproj едет тем же окном: мир — дефолтный проект
            // и/или демо-сцена, обе причины видны сразу.
            editor.session.load_error = match (
                self.world.project_load_error.take(),
                self.world.scene_load_error.take(),
            ) {
                (Some(p), Some(s)) => Some(format!("{p}\n{s}")),
                (Some(p), None) => Some(p),
                (None, s) => s,
            };
            // Валидация ссылок проекта (ПР4): неразрешённые uid сцен —
            // той же сводкой предупреждений загрузки.
            let project_warnings =
                crate::project::validate_refs(&self.world.project, &self.world.assets);
            editor.session.load_warnings.extend(project_warnings);
            for warning in self.world.unresolved_prefab_warnings() {
                if !editor.session.load_warnings.iter().any(|w| w == warning) {
                    editor.session.load_warnings.push(warning.to_owned());
                }
            }
            // Кэш ракурсов сцен сеется из настроек: ракурсы прошлых сессий
            // применяются при первом же переключении, новые записи сливаются
            // обратно при закрытии (sync_settings).
            editor.session.scene_camera_views = self.settings.scene_cameras.clone();
            // Секция окна (рамка ОС, режим) — рабочая копия в сессии для
            // окна «Настройки»: геометрию на выходе снимает sync_settings с
            // живого окна, native_frame/mode забираются отсюда. Само окно
            // сеем тоже — рантайм-переключение режима из секции «Окно».
            editor.session.window_prefs = self.settings.window.clone();
            editor.session.runtime_settings.overrides = self.settings.runtime.clone();
            editor.session.blender.load(&self.settings.blender_path);
            editor.session.audio_output_device = self.settings.audio_output_device.clone();
            editor.session.audio_output_active =
                self.audio.device().map(|device| device.device_name.clone());
            editor.session.window = Some(Arc::clone(&window));
            // Управление камерой редактора — рабочая копия для окна «Настройки».
            editor.session.editor_cam = self.settings.editor_cam;
            // Ребинды хоткеев — рабочая копия для секции «Горячие клавиши».
            editor.session.hotkey_rebinds = self.settings.hotkeys.clone();
        }
        // Состояние UI из настроек (этап 27): env-хуки (GRAPHON_PANEL,
        // GRAPHON_ICONS) сильнее пользовательских настроек — смоки детерминированы.
        if let Some(editor) = &mut self.editor {
            let panel_env = std::env::var("GRAPHON_PANEL").is_ok();
            let icons_env = RuntimeKey::Icons.external().is_some();
            editor.session.apply_ui_settings(
                &self.settings.ui,
                &self.settings.viewport,
                panel_env,
                icons_env,
            );
            // Стартовая сцена — в недавних, даже если список был пуст
            // (свежие настройки или GRAPHON_SCENE).
            editor.session.push_recent_scene(&self.world.scene_path);
        }
        // Смоук-хук сборки (Б4): GRAPHON_BUILD_NOW=1 — собрать игру сразу
        // после старта редактора (проверка пайплайна без кликов по ленте;
        // проект/сцены — обычные GRAPHON_PROJECT/GRAPHON_SCENE).
        if self.mode == Mode::Editor && std::env::var("GRAPHON_BUILD_NOW").as_deref() == Ok("1") {
            if let Some(editor) = &mut self.editor {
                crate::build::job::start(&mut editor.session, &mut self.world, false);
            }
        }
        // Смоук-хук этапа 21: GRAPHON_PLAY=1 — сразу войти в Play
        // (headless-скриншоты игровой камеры без синтетики клавиш).
        if std::env::var("GRAPHON_PLAY").as_deref() == Ok("1") {
            if let Some(editor) = &mut self.editor {
                editor.session.toggle_play(&mut self.world);
            }
        }
        if self.mode == Mode::Player {
            // Игра сразу: курсор захватывает автозахват Play в frame()
            // первым же кадром. egui-слоёв нет.
            self.world.start_play();
            // «Продолжить» (Э4 сейвов): свежайший слот поверх свежего старта —
            // apply_save в активном Play пересобирает рантайм и накладывает
            // все секции. Не загрузился — остаёмся на чистом старте.
            if self.player_cfg.continue_last_save {
                match World::latest_save().map(|p| {
                    let loaded = crate::world::SaveFile::load(&p);
                    (p, loaded)
                }) {
                    Some((path, Ok(save))) => match self.world.apply_save(&save) {
                        Ok(()) => log::info!("плеер: продолжение «{}»", path.display()),
                        Err(e) => log::warn!("плеер: сейв {}: {e} — чистый старт", path.display()),
                    },
                    Some((path, Err(e))) => {
                        log::warn!("плеер: сейв {}: {e} — чистый старт", path.display())
                    }
                    None => log::info!("плеер: сейвов нет — чистый старт"),
                }
            }
            log::info!("плеер: вход в Play");
        }
        self.window = Some(window);
        self.render = Some(render);
        // Кастомный курсор проекта: создаём сразу (ActiveEventLoop под рукой)
        // — до первого кадра, чтобы меню стартового экрана встало с курсором.
        if !self.world.project.cursor.is_empty() {
            let h = self.world.project.cursor_hotspot;
            self.cursor.request(Some(crate::cursor::CursorSpec {
                path: self.world.project.cursor.clone(),
                hotspot: (
                    h[0].clamp(0, u16::MAX as i32) as u16,
                    h[1].clamp(0, u16::MAX as i32) as u16,
                ),
            }));
            self.cursor.ensure(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        // Панель редактора первой: клик по окну UI съедается и не доходит
        // до захвата камеры и хоткеев (клавиатура гейтится только при
        // фокусе ввода — см. editor.rs, Tab у игры свой).
        if let (Some(window), Some(editor)) = (self.window.as_ref(), self.editor.as_mut()) {
            let orbit_owns = !self.world.playing && match &event {
                WindowEvent::MouseInput { button: MouseButton::Left, state: ElementState::Pressed, .. } =>
                    self.grab == Grab::None && self.mods.alt_key() && self.click_origin.is_none()
                        && editor.viewport_allows_orbit_press(),
                WindowEvent::MouseInput { button: MouseButton::Left, state: ElementState::Released, .. } =>
                    self.camera_gesture == Some(CameraGesture::Orbit),
                _ => false,
            };
            let consumed = !orbit_owns && editor.on_window_event(window, &event);
            crate::input_trace::window_event(
                Some(&editor.ctx),
                &event,
                consumed,
                &format!("{:?}", self.grab),
                self.world.playing,
            );
            // The release belongs to the gesture started in the viewport, even over a panel.
            if consumed && !self.world.playing {
                match &event {
                    WindowEvent::MouseInput { state: ElementState::Released, button, .. } => {
                        let owns = matches!((self.camera_gesture, button),
                            (Some(CameraGesture::Orbit), MouseButton::Left)
                            | (Some(CameraGesture::Fly | CameraGesture::Dolly), MouseButton::Right));
                        if owns { self.finish_editor_gesture(); self.rmb_press = None; }
                        if *button == MouseButton::Middle { self.pan_last = None; }
                    }
                    WindowEvent::KeyboardInput { event, .. } if !event.state.is_pressed() => {
                        if let PhysicalKey::Code(code) = event.physical_key {
                            self.held_chords.retain(|c| c.key != crate::input::Binding::Key(code));
                        }
                    }
                    _ => {}
                }
            }
            if consumed {
                self.dispatch_focused_tree_shortcut(&event);
                return;
            }
        }
        // Игровой UI (Этап 1, docs/ui.md): ввод Play — маршрутизация по
        // режиму мира. Редактор событие не съел; UI при mode Ui поглощает
        // попадания (игра их не получает), GameAndUi — оба получают.
        let ui_any = self.world.ui.borrow().is_some();
        if self.world.playing && ui_any {
            match &event {
                WindowEvent::CursorMoved { position, .. } => {
                    let size = self
                        .window
                        .as_ref()
                        .map(|w| (w.inner_size().width, w.inner_size().height))
                        .unwrap_or((1, 1));
                    let _ = size;
                    if let Some(ui) = self.world.ui.borrow_mut().as_mut() {
                        ui.on_mouse_move(position.x as f32, position.y as f32);
                    }
                }
                WindowEvent::MouseInput { button, state, .. } => {
                    use winit::event::MouseButton as Mb;
                    let btn = match button {
                        Mb::Left => 0u8,
                        Mb::Right => 1,
                        Mb::Middle => 2,
                        _ => u8::MAX,
                    };
                    if btn != u8::MAX {
                        if let (Some((x, y)), Some(ui)) =
                            (self.cursor_pos, self.world.ui.borrow_mut().as_mut())
                        {
                            let (x, y) = (x as f32, y as f32);
                            let hit = ui.hit_test(x, y);
                            ui.on_mouse_button(btn, state.is_pressed(), x, y);
                            if self.world.ui_input_mode == crate::world::UiInputMode::Ui && hit {
                                return;
                            }
                        }
                    }
                }
                WindowEvent::MouseWheel { delta, .. } => {
                    use winit::event::MouseScrollDelta as Msd;
                    let (dx, dy) = match delta {
                        Msd::LineDelta(x, y) => (*x, *y),
                        Msd::PixelDelta(p) => (p.x as f32 / 40.0, p.y as f32 / 40.0),
                    };
                    let mut scrolled = false;
                    if dx != 0.0 || dy != 0.0 {
                        if let (Some((x, y)), Some(ui)) =
                            (self.cursor_pos, self.world.ui.borrow_mut().as_mut())
                        {
                            scrolled |= ui.on_mouse_wheel(dx, dy, x as f32, y as f32);
                        }
                    }
                    // Съеденное ScrollView'ом колесо не доходит до игры
                    // (в режиме Ui; GameAndUi — параллельно, как клики).
                    if scrolled && self.world.ui_input_mode == crate::world::UiInputMode::Ui {
                        return;
                    }
                }
                // Текстовый ввод (TextInput): Ime Commit уходит в рантайм
                // с текстовым фокусом (остальные — no-op). Поглощение по
                // режиму, как у навигации.
                WindowEvent::Ime(winit::event::Ime::Commit(text)) => {
                    let mut typed = false;
                    if let Some(ui) = self.world.ui.borrow_mut().as_mut() {
                        typed |= ui.on_text_input(text);
                    }
                    if typed && self.world.ui_input_mode == crate::world::UiInputMode::Ui {
                        return;
                    }
                }
                _ => {}
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                if let Some(editor)=&mut self.editor{editor.session.restore_clean_prefab_before_quit(&mut self.world);}
                // Страж мультисценности: грязная сцена не закрывается молча —
                // модалка «Сохранить / Не сохранять / Отмена» (guard_ui).
                // В Play правки временные (снимок их откатит) — выходим как
                // раньше, без вопросов.
                if !self.world.playing
                    && self.editor.as_ref().is_some_and(|e| e.session.any_dirty())
                {
                    if let Some(editor) = &mut self.editor {
                        editor.session.pending_guard = Some(PendingGuard {
                            action: GuardAction::Quit,
                        });
                    }
                    return;
                }
                // `.gui` живёт отдельно от Play-снимка мира: страж нужен и в Play.
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.session.any_ui_dirty())
                {
                    if let Some(editor) = &mut self.editor {
                        editor.session.ui_close_pending =
                            Some(crate::editor::UiCloseAction::Quit);
                    }
                    return;
                }
                // Финальное сохранение настроек (этап 27): окно ещё живо —
                // размер/позиция снимаются отсюда, а не из троттлинга.
                self.player_autosave();
                self.persist_player_window_mode();
                self.sync_settings();
                self.render = None; // Drop отправит Exit и дождётся потока
                event_loop.exit();
            }
            WindowEvent::Destroyed => self.render = None,
            // Первая активация после старта в fullscreen: повторный
            // set_fullscreen перезванивает MarkFullscreenWindow на уже
            // активном окне — shell убирает панель задач за окно (на
            // неактивном свежесозданном окне он игнорируется — отсюда
            // чёрная полоса поверх стартового fullscreen).
            WindowEvent::Focused(true) => {
                if self.startup_fullscreen_pending {
                    self.startup_fullscreen_pending = false;
                    if let Some(window) = &self.window {
                        window.set_fullscreen(None);
                        window.set_fullscreen(Some(match self.window_mode {
                            crate::window_mode::WindowMode::Exclusive => {
                                match window.current_monitor().and_then(|m| {
                                    let sel = if self.mode == Mode::Player {
                                        self.player_cfg.video_mode
                                    } else {
                                        self.settings.window.video_mode
                                    };
                                    crate::window_mode::pick_video_mode(m.video_modes(), sel)
                                }) {
                                    Some(vm) => winit::window::Fullscreen::Exclusive(vm),
                                    None => {
                                        self.window_mode =
                                            crate::window_mode::WindowMode::Fullscreen;
                                        winit::window::Fullscreen::Borderless(None)
                                    }
                                }
                            }
                            _ => winit::window::Fullscreen::Borderless(None),
                        }));
                    }
                }
            }
            // Модификаторы: нужен Shift для Ctrl+Shift+O и Shift+P.
            WindowEvent::ModifiersChanged(mods) => {
                self.mods = mods.state();
            }
            WindowEvent::Resized(size) => {
                if let Some(render) = &self.render {
                    render.send(Job::Resize(size.width, size.height));
                }
                // Кадр под новый размер не ждёт круга «present →
                // request_redraw»: при драге границы WM_SIZE прилетает на
                // каждый тик мыши, и картинка успевает отстать от рамки на
                // полный конвейер. Рендер-поток дренирует канал и кодирует
                // только самый свежий кадр (coalesce) — очередь не растёт.
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            }
            // Смена DPI (перетаскивание окна между мониторами, смена
            // масштаба ОС): физический размер может не измениться, но
            // буфер нужно переконфигурировать под новый scale_factor.
            WindowEvent::ScaleFactorChanged { .. } => {
                if let (Some(render), Some(window)) = (&self.render, &self.window) {
                    let size = window.inner_size();
                    render.send(Job::Resize(size.width, size.height));
                    window.request_redraw();
                }
            }
            WindowEvent::KeyboardInput {
                event:
                    KeyEvent {
                        logical_key: key,
                        physical_key,
                        state,
                        repeat,
                        ..
                    },
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                // Плеер: Esc идёт в play_key наравне с редактором — первый
                // (при захвате) отпускает курсор, второй выходит из игры.
                // Захват клавиши окном «Ввод»: нажатие становится привязкой,
                // событие съедается целиком (Esc внутри — отмена захвата).
                if self.input_capture_key(pressed, repeat, physical_key, &key) {
                    return;
                }
                // Play (этап 21): игровой ввод по PhysicalKey (раскладка не
                // важна), карта .geim; из хоткеев в Play — F5/F6/F10/F1 по
                // карте ребиндимых и Esc (см. play_key). Редакторские
                // Ctrl-команды и пауза по Space мимо — Ctrl это приседание.
                if self.world.playing {
                    if repeat && self.world.vehicle_hud_owns_navigation() {
                        return;
                    }
                    // Клавиатурная навигация UI (Этап 4.4, docs/ui.md):
                    // Tab/стрелки двигают фокус по кнопкам, Enter/Space
                    // активируют. Общий путь с геймпадом — ui_nav_dispatch.
                    if pressed {
                        if let Some(nav) = ui_nav_key(&physical_key, self.mods.shift_key()) {
                            if ui_nav_dispatch(&mut self.world, nav) {
                                return;
                            }
                        }
                    }
                    self.play_key(pressed, physical_key, &key);
                    return;
                }
                // Редакторские хоткеи по карте (ребиндимые, editor_hotkeys):
                // аккорд = физический код + текущие модификаторы, exact-match.
                // Зажатые аккорды копятся в held-сете (полёт камеры спрашивает
                // их в frame()); отпускание чистит по привязке целиком.
                if let PhysicalKey::Code(code) = physical_key {
                    let chord = crate::editor_hotkeys::Chord::key(
                        code,
                        self.mods.control_key(),
                        self.mods.shift_key(),
                        self.mods.alt_key(),
                    );
                    if pressed {
                        self.held_chords.insert(chord);
                    } else {
                        self.held_chords.retain(|c| c.key != chord.key);
                    }
                    if pressed {
                        // Esc — жёстко, вне карты (безопасность): захват
                        // курсора, попап ленты, attach-pick. Выхода из
                        // приложения нет — крестик окна/CloseRequested.
                        if key == winit::keyboard::Key::Named(winit::keyboard::NamedKey::Escape)
                        {
                            self.viewport_esc();
                            return;
                        }
                        if self.camera_gesture == Some(CameraGesture::Fly) && self.is_flight_chord(chord) {
                            self.rmb_dragged = self.rmb_dragged.max(CLICK_MAX_DELTA + 1.0);
                            return;
                        }
                        if self.dispatch_editor_chord(chord) {
                            return;
                        }
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                // Захват кнопки окном «Ввод» — первым: нажатие становится
                // привязкой, мимо идти не должно.
                if self.input_capture_mouse(state == ElementState::Pressed, button) {
                    return;
                }
                // Play: любая кнопка мыши — игровая (привязки карты ввода;
                // fire по ЛКМ из карты, хардкода больше нет). Выбор/орбита
                // ниже в Play всё равно отключены.
                if self.world.playing {
                    self.input
                        .manager
                        .set_mouse(button, state == ElementState::Pressed);
                } else if state == ElementState::Pressed {
                    // Мышиные аккорды редактора (ребиндимые): MouseBack и т.п.
                    let chord = crate::editor_hotkeys::Chord::mouse(
                        button,
                        self.mods.control_key(),
                        self.mods.shift_key(),
                        self.mods.alt_key(),
                    );
                    if self.dispatch_editor_chord(chord) {
                        return;
                    }
                }
                if !self.world.playing && button == MouseButton::Left {
                    if state.is_pressed() && self.mods.alt_key() && self.grab == Grab::None {
                        if let Some(window) = self.window.clone() {
                            Self::capture_cursor(&window,self);
                            if self.grab != Grab::None { self.camera_gesture = Some(CameraGesture::Orbit); }
                        }
                        return;
                    }
                    if !state.is_pressed() && self.camera_gesture == Some(CameraGesture::Orbit) {
                        self.finish_editor_gesture(); return;
                    }
                }
                // During a captured gesture, other buttons must not pick, paint or steal the capture.
                if !self.world.playing && self.camera_gesture.is_some()
                    && (button != MouseButton::Right || self.camera_gesture == Some(CameraGesture::Orbit)) { return; }
                match button {
                // Средняя кнопка — панорама (этап 8): зажатие запоминает
                // точку старта, дельты CursorMoved едут в pan_camera.
                MouseButton::Middle => match state {
                    ElementState::Pressed => {
                        if self.world.playing { return; }
                        self.pan_last = self.cursor_pos.or_else(|| {
                            self.window.as_ref().map(|w| {
                                let s = w.inner_size();
                                (s.width as f64 * 0.5, s.height as f64 * 0.5)
                            })
                        });
                    }
                    ElementState::Released => self.pan_last = None,
                },
                // ПКМ (этап 30c): hold-жест РЕДАКТОРА (вне Play). Нажатие
                // запоминает точку (прицел меню) и захватывает курсор;
                // удержание с движением — орбита; отпускание с малой дельтой
                // — контекст-меню объекта под курсором (как в Unity 6+).
                // В Play ПКМ — игровая кнопка (aim в карте ввода): захвата
                // нет, иначе правый клик по меню снова лочил бы мышь.
                MouseButton::Right => match state {
                    ElementState::Pressed => {
                        // Точка клика — ДО захвата: Locked обнуляет cursor_pos.
                        self.rmb_press = self.cursor_pos.or_else(|| {
                            self.window.as_ref().map(|w| {
                                let s = w.inner_size();
                                (s.width as f64 * 0.5, s.height as f64 * 0.5)
                            })
                        });
                        self.rmb_dragged = 0.0;
                        if self.grab == Grab::None && !self.world.playing {
                            if let Some(window) = self.window.clone() {
                                Self::capture_cursor(&window, self);
                                if self.grab != Grab::None {
                                    self.camera_gesture = Some(if self.mods.alt_key() { CameraGesture::Dolly } else { CameraGesture::Fly });
                                }
                            }
                        }
                    }
                    ElementState::Released => {
                        if self.grab != Grab::None {
                            // Клик без движения (порог как у ЛКМ-рамки) вне
                            // Play — контекст-меню под точкой нажатия.
                            if self.camera_gesture == Some(CameraGesture::Fly) && self.rmb_dragged <= CLICK_MAX_DELTA && !self.world.playing {
                                if let (Some(editor), Some(window)) =
                                    (&mut self.editor, self.window.clone())
                                {
                                    let size = window.inner_size();
                                    let pos = self.rmb_press.map_or_else(
                                        || ((size.width / 2) as f32, (size.height / 2) as f32),
                                        |(x, y)| (x as f32, y as f32),
                                    );
                                    editor.session.open_context_menu(
                                        &mut self.world,
                                        pos,
                                        (size.width, size.height),
                                    );
                                }
                            }
                            // В Play захвата по ПКМ нет (кнопка игры), а
                            // захват входа в Play отпусканием ПКМ не трогаем
                            // — release здесь только для hold-жеста редактора.
                            if !self.world.playing { self.finish_editor_gesture(); }
                        }
                        self.rmb_press = None;
                        self.rmb_dragged = 0.0;
                    }
                },
                // ЛКМ — только жест выбора: короткий клик выбирает объект
                // под курсором, камера не трогается (крутится ПКМ).
                // В Play ЛКМ — игровая кнопка (привязки карты ввода, общий
                // фид выше), выбор отключён.
                // В режиме кисти (П5b) ЛКМ красит вершины — выбор мычит.
                MouseButton::Left => match state {
                    ElementState::Pressed => {
                        if !self.world.playing {
                            if let (Some(editor), Some(window)) =
                                (&mut self.editor, self.window.as_ref())
                            {
                            if editor.session.tool == crate::editor::Tool::Brush {
                                let size = window.inner_size();
                                let click = self.cursor_pos.unwrap_or_else(|| {
                                    let s = window.inner_size();
                                    (s.width as f64 * 0.5, s.height as f64 * 0.5)
                                });
                                editor.session.brush_press(
                                    &mut self.world,
                                    (click.0 as f32, click.1 as f32),
                                    (size.width, size.height),
                                );
                                return;
                            }
                            // Расселение (Э1): кисть кустов сажает на поле
                            // выделенного объекта; ЛКМ съедается всегда.
                            if editor.session.tool == crate::editor::Tool::Scatter {
                                let size = window.inner_size();
                                let click = self.cursor_pos.unwrap_or_else(|| {
                                    let s = window.inner_size();
                                    (s.width as f64 * 0.5, s.height as f64 * 0.5)
                                });
                                editor.session.grass_press(
                                    &mut self.world,
                                    (click.0 as f32, click.1 as f32),
                                    (size.width, size.height),
                                );
                                return;
                            }
                            // Жест выбора (25b): точка старта рамки.
                            self.click_origin = Some(match self.cursor_pos {
                                Some(p) => p,
                                None => {
                                    let s = self.window.as_ref().map_or((0.0, 0.0), |w| {
                                        let s = w.inner_size();
                                        (s.width as f64 * 0.5, s.height as f64 * 0.5)
                                    });
                                    s
                                }
                            });
                            self.click_delta = 0.0;
                            // Хвост прошлой рамки не переживёт новый жест.
                            editor.session.box_select = None;
                            }
                        }
                    }
                    ElementState::Released => {
                        if !self.world.playing {
                            // Кисть (П5b): завершение мазка — undo-команда.
                            if let Some(editor) = &mut self.editor {
                                editor.session.brush_release(&self.world);
                                // Расселение (Э1): завершение мазка кустов.
                                editor.session.grass_release(&mut self.world);
                            }
                            if let (Some(origin), Some(window)) =
                                (self.click_origin.take(), self.window.clone())
                            {
                                if self.click_delta <= CLICK_MAX_DELTA {
                                    self.finish_click(window, origin);
                                } else if let Some(editor) = &mut self.editor {
                                    // Рамка box-select (этап 25b): выделить всё,
                                    // чья проекция попала в прямоугольник жеста.
                                    if let Some(((x0, y0), (x1, y1))) =
                                        editor.session.box_select.take()
                                    {
                                        let size = window.inner_size();
                                        let add = self.mods.shift_key();
                                        editor.session.finish_box_select(
                                            &mut self.world,
                                            size.width as f32,
                                            size.height as f32,
                                            (x0, y0),
                                            (x1, y1),
                                            add,
                                        );
                                    }
                                }
                            }
                        }
                    }
                },
                _ => {}
                }
            }
            ,
            // Колесо — приближение/отдаление вдоль взгляда (этап 8). Над
            // панелями колесо гейтится (ui_rects, этап 30b), над вьюпортом
            // доходит всегда. В Play шаг колеса — игровая привязка
            // (WheelUp/WheelDown из карты ввода), камера не зумится.
            // Аккорды колеса (ребиндимые): дефолт Ctrl+Wheel — радиус кисти
            // (инструмент «Расселение»); действие съедает шаг только в нём,
            // иначе шаг уходит в Play-привязку или зум камеры (как раньше).
            WindowEvent::MouseWheel { delta, .. } => {
                let units = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                };
                // Захват колеса окном «Ввод»/«Настройки» — до Play-фида и зума.
                if self.input_capture_wheel(units > 0.0) {
                    return;
                }
                if !self.world.playing && units != 0.0 {
                    let chord = crate::editor_hotkeys::Chord::wheel(
                        units > 0.0,
                        self.mods.control_key(),
                        self.mods.shift_key(),
                        self.mods.alt_key(),
                    );
                    if self.dispatch_editor_chord(chord) {
                        return;
                    }
                }
                if self.world.playing {
                    if units > 0.0 {
                        self.input.manager.wheel(true);
                    } else if units < 0.0 {
                        self.input.manager.wheel(false);
                    }
                } else {
                    if self.camera_gesture == Some(CameraGesture::Fly) && !self.mods.alt_key() {
                        if let Some(editor) = &mut self.editor {
                            let cam = &mut editor.session.editor_cam;
                            cam.speed = (cam.speed * 1.25f32.powf(units.clamp(-32.0,32.0))).clamp(0.05,1000.0);
                        }
                        self.rmb_dragged = self.rmb_dragged.max(CLICK_MAX_DELTA + 1.0);
                    } else if self.camera_gesture.is_none() && units != 0.0 {
                        self.world.begin_editor_navigation();
                        if self.world.is_editor_orthographic() { self.world.dolly_editor(-units * 0.18); }
                        else { self.world.zoom_camera(units * ZOOM_UNITS_PER_STEP); }
                    }
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                // Позиция свободного курсора: жесты ЛКМ, панорама СКМ,
                // кисть. При Locked он зажат в точке и молчит.
                let prev_cursor = self.cursor_pos;
                if self.grab != Grab::Locked {
                    self.cursor_pos = Some((position.x, position.y));
                }
                // Дельта жеста ЛКМ без захвата (рамка box-select, этап 25b):
                // порог отличает клик от рамки, текущий угол едет в сессию.
                if self.grab == Grab::None && self.click_origin.is_some() {
                    if let Some(prev) = prev_cursor {
                        self.click_delta +=
                            (position.x - prev.0).abs() + (position.y - prev.1).abs();
                    }
                    if self.click_delta > CLICK_MAX_DELTA {
                        if let (Some(origin), Some(editor)) =
                            (self.click_origin, self.editor.as_mut())
                        {
                            editor.session.box_select = Some((
                                (origin.0 as f32, origin.1 as f32),
                                (position.x as f32, position.y as f32),
                            ));
                        }
                    }
                }
                // Мазок кисти (П5b): декали по мировому отрезку от прошлого
                // попадания до нового; без активного жеста кисти — no-op.
                // Расселение (Э1) — жест кустов по тому же отрезку.
                if self.grab == Grab::None {
                    if let (Some(editor), Some(window)) = (&mut self.editor, self.window.as_ref()) {
                        let size = window.inner_size();
                        editor.session.brush_move(
                            &mut self.world,
                            (position.x as f32, position.y as f32),
                            (size.width, size.height),
                        );
                        editor.session.grass_move(
                            &mut self.world,
                            (position.x as f32, position.y as f32),
                            (size.width, size.height),
                        );
                    }
                }
                // Панорама (этап 8): драг с зажатой средней кнопкой. Эктанный
                // Y растёт вниз, «вперёд» камеры — при тяге вниз (сцена
                // следует за курсором); масштаб фиксированный, юнит/px.
                if let Some(last) = self.pan_last.take() {
                    let (dx, dy) = (position.x - last.0, position.y - last.1);
                    self.pan_last = Some((position.x, position.y));
                    let height = self.window.as_ref().map(|w| w.inner_size().height).unwrap_or(1);
                    self.world.pan_editor_pixels(dx as f32, dy as f32, height as f32);
                }
                // Дельты для камеры — только в фолбэке Confined: основной
                // путь (Locked) берёт дельты из raw input.
                if self.grab == Grab::Confined {
                    if let Some(last) = self.cursor_last {
                        let (dx, dy) = (position.x - last.0, position.y - last.1);
                        self.mouse_delta.0 += dx;
                        self.mouse_delta.1 += dy;
                        self.click_delta += dx.abs() + dy.abs();
                        // Путь жеста ПКМ (клик vs орбита, этап 30c).
                        self.rmb_dragged += dx.abs() + dy.abs();
                    }
                    self.cursor_last = Some((position.x, position.y));
                }
            }
            WindowEvent::Focused(false) => {
                self.pan_last = None;
                // Alt-tab при захваченной камере: ОС уже сняла зажим —
                // синхронизируем состояние, иначе курсор останется скрытым.
                if self.grab != Grab::None {
                    if let Some(window) = self.window.clone() {
                        Self::release_cursor(&window, self);
                    }
                }
            }
            WindowEvent::RedrawRequested => {
                // Кастомный курсор: добиваем отложенные (декод + create с
                // ActiveEventLoop), поставленные нодой ui-set-cursor в прошлом
                // кадре — apply ниже поднимет из кеша.
                self.cursor.ensure(event_loop);
                self.frame();
                // Нода «Выйти из приложения» (quit-app) из графа: плеер
                // закрывается штатным путём (как CloseRequested — autosave
                // сейвов, синк настроек, Drop рендера); в редакторе из Play
                // — стоп Play (как Application.Quit в редакторе: случайный
                // клик по «Выход» в тестируемом меню не должен ронять
                // редактор с несохранённой сценой).
                if std::mem::take(&mut self.world.quit_request) {
                    if self.editor.is_some() {
                        self.world.stop_play();
                    } else {
                        self.player_autosave();
                        self.sync_settings();
                        self.render = None; // Drop отправит Exit и дождётся потока
                        event_loop.exit();
                    }
                }
                // Кнопка «✕» кастомного кэпшена (рамлесс): ViewportCommand::
                // Close только ставит флаг close_requested (egui-winit окно
                // не закрывает) — закрываем сами, тем же путём, что и
                // обработчик CloseRequested выше.
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.ctx.input(|i| i.viewport().close_requested()))
                {
                    if let Some(editor)=&mut self.editor{editor.session.restore_clean_prefab_before_quit(&mut self.world);}
                    if self.editor.as_ref().is_some_and(|e| crate::editor::save_prompt::pending(&e.session)) {
                        if let Some(editor) = &self.editor {
                            editor.ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                    } else if !self.world.playing
                        && self.editor.as_ref().is_some_and(|e| e.session.any_dirty())
                    {
                        if let Some(editor) = &mut self.editor {
                            editor.session.pending_guard = Some(PendingGuard {
                                action: GuardAction::Quit,
                            });
                            // Отменяем закрытие виьюпорта: без CancelClose
                            // флаг close_requested висел бы вечно и модалка
                            // всплывала каждый кадр.
                            editor
                                .ctx
                                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                    } else if self
                        .editor
                        .as_ref()
                        .is_some_and(|e| e.session.any_ui_dirty())
                    {
                        if let Some(editor) = &mut self.editor {
                            editor.session.ui_close_pending =
                                Some(crate::editor::UiCloseAction::Quit);
                            editor
                                .ctx
                                .send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        }
                    } else {
                        self.sync_settings();
                        self.render = None; // Drop отправит Exit и дождётся потока
                        event_loop.exit();
                    }
                }
                // Модалка стража решена выходом («Сохранить»/«Не сохранять»
                // при закрытии окна) — завершаемся тем же путём, что и
                // штатный CloseRequested.
                if self
                    .editor
                    .as_ref()
                    .is_some_and(|e| e.session.quit_confirmed)
                {
                    self.sync_settings();
                    self.render = None;
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    /// Сырые дельты мыши (raw input): единственный живой источник, когда
    /// курсор зажат в точке (Windows зажимает его ClipCursor'ом в пиксель).
    fn device_event(
        &mut self,
        _loop: &ActiveEventLoop,
        _id: winit::event::DeviceId,
        event: DeviceEvent,
    ) {
        if let (Grab::Locked, DeviceEvent::MouseMotion { delta: (dx, dy) }) = (self.grab, event) {
            self.mouse_delta.0 += dx;
            self.mouse_delta.1 += dy;
            self.click_delta += dx.abs() + dy.abs();
            // Путь жеста ПКМ (клик vs орбита, этап 30c).
            self.rmb_dragged += dx.abs() + dy.abs();
        }
    }
}

/// Стартовая сцена проекта в плеере (Б1): GRAPHON_SCENE сильнее (его
/// обрабатывает World::new), дальше uid-ссылка start_scene, путь — фолбэк.
/// Не задана — остаётся сцена по умолчанию мира (demo.ges), с предупреждением.
/// Публична: player_smoke тот же путь выбора сцены, что и плеер.
pub fn load_start_scene(world: &mut World) {
    if std::env::var("GRAPHON_SCENE").is_ok() {
        return;
    }
    // Loose-мод: свой startup_scene приоритетнее start_scene проекта.
    // Ошибка не фатальна — ниже остаётся обычный путь project.gproj.
    if let Some(rel) = crate::mods::startup_scene() {
        let file = crate::project::scene_file_path(&rel);
        match crate::scene::SceneData::load(&file, &world.assets) {
            Ok(scene) => {
                world.replace_with_scene(&scene);
                world.scene_path = file.clone();
                log::info!("плеер: стартовая сцена мода — {file}");
                return;
            }
            Err(e) => log::warn!("плеер: стартовая сцена мода «{rel}»: {e} — старт проекта"),
        }
    }
    let Some(r) = world.project.start_scene.clone() else {
        log::warn!(
            "плеер: стартовая сцена не задана в project.gproj — запускается сцена по умолчанию ({})",
            world.scene_path
        );
        return;
    };
    let Some(path) = crate::project::resolve_scene_path(&r, &world.assets) else {
        log::warn!(
            "плеер: стартовая сцена — пустая ссылка, сцена по умолчанию ({})",
            world.scene_path
        );
        return;
    };
    let file = crate::project::scene_file_path(&path);
    match crate::scene::SceneData::load(&file, &world.assets) {
        Ok(scene) => {
            world.replace_with_scene(&scene);
            world.scene_path = file.clone();
            log::info!("плеер: стартовая сцена — {file}");
        }
        Err(e) => {
            world.scene_load_error = Some(format!("{file}: {e}"));
            log::warn!("плеер: стартовая сцена не загрузилась ({e}) — сцена по умолчанию");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rumble: конверсия 0..1 → u16 магнитуда (границы и зажим).
    #[test]
    fn rumble_magnitude_maps_unit_interval() {
        assert_eq!(super::rumble_magnitude(0.0), 0);
        assert_eq!(super::rumble_magnitude(1.0), u16::MAX);
        assert_eq!(super::rumble_magnitude(0.5), 32768);
        assert_eq!(super::rumble_magnitude(2.0), u16::MAX, "зажим сверху");
        assert_eq!(super::rumble_magnitude(-1.0), 0, "зажим снизу");
    }

    /// Б1: data/ рядом с exe — корень данных найден; без data/ — None
    /// (плеер тогда работает только со смоук-оверрайдами путей).
    #[test]
    fn data_root_resolution() {
        let tmp = std::env::temp_dir().join(format!("graphon_droot_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(resolve_data_root(&tmp).is_none(), "data/ нет — None");
        std::fs::create_dir(tmp.join("data")).unwrap();
        assert_eq!(
            resolve_data_root(&tmp).as_deref(),
            Some(tmp.join("data").as_path())
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Э4 сейвов: новые поля player.cfg выключены по умолчанию и читаются
    /// из YAML (старые конфиги без секций не ломаются).
    #[test]
    fn player_cfg_save_fields_default_off_and_parse() {
        let cfg: PlayerCfg = serde_yaml_ng::from_str("fullscreen: true\nvsync: true\n").unwrap();
        assert!(!cfg.autosave_on_exit);
        assert!(!cfg.continue_last_save);
        let cfg: PlayerCfg =
            serde_yaml_ng::from_str("autosave_on_exit: true\ncontinue_last_save: true\n").unwrap();
        assert!(cfg.autosave_on_exit);
        assert!(cfg.continue_last_save);
    }

    /// Режимы окна: старые player.cfg (legacy fullscreen) читаются в
    /// WindowMode, новое поле mode приоритетнее.
    #[test]
    fn player_cfg_window_mode_legacy_and_new() {
        use crate::window_mode::WindowMode;
        // Старый конфиг: fullscreen=true → borderless Fullscreen.
        let cfg: PlayerCfg = serde_yaml_ng::from_str("fullscreen: true\n").unwrap();
        assert_eq!(cfg.mode, None);
        assert_eq!(cfg.effective_mode(), WindowMode::Fullscreen);
        let cfg: PlayerCfg = serde_yaml_ng::from_str("fullscreen: false\n").unwrap();
        assert_eq!(cfg.effective_mode(), WindowMode::Windowed);
        // Новый конфиг: mode приоритетнее legacy-флага.
        let cfg: PlayerCfg =
            serde_yaml_ng::from_str("fullscreen: false\nmode: exclusive\n").unwrap();
        assert_eq!(cfg.effective_mode(), WindowMode::Exclusive);
        // Сериализация: mode пишется, legacy fullscreen — нет.
        let mut cfg = PlayerCfg::default();
        cfg.mode = Some(WindowMode::Borderless);
        let text = serde_yaml_ng::to_string(&cfg).unwrap();
        assert!(text.contains("mode:"), "{text}");
        assert!(!text.contains("fullscreen"), "{text}");
    }

    /// Б5: вшитая иконка окна декодируется (в репозитории лежит рабочий
    /// .ico — иначе окно молча остаётся с системной иконкой).
    #[test]
    fn window_icon_bytes_decode() {
        let img = image::load_from_memory(WINDOW_ICON_ICO).expect("иконка декодируется");
        assert_eq!((img.width(), img.height()), (256, 256));
        assert!(window_icon().is_some(), "winit Icon собирается");
    }
}

/// Общий путь навигационной клавиши UI (Этап 4.4/4.9: клавиатура и геймпад
/// идут сюда одинаково). Поглощение по режиму: Ui — навигация съедается
/// целиком (игра ввода не видит); GameAndUi — параллельно без поглощения,
/// активация без фокуса не съедается (пробел/Enter — клавиши игры).
/// true — вызывающему делать return.
pub(crate) fn ui_nav_dispatch(world: &mut World, nav: graphon_ui::UiNavKey) -> bool {
    // Vehicle menu uses the named InputMap actions, not global widget focus.
    if world.vehicle_hud_owns_navigation() {
        return false;
    }
    let activate = matches!(
        nav,
        graphon_ui::UiNavKey::Enter | graphon_ui::UiNavKey::Space
    );
    // Редактирующие клавиши (TextInput) — в UI только при активном
    // текстовом фокусе; иначе они остаются игре (GameAndUi) и не
    // съедаются вхолостую (Ui).
    let edit_key = matches!(
        nav,
        graphon_ui::UiNavKey::Backspace
            | graphon_ui::UiNavKey::Delete
            | graphon_ui::UiNavKey::Home
            | graphon_ui::UiNavKey::End
    );
    let mut ui = world.ui.borrow_mut();
    if let Some(rt) = ui.as_mut() {
        let editing = rt.has_text_edit();
        if editing || (!edit_key && !(activate && !rt.has_focus())) {
            rt.on_key(nav);
            if world.ui_input_mode == crate::world::UiInputMode::Ui {
                return true;
            }
        }
    }
    false
}

/// Геймпад-навигация UI (Этап 4.9): gilrs → UiNavKey. Кнопки: DPad — стрелки,
/// South (A/Cross) — Enter (подтвердить). Левый стик — 8-way: квантование
/// по порогу 0.5 (доминантная ось), автоповтор своим таймером (у осей в
/// gilrs повторов нет — ButtonRepeated только у кнопок). Геймплейный ввод
/// (оси/триггеры в InputManager) — волна 4.14, помпа рядом в app.rs;
/// rumble — отдельной задачей (выход на устройство в движке не заведён).
mod pad_nav {
    use graphon_ui::UiNavKey;
    use std::time::{Duration, Instant};

    /// Задержка/период автоповтора стика (как у клавиатурных повторов ОС).
    const REPEAT_DELAY: Duration = Duration::from_millis(400);
    const REPEAT_RATE: Duration = Duration::from_millis(120);
    /// Порог квантования стика; ниже — мёртвая зона.
    const THRESHOLD: f32 = 0.5;

    /// Кнопка геймпада → клавиша навигации. East/North/Start не маппим:
    /// «отмена/меню» — конвенции игры, в навигацию UI не входят.
    pub(super) fn pad_button_nav(b: gilrs::Button) -> Option<UiNavKey> {
        Some(match b {
            gilrs::Button::DPadUp => UiNavKey::ArrowUp,
            gilrs::Button::DPadDown => UiNavKey::ArrowDown,
            gilrs::Button::DPadLeft => UiNavKey::ArrowLeft,
            gilrs::Button::DPadRight => UiNavKey::ArrowRight,
            gilrs::Button::South => UiNavKey::Enter,
            _ => return None,
        })
    }

    /// Аналоговая кнопка-триггер → соответствующая ось (XInput: значение
    /// 0..1 летит в ButtonChanged, а не в AxisChanged — маппим на LeftZ/
    /// RightZ, чтобы `PadAxisLeftZ` работал и с кнопочным вариантом).
    pub(super) fn trigger_axis(b: gilrs::Button) -> Option<gilrs::Axis> {
        Some(match b {
            gilrs::Button::LeftTrigger2 => gilrs::Axis::LeftZ,
            gilrs::Button::RightTrigger2 => gilrs::Axis::RightZ,
            _ => return None,
        })
    }

    /// Квантование стика в 8-way: доминантная ось выше порога; диагональ
    /// отдаёт одну клавишу (доминантную) — простое поведение без циклов.
    fn stick_dir(x: f32, y: f32) -> Option<UiNavKey> {
        if x.abs() < THRESHOLD && y.abs() < THRESHOLD {
            return None;
        }
        Some(if x.abs() >= y.abs() {
            if x > 0.0 {
                UiNavKey::ArrowRight
            } else {
                UiNavKey::ArrowLeft
            }
        // gilrs: +Y стика — вниз (как у геймпадов).
        } else if y > 0.0 {
            UiNavKey::ArrowDown
        } else {
            UiNavKey::ArrowUp
        })
    }

    /// Состояние повтора стика: смена направления — немедленный «выстрел»,
    /// удержание — повторы по таймеру, провал в мёртвую зону — сброс.
    pub(super) struct PadStick {
        held: Option<UiNavKey>,
        next_repeat: Instant,
    }

    impl PadStick {
        pub(super) fn new() -> Self {
            Self {
                held: None,
                next_repeat: Instant::now(),
            }
        }

        /// Some — навигация к этому вызову; None — тишина/мёртвая зона.
        pub(super) fn feed(&mut self, x: f32, y: f32, now: Instant) -> Option<UiNavKey> {
            match stick_dir(x, y) {
                Some(d) if self.held != Some(d) => {
                    self.held = Some(d);
                    self.next_repeat = now + REPEAT_DELAY;
                    Some(d)
                }
                Some(d) if now >= self.next_repeat => {
                    self.next_repeat = now + REPEAT_RATE;
                    Some(d)
                }
                Some(_) => None,
                None => {
                    self.held = None;
                    None
                }
            }
        }
    }
}

/// Маппинг физических клавиш на клавиши навигации UI (Этап 4.4): раскладка
/// не важна (PhysicalKey, как у игрового ввода); Shift+Tab — назад.
/// Вибрация геймпада: ff-эффект gilrs (сильный = низкочастотный мотор,
/// слабый = высокочастотный) длительностью seconds на падах ids. Пады без
/// ff уже отфильтрованы вызывающим. Ошибки устройства — тихий no-op.
fn fire_pad_rumble(
    g: &mut gilrs::Gilrs,
    ids: &[gilrs::GamepadId],
    req: crate::world::PadRumbleRequest,
) {
    use gilrs::ff::{BaseEffect, BaseEffectType, EffectBuilder, Replay, Ticks};
    if ids.is_empty() || req.seconds <= 0.0 {
        return;
    }
    let play_for = Ticks::from_ms((req.seconds * 1000.0).round().max(1.0) as u32);
    let scheduling = Replay {
        after: Ticks::from_ms(0),
        play_for,
        with_delay: Ticks::from_ms(0),
    };
    let effect = EffectBuilder::new()
        .add_effect(BaseEffect {
            kind: BaseEffectType::Strong {
                magnitude: rumble_magnitude(req.strong),
            },
            scheduling,
            envelope: Default::default(),
        })
        .add_effect(BaseEffect {
            kind: BaseEffectType::Weak {
                magnitude: rumble_magnitude(req.weak),
            },
            scheduling,
            envelope: Default::default(),
        })
        .gamepads(ids)
        .finish(g);
    match effect {
        Ok(eff) => {
            if let Err(e) = eff.play() {
                log::warn!("геймпад: вибрация не запустилась: {e}");
            }
        }
        Err(e) => log::warn!("геймпад: эффект вибрации не собрался: {e}"),
    }
}

/// 0..1 → u16 магнитуда мотора (0..=65535).
fn rumble_magnitude(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * u16::MAX as f32).round() as u16
}

fn ui_nav_key(physical: &PhysicalKey, shift: bool) -> Option<graphon_ui::UiNavKey> {
    use winit::keyboard::KeyCode;
    let PhysicalKey::Code(code) = physical else {
        return None;
    };
    Some(match code {
        KeyCode::Tab => {
            if shift {
                graphon_ui::UiNavKey::BackTab
            } else {
                graphon_ui::UiNavKey::Tab
            }
        }
        KeyCode::ArrowDown => graphon_ui::UiNavKey::ArrowDown,
        KeyCode::ArrowUp => graphon_ui::UiNavKey::ArrowUp,
        KeyCode::ArrowLeft => graphon_ui::UiNavKey::ArrowLeft,
        KeyCode::ArrowRight => graphon_ui::UiNavKey::ArrowRight,
        KeyCode::Enter | KeyCode::NumpadEnter => graphon_ui::UiNavKey::Enter,
        KeyCode::Space => graphon_ui::UiNavKey::Space,
        // Редактирование TextInput: хост шлёт их в UI только при активном
        // текстовом фокусе (ui_nav_dispatch смотрит has_text_edit).
        KeyCode::Backspace => graphon_ui::UiNavKey::Backspace,
        KeyCode::Delete => graphon_ui::UiNavKey::Delete,
        KeyCode::Home => graphon_ui::UiNavKey::Home,
        KeyCode::End => graphon_ui::UiNavKey::End,
        _ => return None,
    })
}

#[cfg(test)]
mod pad_nav_tests {
    use super::pad_nav::*;
    use graphon_ui::UiNavKey as K;

    /// DPad — стрелки, South — Enter; прочие кнопки (East/Start/триггеры) —
    /// не навигация (конвенции игры, 4.9).
    #[test]
    fn pad_button_maps_to_nav_keys() {
        assert_eq!(pad_button_nav(gilrs::Button::DPadUp), Some(K::ArrowUp));
        assert_eq!(pad_button_nav(gilrs::Button::DPadDown), Some(K::ArrowDown));
        assert_eq!(pad_button_nav(gilrs::Button::DPadLeft), Some(K::ArrowLeft));
        assert_eq!(
            pad_button_nav(gilrs::Button::DPadRight),
            Some(K::ArrowRight)
        );
        assert_eq!(pad_button_nav(gilrs::Button::South), Some(K::Enter));
        assert_eq!(pad_button_nav(gilrs::Button::East), None);
        assert_eq!(pad_button_nav(gilrs::Button::Start), None);
        assert_eq!(pad_button_nav(gilrs::Button::LeftTrigger), None);
    }

    /// Стик: порог 0.5, доминантная ось; +Y — вниз (конвенция геймпадов);
    /// мёртвая зона молчит.
    #[test]
    fn stick_quantizes_dominant_axis() {
        let mut s = PadStick::new();
        let t0 = std::time::Instant::now();
        assert_eq!(s.feed(0.0, 0.0, t0), None, "центр — тишина");
        assert_eq!(s.feed(0.4, 0.0, t0), None, "ниже порога — тишина");
        assert_eq!(s.feed(0.6, 0.0, t0), Some(K::ArrowRight));
        assert_eq!(
            s.feed(0.6, -0.9, t0),
            Some(K::ArrowUp),
            "смена направления — сразу"
        );
        // Удержание: до задержки повтора — тишина.
        assert_eq!(
            s.feed(0.6, -0.9, t0 + std::time::Duration::from_millis(100)),
            None
        );
        // После задержки — повтор, далее по периоду.
        let t1 = t0 + std::time::Duration::from_millis(420);
        assert_eq!(s.feed(0.6, -0.9, t1), Some(K::ArrowUp));
        assert_eq!(
            s.feed(0.6, -0.9, t1 + std::time::Duration::from_millis(60)),
            None
        );
        assert_eq!(
            s.feed(0.6, -0.9, t1 + std::time::Duration::from_millis(130)),
            Some(K::ArrowUp)
        );
        // Провал в мёртвую зону сбрасывает удержание.
        assert_eq!(
            s.feed(0.0, 0.0, t1 + std::time::Duration::from_millis(200)),
            None
        );
        assert_eq!(
            s.feed(0.0, 0.8, t1 + std::time::Duration::from_millis(210)),
            Some(K::ArrowDown)
        );
    }
}

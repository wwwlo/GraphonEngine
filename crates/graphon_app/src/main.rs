//! graphon_app — окно, главный цикл и связка мир → рендер.
//!
//! Фаза 4, pipelined rendering (приём Bevy): главный поток — симуляция и
//! extract, GPU-путь живёт в рендер-потоке (render_thread). Потоки связаны
//! каналом owned-заданий, без ссылок и локов. Темп кадра задаёт рендер-поток:
//! после present он заказывает следующий кадр (request_redraw), а главный
//! цикл спит — очередь заданий не растёт, extract идёт по свежим данным.
//!
//! Управление: `ЛКМ` — захват камеры (свободный полёт), `WASD` — полёт,
//! мышь — взгляд, `Esc` — отпустить курсор / выход. Короткий клик ЛКМ —
//! выбор объекта под курсором (этап 3, оранжевый силуэт) / снятие выделения.
//! `F1` — панель редактора (этап 2): статистика, debug-навигация кнопками,
//! тумблеры эффектов; клик по панели не захватывает камеру.
//! `G` — цикл непрямого освещения (webray → SSRTGI → выкл), `Y` — временной
//! накопитель трассировщика (репроекция истории вместо сброса на движении).
//! Debug views (группы из debug_view.rs): `Tab` — следующий режим группы,
//! `Shift+Tab` — предыдущий, `B` — следующая группа, `H` — таблица в лог,
//! `C` — координаты пробы (world/absolute world/object/screen/clip) в заголовке.
//!
//! Фототест теней: `стрелки` — дискретный сдвиг камеры 0.5, `N` — тени
//! вкл/выкл, `Space` — пауза анимаций, `P` — фото в artifacts/, `T` —
//! авто-серия (тень вкл/выкл + 4 сдвига с фото после каждого).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use glam::vec3;

use graphon_app::render_thread::{Job, RenderThread};
use graphon_app::world::{FAR, FOV_DEG, NEAR, World};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, ElementState, KeyEvent, MouseButton, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{KeyCode, Key, ModifiersState, NamedKey, PhysicalKey},
    window::{CursorGrabMode, Window, WindowId},
};

// Стартовый размер окна — WindowPrefs::default в editor_settings.rs
// (этап 27): окно восстанавливается из настроек.
// FOV_DEG / NEAR / FAR — в world.rs (общая точка правды с probe/гизмо).
/// Чувствительность мыши (радиан на пиксель).
const MOUSE_SENS: f64 = 0.0022;

/// Шаг дискретного сдвига камеры фототеста (стрелки), юнитов.
const SHIFT_UNITS: f32 = 0.5;
/// Порог «клик vs драг» для выбора объекта (сумма |Δx|+|Δy| мыши за жест).
const CLICK_MAX_DELTA: f64 = 4.0;
/// Колесо мыши: юнитов полёта за одно «деление» (этап 8).
const ZOOM_UNITS_PER_STEP: f32 = 1.0;
/// Панорама средней кнопкой: юнитов сдвига на пиксель драга (этап 8).
const PAN_UNITS_PER_PX: f64 = 0.02;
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
enum Grab {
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
    /// Панель редактора (этап 2): egui-контекст на главном потоке.
    editor: Option<graphon_app::editor::EditorUi>,
    /// Звук (этап 11a): OpenAL Soft, живёт на главном потоке.
    audio: graphon_audio::AudioSystem,
    world: World,
    last_frame: Instant,
    /// Зажатые клавиши полёта: [W, A, S, D] — физические коды (раскладка
    /// не важна: W = KeyW, даже в ЙЦУКЕН).
    keys: [bool; 4],
    /// Геймплей-ввод (этап 21b): оси и действия Play-режима. Собирается из
    /// winit-событий, уходит в `World::play_update` одним снимком за кадр.
    game_input: graphon_app::input::InputState,
    /// Текущий режим захвата курсора (свободная камера активна при != None).
    grab: Grab,
    /// Накопленная дельта мыши с прошлого кадра.
    mouse_delta: (f64, f64),
    cursor_last: Option<(f64, f64)>,
    /// Позиция свободного курсора (прицел пробы координат C). При Locked
    /// курсор зажат в точке и молчит — прицелом служит центр экрана.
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
    /// Панорама камеры (этап 8): позиция курсора при зажатой средней
    /// кнопке — дельты CursorMoved едут в `World::pan_camera`.
    pan_last: Option<(f64, f64)>,
    /// Чтобы не спамить лог на каждом кадре главного цикла.
    log_throttle: f32,
    /// Показ координат камеры в заголовке (клавиша C).
    show_coords: bool,
    /// Таймер обновления заголовка с координатами (10 Гц).
    title_timer: f32,
    /// Счётчик ручных фото (P) для имён файлов.
    photo_counter: u32,
    /// Фото, заказанное клавишей P, — уйдёт с ближайшим Job::Frame.
    pending_photo: Option<PathBuf>,
    /// Авто-серия (T): очередь шагов + счётчик кадров ожидания.
    photo_seq: Option<(VecDeque<SeqStep>, u32)>,
    /// Текущие модификаторы клавиатуры (Shift+Tab — режим назад).
    mods: ModifiersState,
    /// Файловый вотчер assets/ (этап 15d): авто-реимпорт внешних правок.
    watcher: Option<graphon_app::watcher::Watcher>,
    /// Настройки редактора (этап 27): копия последней записи — база
    /// дифф-сохранения из кадра (сравнили — разошлось — записали).
    settings: graphon_app::editor_settings::EditorSettings,
    /// Таймер дифф-сохранения настроек (не чаще раза в ~2 с).
    settings_check: Instant,
    /// Режим Play в заголовке с прошлого кадра: клик по тулбару меняет
    /// `world.playing` мимо F5/Esc-обработчиков — титул обновляем из кадра.
    last_title_playing: Option<bool>,
}

impl App {
    fn new() -> Self {
        let mut world = World::new();
        // Последняя сцена (этап 27): GRAPHON_SCENE сильнее настроек; файла
        // на диске нет — штатный фолбэк на demo.ges внутри World::new уже
        // сработал. Реестр — тот же, что у Ctrl+O (uid-ссылки резолвятся
        // при спавне).
        let settings = graphon_app::editor_settings::EditorSettings::load();
        if std::env::var("GRAPHON_SCENE").is_err() {
            if let Some(last) = settings.last_scene.as_deref() {
                // world.scene_path совпадает — World::new уже загрузил её
                // (дефолт demo.ges), повторная загрузка не нужна.
                if last != world.scene_path && std::path::Path::new(last).is_file() {
                    let assets = world.assets.clone();
                    match graphon_app::scene::SceneData::load(last, &assets) {
                        Ok(scene) => {
                            world = World::from_scene_in(&scene, &assets);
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
        Self {
            window: None,
            render: None,
            editor: None,
            audio: graphon_audio::AudioSystem::new(),
            world,
            last_frame: Instant::now(),
            keys: [false; 4],
            game_input: graphon_app::input::InputState::default(),
            grab: Grab::None,
            mouse_delta: (0.0, 0.0),
            cursor_last: None,
            cursor_pos: None,
            click_origin: None,
            click_delta: 0.0,
            rmb_press: None,
            rmb_dragged: 0.0,
            pan_last: None,
            log_throttle: 0.0,
            show_coords: false,
            title_timer: 0.0,
            photo_counter: 0,
            pending_photo: None,
            photo_seq: None,
            mods: ModifiersState::empty(),
            watcher: graphon_app::watcher::Watcher::spawn(std::path::Path::new(
                graphon_app::asset_ids::ASSETS_ROOT,
            )),
            settings,
            settings_check: Instant::now(),
            last_title_playing: None,
        }
    }

    /// Лог-строка о текущем debug-режиме: группа, позиция в ней, mode и метка.
    fn log_debug_view(&self) {
        let v = self.world.debug_view;
        let (cat, i, n) = v.position();
        log::info!(
            "debug view: [{} {}/{}] {} (mode {}) — {}",
            cat.name_ru(),
            i + 1,
            n,
            v.as_str(),
            v.mode(),
            v.label()
        );
    }

    /// Заголовок окна — сводка состояния кадра: режим отладки (группа,
    /// позиция, mode), флаги эффектов, пауза/съёмка/координаты.
    fn update_title(&self) {
        let Some(window) = &self.window else { return };
        let v = self.world.debug_view;
        let (cat, i, n) = v.position();
        let cat_no = graphon_render::debug_view::DebugCategory::ALL
            .iter()
            .position(|c| *c == cat)
            .unwrap_or(0)
            + 1;
        let groups = graphon_render::debug_view::DebugCategory::ALL.len();
        let mut title = format!(
            "GraphonEngine · debug [{}/{} {} {}/{}] {} mode {} · Tab/Shift+Tab режим, B группа, H таблица | тени {} · непрямое {} (G) · стекло {} · TAA PT {} (Y) · денойз {} (R)",
            cat_no,
            groups,
            cat.name_ru(),
            i + 1,
            n,
            v.as_str(),
            v.mode(),
            if self.world.shadows_enabled { "вкл" } else { "выкл" },
            self.world.gi_mode.name_ru(),
            if self.world.glass_enabled { "вкл" } else { "выкл" },
            if self.world.pt_temporal_enabled { "вкл" } else { "выкл" },
            if self.world.pt_denoise_enabled { "вкл" } else { "выкл" },
        );
        if self.world.paused {
            title.push_str(" · пауза");
        }
        if self.world.playing {
            title.push_str(" · ИГРА (Esc — в редактор)");
        }
        if self.photo_seq.is_some() {
            title.push_str(" · съёмка…");
        }
        if self.world.shadow_debug {
            title.push_str(&format!(
                " · V: shadow debug {:.1}",
                self.world.shadow_debug_level
            ));
        }
        if self.show_coords {
            let p = self.world.camera_position();
            title.push_str(&format!(" · C: cam ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z));
            // Прицел пробы: свободный курсор, а при захваченной камере
            // (курсор спрятан) — центр экрана.
            let size = window.inner_size();
            let (w, h) = (size.width.max(1), size.height.max(1));
            let pixel = self
                .cursor_pos
                .map_or((w as f32 * 0.5, h as f32 * 0.5), |(x, y)| (x as f32, y as f32));
            let probe = self.world.probe(pixel, (w, h), FOV_DEG, NEAR, FAR);
            if probe.hit {
                title.push_str(&format!(
                    " → [{}] world({:.2}, {:.2}, {:.2}) abs({:.2}, {:.2}, {:.2}) obj({:.2}, {:.2}, {:.2}) px({}, {}) clip({:.3}, {:.3}, {:.3})",
                    probe.object_index,
                    probe.world.x, probe.world.y, probe.world.z,
                    probe.absolute_world.x, probe.absolute_world.y, probe.absolute_world.z,
                    probe.object.x, probe.object.y, probe.object.z,
                    probe.screen.0.round() as i32, probe.screen.1.round() as i32,
                    probe.clip.x, probe.clip.y, probe.clip.z,
                ));
            } else {
                title.push_str(&format!(
                    " → мимо (px {}, {})",
                    pixel.0 as i32, pixel.1 as i32
                ));
            }
        }
        window.set_title(&title);
    }

    /// Кадр главного потока: симуляция → extract → задание рендер-потоку.
    /// Дифф-сохранение настроек редактора (этап 27): собираем текущее
    /// состояние UI/вьюпорта/окна плюс избранное браузера в EditorSettings
    /// и пишем файл, только если оно разошлось с последней записью. Вызов —
    /// не чаще раза в ~2 с из кадра и один раз при закрытии окна.
    fn sync_settings(&mut self) {
        let (window, editor) = match (&self.window, &self.editor) {
            (Some(w), Some(e)) => (w, e),
            _ => return,
        };
        let mut current = self.settings.clone();
        // Избранное живёт в browser.settings (этап 15e) — притягиваем сюда,
        // чтобы у файла был единственный писатель с полной картиной.
        current.favorite_folders = editor.session.browser.settings.favorite_folders.clone();
        current.favorite_assets = editor.session.browser.settings.favorite_assets.clone();
        current.saved_searches = editor.session.browser.settings.saved_searches.clone();
        current.ui = editor.session.ui_snapshot();
        current.viewport = editor.session.viewport_snapshot();
        current.last_scene = if editor.session.scene_path.is_empty() {
            None
        } else {
            Some(editor.session.scene_path.clone())
        };
        // Окно: в максимизации размер/позиция не обновляются — храним
        // нормальное (восстановленное) состояние; минимизация — не трогаем.
        if window.is_minimized() != Some(true) {
            if window.is_maximized() {
                current.window.maximized = true;
            } else {
                current.window.maximized = false;
                let size = window.inner_size();
                current.window.size = [size.width, size.height];
                current.window.pos = window.inner_position().ok().map(|p| [p.x, p.y]);
            }
        }
        if current != self.settings {
            self.settings = current;
            self.settings.save();
        }
    }

    fn frame(&mut self) {
        // Arc-клон вместо заёма: тик серии ниже берёт &mut self целиком.
        let Some(window) = self.window.clone() else { return };

        let now = Instant::now();
        let dt = now.duration_since(self.last_frame).as_secs_f32().min(0.1);
        self.last_frame = now;
        // Play: ввод подаётся ДО update — поведения (FPS-контроллер) и
        // физика тикают этим же кадром.
        if self.world.playing {
            if self.grab != Grab::None {
                let (dx, dy) = self.mouse_delta;
                self.mouse_delta = (0.0, 0.0);
                self.game_input.look.0 += dx as f32;
                self.game_input.look.1 += dy as f32;
            }
            self.game_input.move_up = (self
                .game_input
                .action(graphon_app::input::GameAction::Jump)
                as i32
                - self.game_input.action(graphon_app::input::GameAction::Crouch) as i32)
                as f32;
            self.world.play_update(&self.game_input, dt);
            self.game_input.end_frame();
        }
        self.world.update(dt);

        // Титул отражает вход/выход из Play и при клике по кнопке тулбара
        // (не только по F5/Esc): сверяем с прошлым кадром.
        if self.last_title_playing != Some(self.world.playing) {
            self.last_title_playing = Some(self.world.playing);
            self.update_title();
        }

        // Авто-серия фототеста: тик по кадрам главного цикла.
        let (seq_photo, seq_done) = self.photo_seq_tick();
        if seq_done {
            self.photo_seq = None;
            self.world.paused = false;
            log::info!("фотосерия готова: artifacts/photo_1_shadow_on … photo_6_right.png");
            self.update_title();
        }
        let photo = self.pending_photo.take().or(seq_photo);

        // Координаты в заголовке — обновление 10 раз в секунду (живой полёт).
        if self.show_coords {
            self.title_timer -= dt;
            if self.title_timer <= 0.0 {
                self.title_timer = 0.1;
                self.update_title();
            }
        }

        // Свободная камера редактора: дельта мыши → взгляд, WASD → полёт.
        // Ввод применяется только при активном захвате курсора. В Play
        // ввод уходит в мир ДО update (см. выше) — здесь только редактор.
        if !self.world.playing && self.grab != Grab::None {
            let (dx, dy) = self.mouse_delta;
            self.mouse_delta = (0.0, 0.0);
            self.world.rotate_camera(
                (dx * MOUSE_SENS) as f32,
                // Экранный Y растёт вниз, тангаж вверх — знаки противоположные.
                (-dy * MOUSE_SENS) as f32,
            );
            let fwd = (self.keys[0] as i32 - self.keys[2] as i32) as f32;
            let strafe = (self.keys[3] as i32 - self.keys[1] as i32) as f32;
            self.world.move_camera(fwd, strafe, dt);
            self.log_throttle -= dt;
            if self.log_throttle <= 0.0 {
                self.log_throttle = 0.5;
                let (pos, yaw, pitch) = self.world.free_cam_debug();
                log::debug!("free cam: yaw {yaw:.2} pitch {pitch:.2} pos {pos:.1?}");
            }
        }

        let size = window.inner_size();
        let aspect = size.width as f32 / size.height.max(1) as f32;

        // Вотчер ассетов (этап 15d): пачка затихших событий → реимпорт
        // изменившихся ассетов на месте / структурный рескан, до сборки UI —
        // браузер и панели видят свежие библиотеки уже этим кадром.
        let watcher_events = self
            .watcher
            .as_mut()
            .map(|w| w.drain())
            .unwrap_or_default();
        if !watcher_events.is_empty() {
            let mut structural = false;
            for event in watcher_events {
                match event {
                    graphon_app::watcher::AssetEvent::Changed(rel) => {
                        // SG11a: превью график-шара протухает при внешней
                        // правке .gsg (uid тот же — снимаем кэш до реимпорта).
                        let sg_uid = self.world.shader_uid_of(&rel);
                        if let Err(e) = self.world.reimport_asset(&rel) {
                            log::warn!("{e}");
                        }
                        if let Some(editor) = &mut self.editor {
                            editor.session.browser.invalidate_asset(&rel);
                            editor.session.refs_dirty = true;
                            if let Some(uid) = sg_uid {
                                let key = format!("sgpreview:{uid}");
                                editor.session.browser.thumbs.remove(&key);
                                editor.session.browser.pending_previews.remove(&key);
                                editor.previews.lock().unwrap().remove(&key);
                            }
                        }
                    }
                    graphon_app::watcher::AssetEvent::Structural => structural = true,
                }
            }
            if structural {
                self.world.rescan_assets();
                if let Some(editor) = &mut self.editor {
                    editor.session.browser.invalidate();
                    editor.session.refs_dirty = true;
                }
            }
        }

        // Панель редактора: кнопки мутируют мир до extract — изменения
        // (пауза, тени, debug-режим) уходят в рендер уже этим кадром.
        // Захваченная камера скрывает гизмо (egui-указатель заморожен).
        let ui = match (self.window.as_ref(), self.editor.as_mut()) {
            (Some(window), Some(editor)) => {
                Some(editor.build(window, &mut self.world, dt, self.grab != Grab::None))
            }
            _ => None,
        };

        // Настройки редактора (этап 27): дифф-сохранение после сборки UI,
        // чтобы тумблеры этого кадра попали в снапшот.
        if self.settings_check.elapsed() >= std::time::Duration::from_secs(2) {
            self.settings_check = now;
            self.sync_settings();
        }

        // Звук: слушатель = камера этого же кадра (extract ниже), эмиттеры —
        // этап 11b. Отсутствие устройства уже учтено внутри (холостой режим).
        self.audio.update(&self.world.audio_frame());

        let mut snapshot = self.world.extract(aspect, FOV_DEG, NEAR, FAR);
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
            // Play/stop превью звука (этап 11d) — прямиком аудиосистеме.
            let sound_requests = self
                .editor
                .as_mut()
                .map(|e| e.session.browser.take_sound_requests())
                .unwrap_or_default();
            for key in sound_requests {
                self.audio.toggle_preview(&key);
            }
            render.send(Job::Frame {
                snapshot: Box::new(snapshot),
                photo,
                ui,
                previews: preview_requests,
                sg_previews: sg_preview_requests,
            });
        } else if let Some(mut ui) = ui {
            // Рендера нет (закрытие окна): кадр умрёт здесь — гасим дельты,
            // иначе epaint паникует на Drop.
            ui.textures_delta.clear();
        }
        // Без request_redraw(): следующий кадр закажет рендер-поток после
        // present (render-driven пейсинг) — главный цикл спит до тех пор.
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
        use SeqStep::{Photo, Settle, Shift, Shadows};
        let s = SHIFT_UNITS;
        // Серия независима от предыстории: каноническая поза (старт орбиты,
        // взгляд на куб) и тени включены принудительно — клавиша N могла быть
        // нажата до этого, в любом состоянии.
        self.world.set_free_camera(vec3(9.5, 4.4, 0.0), vec3(0.0, 0.9, 0.0));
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
        self.update_title();
    }

    fn release_cursor(window: &Window, app: &mut Self) {
        app.grab = Grab::None;
        app.cursor_last = None;
        // Полёт и взгляд живут только при захвате; залипшие клавиши и
        // недоразобранная дельта мыши не должны сработать после отпускания.
        app.keys = [false; 4];
        app.game_input.release_all();
        app.mouse_delta = (0.0, 0.0);
        app.click_origin = None;
        if let Some(editor) = &mut app.editor {
            editor.session.box_select = None;
        }
        let _ = window.set_cursor_grab(CursorGrabMode::None);
        window.set_cursor_visible(true);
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
        if let Some(editor) = &mut self.editor {
            if let Some(slot) = editor.session.icon_hit_at(click) {
                let name = self.world.entity_name(slot);
                editor.session.select_entity_slot(slot);
                log::info!("выбран значок: {name}");
                return;
            }
        }
        let probe = self.world.probe(
            click,
            (size.width, size.height),
            FOV_DEG,
            NEAR,
            FAR,
        );
        let selected = probe.hit.then_some(probe.object_index);
        if let Some(editor) = &mut self.editor {
            if self.mods.shift_key() {
                if let Some(i) = selected {
                    editor.session.toggle_extra(&self.world, i);
                }
            } else {
                // Якорь один (этап 26): клик по мешу снимает значковые
                // выделения; мультиселект не трогается.
                editor.session.clear_entity_selection();
                editor.session.selected = selected;
                if selected.is_none() {
                    editor.session.extra_selected.clear();
                }
            }
        }
        match selected {
            Some(i) => log::info!("выбран [{}] {}", i, self.world.instances[i].name),
            None => log::info!("выделение снято (клик мимо геометрии)"),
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
        let win_size = self.settings.window.size;
        let mut attrs = Window::default_attributes()
            .with_title(
                "GraphonEngine — редактор · ПКМ (удерживать): камера, ПКМ-клик: меню, ЛКМ: выбор, ЛКМ-рамка: мульти-выделение, колесо: зум, СКМ: панорама, F: фокус, WASD: полёт, Esc: выход",
            )
            .with_inner_size(winit::dpi::PhysicalSize::new(win_size[0], win_size[1]));
        if let Some([x, y]) = self.settings.window.pos {
            attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(x, y));
        }
        if self.settings.window.maximized {
            attrs = attrs.with_maximized(true);
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("не удалось создать окно"));

        let render_scale = std::env::var("GRAPHON_SCALE")
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(1.0);
        // Surface обязан родиться на главном потоке (raw-хендлы окна).
        let (instance, surface) = graphon_gfx::Gfx::create_surface(window.clone());
        // Готовые 3D-превью мешей (этап 9c): общее хранилище редактора и
        // рендер-потока.
        let previews: graphon_app::content_browser::PreviewStore = Default::default();
        let render = RenderThread::spawn(
            surface,
            instance,
            window.clone(),
            (win_size[0], win_size[1]),
            render_scale,
            Arc::clone(&previews),
        );

        self.editor = Some(graphon_app::editor::EditorUi::new(&window, previews));
        // Путь сохранения по умолчанию — откуда сцена загружена.
        if let Some(editor) = &mut self.editor {
            editor.session.scene_path = if self.world.scene_path.is_empty() {
                "assets/scenes/scene.ges".to_string()
            } else {
                self.world.scene_path.clone()
            };
            // Ошибка стартовой загрузки (битый файл/капы) — окном в редакторе.
            editor.session.load_error = self.world.scene_load_error.take();
        }
        // Состояние UI из настроек (этап 27): env-хуки (GRAPHON_PANEL,
        // GRAPHON_ICONS) сильнее пользовательских настроек — смоки детерминированы.
        if let Some(editor) = &mut self.editor {
            let panel_env = std::env::var("GRAPHON_PANEL").is_ok();
            let icons_env = std::env::var("GRAPHON_ICONS").is_ok();
            editor.session.apply_ui_settings(
                &self.settings.ui,
                &self.settings.viewport,
                panel_env,
                icons_env,
            );
        }
        // Смоук-хук этапа 21: GRAPHON_PLAY=1 — сразу войти в Play
        // (headless-скриншоты игровой камеры без синтетики клавиш).
        if std::env::var("GRAPHON_PLAY").as_deref() == Ok("1") {
            if let Some(editor) = &mut self.editor {
                editor.session.toggle_play(&mut self.world);
            }
        }
        self.window = Some(window);
        self.render = Some(render);
        self.update_title();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        // Панель редактора первой: клик по окну UI съедается и не доходит
        // до захвата камеры и хоткеев (клавиатура гейтится только при
        // фокусе ввода — см. editor.rs, Tab у игры свой).
        if let (Some(window), Some(editor)) = (self.window.as_ref(), self.editor.as_mut()) {
            let consumed = editor.on_window_event(window, &event);
            graphon_app::input_trace::window_event(
                Some(&editor.ctx),
                &event,
                consumed,
                &format!("{:?}", self.grab),
                self.world.playing,
            );
            if consumed {
                return;
            }
        }
        match event {
            WindowEvent::CloseRequested => {
                // Финальное сохранение настроек (этап 27): окно ещё живо —
                // размер/позиция снимаются отсюда, а не из троттлинга.
                self.sync_settings();
                self.render = None; // Drop отправит Exit и дождётся потока
                event_loop.exit();
            }
            WindowEvent::Destroyed => self.render = None,
            // Модификаторы: нужен Shift для «режим назад» (Shift+Tab).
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
            WindowEvent::KeyboardInput {
                event: KeyEvent { logical_key: key, physical_key, state, .. },
                ..
            } => {
                let pressed = state == ElementState::Pressed;
                // Play (этап 21): игровой ввод по PhysicalKey (раскладка не
                // важна), из хоткеев живут только Esc/F1/F5. Редакторские
                // Ctrl-команды и пауза по Space мимо — Ctrl это приседание.
                if self.world.playing {
                    match physical_key {
                        PhysicalKey::Code(KeyCode::KeyW) => {
                            self.game_input.move_forward = if pressed { 1.0 } else { 0.0 }
                        }
                        PhysicalKey::Code(KeyCode::KeyS) => {
                            self.game_input.move_forward = if pressed { -1.0 } else { 0.0 }
                        }
                        PhysicalKey::Code(KeyCode::KeyA) => {
                            self.game_input.move_strafe = if pressed { -1.0 } else { 0.0 }
                        }
                        PhysicalKey::Code(KeyCode::KeyD) => {
                            self.game_input.move_strafe = if pressed { 1.0 } else { 0.0 }
                        }
                        _ => {}
                    }
                    if let Some(action) = graphon_app::input::InputState::key_action(physical_key)
                    {
                        self.game_input.set_action(action, pressed);
                    }
                    if pressed {
                        if key == Key::Named(NamedKey::Escape) {
                            if self.grab != Grab::None {
                                if let Some(window) = self.window.clone() {
                                    Self::release_cursor(&window, self);
                                }
                            }
                            if let Some(editor) = &mut self.editor {
                                editor.session.exit_play(&mut self.world);
                            }
                            self.update_title();
                        }
                        match physical_key {
                            PhysicalKey::Code(KeyCode::F5) => {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.toggle_play(&mut self.world);
                                }
                                self.update_title();
                            }
                            PhysicalKey::Code(KeyCode::F1) => {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.visible = !editor.session.visible;
                                }
                            }
                            _ => {}
                        }
                    }
                    return;
                }
                // Полёт — без Ctrl: Ctrl+S/D и т.п. не должны вести камеру.
                if !self.mods.control_key() {
                    match physical_key {
                        PhysicalKey::Code(KeyCode::KeyW) => self.keys[0] = pressed,
                        PhysicalKey::Code(KeyCode::KeyA) => self.keys[1] = pressed,
                        PhysicalKey::Code(KeyCode::KeyS) => self.keys[2] = pressed,
                        PhysicalKey::Code(KeyCode::KeyD) => self.keys[3] = pressed,
                        // F — фокус камеры на выбранном (этап 8): взгляд
                        // сохраняется, камера отъезжает на 3 радиуса объекта.
                        PhysicalKey::Code(KeyCode::KeyF) if pressed => {
                            let selected = self.editor.as_ref().and_then(|e| e.session.selected);
                            if let Some(idx) = selected.filter(|i| *i < self.world.instances.len())
                            {
                                if let Some((center, radius)) = self.world.instance_bounds(idx) {
                                    self.world.focus_camera_on(center, radius);
                                }
                            }
                        }
                        _ => {}
                    }
                } else if pressed {
                    // Ctrl-комбинации редактора (этап 5) — и выход: обычные
                    // хоткеи игры под Ctrl не срабатывают.
                    match physical_key {
                        PhysicalKey::Code(KeyCode::KeyS) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.save_scene(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyO) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.load_scene(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyN) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.new_scene(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyC) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.copy_selected(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyV) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.paste_clipboard(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyZ) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.undo(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyY) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.redo(&mut self.world);
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyD) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.duplicate_selected(&mut self.world);
                            }
                        }
                        // B — Content Browser (этап 9): нижняя панель ассетов.
                        PhysicalKey::Code(KeyCode::KeyB) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.browser.open = !editor.session.browser.open;
                                log::info!(
                                    "content browser: {}",
                                    if editor.session.browser.open { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        // H — панель «Иерархия» (этап 10): правый док.
                        PhysicalKey::Code(KeyCode::KeyH) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.outliner.open = !editor.session.outliner.open;
                                log::info!(
                                    "иерархия: {}",
                                    if editor.session.outliner.open { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        // I — панель «Сведения» (этап 11): левый док.
                        PhysicalKey::Code(KeyCode::KeyI) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.details.open = !editor.session.details.open;
                                log::info!(
                                    "сведения: {}",
                                    if editor.session.details.open { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyP) => {
                            if let Some(editor) = &mut self.editor {
                                editor.session.particles_open = !editor.session.particles_open;
                                log::info!(
                                    "частицы: {}",
                                    if editor.session.particles_open { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        PhysicalKey::Code(KeyCode::KeyG) => {
                            // Шейдер-граф (SG6): редактор узлов.
                            if let Some(editor) = &mut self.editor {
                                let s = &mut editor.session;
                                s.shader_editor_open = !s.shader_editor_open;
                                if s.shader_editor_open && s.shader_editing.is_none() {
                                    // Без ассета — новый граф.
                                    s.shader_editing = Some(String::new());
                                }
                                log::info!(
                                    "шейдер-граф: {}",
                                    if s.shader_editor_open { "вкл" } else { "выкл" }
                                );
                            }
                        }
                        _ => {}
                    }
                    return;
                }
                    if pressed {
                        // C — проба координат в заголовке: точка под курсором
                        // (при захваченной камере — в центре экрана) во всех
                        // пространствах конвейера.
                        if physical_key == PhysicalKey::Code(KeyCode::KeyC) {
                            self.show_coords = !self.show_coords;
                            self.title_timer = 0.0;
                            log::info!(
                                "coords: {} (world, absolute world, object, screen, clip)",
                                if self.show_coords { "вкл" } else { "выкл" }
                            );
                            self.update_title();
                        }
                        // V — цикл дебагов теней light.wgsl (misc.w): физический
                        // код, чтобы работать в любой раскладке.
                        if physical_key == PhysicalKey::Code(KeyCode::KeyV) {
                            let level = if self.world.shadow_debug {
                                self.world.shadow_debug_level
                            } else {
                                0.0
                            };
                            let (debug, next, name) = match level {
                                0.0 => (true, 1.0, "1: видимость (сырой марч)"),
                                1.0 => (true, 2.0, "2: каскадный z"),
                                2.0 => (true, 3.0, "3: uv/каскад"),
                                3.0 => (true, 3.5, "3.5: каскады = матрица камеры"),
                                _ => (false, 0.0, "выкл"),
                            };
                            self.world.shadow_debug = debug;
                            self.world.shadow_debug_level = next;
                            log::info!("shadow debug: {name}");
                            self.update_title();
                            return;
                        }
                        match key {
                        Key::Named(NamedKey::Escape) => {
                            if self.grab != Grab::None {
                                if let Some(window) = self.window.clone() {
                                    Self::release_cursor(&window, self);
                                }
                            } else {
                                self.render = None;
                                event_loop.exit();
                            }
                        }
                        Key::Named(NamedKey::Tab) => {
                            // Групповая навигация: Tab — вперёд по группе,
                            // Shift+Tab — назад (группы — debug_view.rs).
                            self.world.debug_view = if self.mods.shift_key() {
                                self.world.debug_view.prev_in_category()
                            } else {
                                self.world.debug_view.next_in_category()
                            };
                            self.log_debug_view();
                            self.update_title();
                        }
                        _ => {}
                    }
                        // Фототест теней: физические коды — раскладконезависимо.
                        // Стрелки работают только со свободной камерой (после
                        // захвата ЛКМ), как и WASD-полёт.
                        if self.grab != Grab::None {
                            match physical_key {
                                PhysicalKey::Code(KeyCode::ArrowUp) => {
                                    self.world.shift_camera(SHIFT_UNITS, 0.0);
                                }
                                PhysicalKey::Code(KeyCode::ArrowDown) => {
                                    self.world.shift_camera(-SHIFT_UNITS, 0.0);
                                }
                                PhysicalKey::Code(KeyCode::ArrowLeft) => {
                                    self.world.shift_camera(0.0, -SHIFT_UNITS);
                                }
                                PhysicalKey::Code(KeyCode::ArrowRight) => {
                                    self.world.shift_camera(0.0, SHIFT_UNITS);
                                }
                                _ => {}
                            }
                        }
                        match physical_key {
                            // N — тени вкл/выкл (свет солнца не трогается).
                            PhysicalKey::Code(KeyCode::KeyN) => {
                                self.world.shadows_enabled = !self.world.shadows_enabled;
                                log::info!(
                                    "тени: {}",
                                    if self.world.shadows_enabled { "вкл" } else { "выкл" }
                                );
                                self.update_title();
                            }
                            // B — следующая группа debug-режимов (первый режим).
                            PhysicalKey::Code(KeyCode::KeyB) => {
                                self.world.debug_view = self.world.debug_view.next_category_first();
                                self.log_debug_view();
                                self.update_title();
                            }
                            // Y — temporal-накопление webray (репроекция
                            // истории вместо сброса при движении камеры).
                            PhysicalKey::Code(KeyCode::KeyY) => {
                                self.world.pt_temporal_enabled = !self.world.pt_temporal_enabled;
                                log::info!(
                                    "temporal трассировщика: {}",
                                    if self.world.pt_temporal_enabled { "вкл" } else { "выкл" }
                                );
                                self.update_title();
                            }
                            // R — пространственный денойз трассировщика
                            // (à-trous до накопителя, порядок Unigine).
                            PhysicalKey::Code(KeyCode::KeyR) => {
                                self.world.pt_denoise_enabled = !self.world.pt_denoise_enabled;
                                log::info!(
                                    "денойз трассировщика: {}",
                                    if self.world.pt_denoise_enabled { "вкл" } else { "выкл" }
                                );
                                self.update_title();
                            }
                            // H — полная таблица групп/режимов в лог.
                            PhysicalKey::Code(KeyCode::KeyH) => {
                                log::info!("{}", graphon_render::DebugView::table());
                            }
                            // G — цикл непрямого освещения: webray → SSRTGI → выкл.
                            PhysicalKey::Code(KeyCode::KeyG) => {
                                self.world.gi_mode = self.world.gi_mode.next();
                                log::info!("непрямое освещение: {}", self.world.gi_mode.name_ru());
                                self.update_title();
                            }
                            // Space — пауза анимаций (фото A/B сравнимы).
                            PhysicalKey::Code(KeyCode::Space) => {
                                self.world.paused = !self.world.paused;
                                log::info!(
                                    "пауза анимаций: {}",
                                    if self.world.paused { "вкл" } else { "выкл" }
                                );
                                self.update_title();
                            }
                            // P — ручное фото, T — авто-серия.
                            PhysicalKey::Code(KeyCode::KeyP) => self.manual_photo(),
                            PhysicalKey::Code(KeyCode::KeyT) => self.start_photo_series(),
                            // F1 — панель редактора (этап 2).
                            PhysicalKey::Code(KeyCode::F1) => {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.visible = !editor.session.visible;
                                    log::info!(
                                        "панель редактора: {}",
                                        if editor.session.visible { "вкл" } else { "выкл" }
                                    );
                                }
                            }
                            // F5 — Play mode (этап 21): сцена тикает как игра.
                            PhysicalKey::Code(KeyCode::F5) => {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.toggle_play(&mut self.world);
                                }
                                self.update_title();
                            }
                            // Delete — удалить выделенный объект (этап 5).
                            PhysicalKey::Code(KeyCode::Delete) => {
                                if let Some(editor) = &mut self.editor {
                                    editor.session.delete_selected(&mut self.world);
                                }
                            }
                            _ => {}
                        }
                    }
            }
            WindowEvent::MouseInput { state, button, .. } => match button {
                // Средняя кнопка — панорама (этап 8): зажатие запоминает
                // точку старта, дельты CursorMoved едут в pan_camera.
                MouseButton::Middle => match state {
                    ElementState::Pressed => {
                        self.pan_last = self.cursor_pos.or_else(|| {
                            self.window.as_ref().map(|w| {
                                let s = w.inner_size();
                                (s.width as f64 * 0.5, s.height as f64 * 0.5)
                            })
                        });
                    }
                    ElementState::Released => self.pan_last = None,
                },
                // ПКМ (этап 30c): три состояния клика. Нажатие запоминает
                // точку (прицел меню) и захватывает курсор; удержание с
                // движением — орбита; отпускание с малой дельтой —
                // контекст-меню объекта под курсором (как в Unity 6+).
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
                        if self.grab == Grab::None {
                            if let Some(window) = self.window.clone() {
                                // Locked — основной путь (Windows); Confined — фолбэк.
                                self.grab = if window.set_cursor_grab(CursorGrabMode::Locked).is_ok() {
                                    Grab::Locked
                                } else if window.set_cursor_grab(CursorGrabMode::Confined).is_ok() {
                                    Grab::Confined
                                } else {
                                    log::warn!("не удалось захватить курсор — свободная камера выключена");
                                    Grab::None
                                };
                                if self.grab != Grab::None {
                                    window.set_cursor_visible(false);
                                    self.cursor_last = None;
                                    self.cursor_pos = None;
                                    // В Play редакторская камера спит — захват
                                    // только отдаёт дельты мыши игровой.
                                    if !self.world.playing {
                                        self.world.enable_free_camera();
                                    }
                                }
                            }
                        }
                    }
                    ElementState::Released => {
                        if self.grab != Grab::None {
                            // Клик без движения (порог как у ЛКМ-рамки) вне
                            // Play — контекст-меню под точкой нажатия.
                            if self.rmb_dragged <= CLICK_MAX_DELTA && !self.world.playing {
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
                            if let Some(window) = self.window.clone() {
                                Self::release_cursor(&window, self);
                            }
                        }
                        self.rmb_press = None;
                        self.rmb_dragged = 0.0;
                    }
                },
                // ЛКМ — только жест выбора: короткий клик выбирает объект
                // под курсором, камера не трогается (крутится ПКМ).
                // В Play ЛКМ — действие Fire (этап 21b), выбор отключён.
                MouseButton::Left => match state {
                    ElementState::Pressed => {
                        if self.world.playing {
                            self.game_input
                                .set_action(graphon_app::input::GameAction::Fire, true);
                        } else {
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
                            if let Some(editor) = &mut self.editor {
                                editor.session.box_select = None;
                            }
                        }
                    }
                    ElementState::Released => {
                        if self.world.playing {
                            self.game_input
                                .set_action(graphon_app::input::GameAction::Fire, false);
                        } else if let (Some(origin), Some(window)) =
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
                },
                _ => {}
            },
            // Колесо — приближение/отдаление вдоль взгляда (этап 8). Над
            // панелями колесо гейтится (ui_rects, этап 30b), над вьюпортом
            // доходит всегда. В Play колесо — геймплей-событие, камера
            // не зумится.
            WindowEvent::MouseWheel { delta, .. } => {
                if !self.world.playing {
                    let units = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                        winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 40.0,
                    };
                    self.world.zoom_camera(units * ZOOM_UNITS_PER_STEP);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                // Позиция свободного курсора — прицел пробы координат (C);
                // нужна всегда, пока курсор бегает по окну. При Locked он
                // зажат в точке и молчит — прицелом служит центр экрана.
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
                // Панорама (этап 8): драг с зажатой средней кнопкой. Эктанный
                // Y растёт вниз, «вперёд» камеры — при тяге вниз (сцена
                // следует за курсором); масштаб фиксированный, юнит/px.
                if let Some(last) = self.pan_last.take() {
                    let (dx, dy) = (position.x - last.0, position.y - last.1);
                    self.pan_last = Some((position.x, position.y));
                    self.world.pan_camera(
                        (-dx * PAN_UNITS_PER_PX) as f32,
                        (dy * PAN_UNITS_PER_PX) as f32,
                    );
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
                // Alt-tab при захваченной камере: ОС уже сняла зажим —
                // синхронизируем состояние, иначе курсор останется скрытым.
                if self.grab != Grab::None {
                    if let Some(window) = self.window.clone() {
                        Self::release_cursor(&window, self);
                    }
                }
            }
            WindowEvent::RedrawRequested => self.frame(),
            _ => {}
        }
    }

    /// Сырые дельты мыши (raw input): единственный живой источник, когда
    /// курсор зажат в точке (Windows зажимает его ClipCursor'ом в пиксель).
    fn device_event(&mut self, _loop: &ActiveEventLoop, _id: winit::event::DeviceId, event: DeviceEvent) {
        if let (Grab::Locked, DeviceEvent::MouseMotion { delta: (dx, dy) }) = (self.grab, event) {
            self.mouse_delta.0 += dx;
            self.mouse_delta.1 += dy;
            self.click_delta += dx.abs() + dy.abs();
            // Путь жеста ПКМ (клик vs орбита, этап 30c).
            self.rmb_dragged += dx.abs() + dy.abs();
        }
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // Памятка фототеста теней (подробный чек-лист — по клавише T).
    log::info!(
        "фототест теней: ЛКМ+мышь — наводка, стрелки — сдвиг 0.5, N — тени вкл/выкл, Space — пауза, P — фото, T — авто-серия; PNG в artifacts/"
    );
    log::info!(
        "дебаг: Tab/Shift+Tab — режимы внутри группы, B — следующая группа, H — таблица режимов, G — непрямое (webray/SSRTGI/выкл), Y — temporal трассировщика, C — координаты точки (world/abs/object/screen/clip) в заголовке, V — диагностика теней"
    );
    log::info!("{}", graphon_render::DebugView::table());

    let event_loop = EventLoop::new().expect("не удалось создать event loop");
    let mut app = App::new();
    event_loop.run_app(&mut app).expect("ошибка event loop");
}

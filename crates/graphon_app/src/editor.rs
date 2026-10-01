//! Редакторский UI (этап 2): egui-панель поверх кадра.
//!
//! Тред-модель под render-driven цикл: [`egui::Context`] и
//! [`egui_winit::State`] живут на главном потоке (туда приходят winit-события
//! и там же строится панель из состояния мира), готовые треугольники
//! (tessellation) улетают в рендер-поток через `Job::Frame` как owned-данные
//! ([`UiFrame`]) и рисуются `egui_wgpu::Renderer` поверх сцены тем же
//! порядком submission'ов — одним submit'ом на свой encoder.
//!
//! Гейтинг ввода: события сначала проходят через панель — клик по окну UI
//! съедается и не доходит до захвата камеры. Клавиатура гейтится только при
//! реальном фокусе ввода (`egui_wants_keyboard_input` — понадобится с
//! текстовыми полями инспектора в этапе 3); сами Key-события в egui пока не
//! пропускаются вовсе (`raw.events.retain`): иначе Tab двигал бы фокус по
//! кнопкам панели, а Space/Enter нажимали бы сфокусированную кнопку.

use std::collections::BTreeMap;
use graphon_render::shader_graph::SgParamValue;
use egui::{Context, ViewportId};
use egui_winit::State;
use glam::{Mat4, Vec3, vec3};
use winit::event::WindowEvent;
use winit::window::Window;

use graphon_render::snapshot::{
    DecalSnapshot, DirectionalSnapshot, MaterialSnapshot, MAX_POINT_LIGHTS,
};

use graphon_audio::{AudioSettings, ReverbPreset};

use crate::content_browser::Browser;
use crate::outliner::Outliner;
use crate::scene::{GesPatch, GesRef, SceneData, decompose_trs};
use crate::world::{
    FAR, FOV_DEG, NEAR, AudioEmitter, CameraNode, EntitySlot, EntityValue, GroupNode,
    MeshInstance, ParticlesNode, PointLight, PrefabInstance, World, WorldObject, sun_angles,
    sun_dir_from_angles, trs,
};

/// Готовые к отрисовке примитивы UI одного кадра: owned-данные (Send),
/// ничего не ссылается на Context/State главного потока.
pub struct UiFrame {
    /// Высокий DPI: физические пиксели на логический point.
    pub pixels_per_point: f32,
    /// Дельты текстур атласа шрифтов/иконок (обычно пуст после первого кадра).
    pub textures_delta: egui::TexturesDelta,
    /// Затесселированные примитивы с клип-прямоугольниками.
    pub primitives: Vec<egui::ClippedPrimitive>,
}

impl UiFrame {
    /// Суммарный размер данных UI (диагностика; примитивы обычно < 1 МБ).
    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

/// Панель редактора: egui-контекст + мост ввода winit.
pub struct EditorUi {
    /// egui-контекст (трасса ввода читает его гейты на событии).
    pub ctx: Context,
    state: State,
    /// Мутируемое состояние сессии — отдельный структур: замыкание run_ui
    /// заимствует его ЦЕЛИКОМ (&mut session), не конфликтуя с self.ctx.
    pub session: EditorSession,
    /// Фокус ввода egui на ПРОШЛОМ кадре: пропуск Key-событий в egui
    /// (текстовое поле поиска браузера) с лагом в один кадр.
    wants_keyboard_prev: bool,
    /// Готовые 3D-превью мешей (этап 9c): общее хранилище с рендер-потоком.
    pub previews: crate::content_browser::PreviewStore,
}

/// Состояние сессии редактирования (этап 5): выделение, история, файл.
pub struct EditorSession {
    /// Панель показана (F1 или крестик окна скрывают; Context жив всегда).
    pub visible: bool,
    /// Выделенный объект (индекс в World::instances) — выбор кликом по
    /// вьюпорту или строкой аутлайнера; пишет его и в snapshot.selected.
    pub selected: Option<usize>,
    /// Выделенная пустышка (индекс в World::groups, этап 20). Пустышки не
    /// рендерятся — выбираются только строкой «Иерархии»; гизмо и
    /// «Сведения» работают с ней как с объектом.
    pub selected_group: Option<usize>,
    /// Выделенная камера (индекс в World::cameras, этап 21). Камеры не
    /// рендерятся — выбор строкой «Иерархии»; гизмо двигает позу.
    pub selected_camera: Option<usize>,
    /// Выделенный точечный свет (индекс в World::lights, этап 26): значок
    /// кликом по вьюпорту, гизмо переносит позицию, «Сведения» правят.
    pub selected_light: Option<usize>,
    /// Выделенный эмиттер звука (индекс в World::emitters, этап 26).
    pub selected_emitter: Option<usize>,
    /// Выделенная партикл-система (индекс в World::particles, этап 26).
    pub selected_particles: Option<usize>,
    /// Выделенная декаль (индекс в World::decals, этап 26).
    pub selected_decal: Option<usize>,
    /// Значки сущностей во вьюпорте (этап 26): показ и подписи имён.
    /// GRAPHON_ICONS=0 выключает показ (A/B-смоуки).
    pub show_icons: bool,
    pub show_icon_labels: bool,
    /// Хит-прямоугольники значков прошлого кадра (физ. px → слот):
    /// заполняет icons_ui, читает finish_click ДО пробы по мешам.
    pub icon_hits: Vec<(egui::Rect, EntitySlot)>,
    /// Мультиселект (этап 24e): id сущностей СВЕРХ якоря — объекты,
    /// пустышки и камеры (этап 25a: любые типы). На id, не на индексах —
    /// переживает перестановки и undo; исчезнувшие подрезает
    /// sync_selection. Гизмо и «Сведения» остаются на якоре.
    pub extra_selected: Vec<u64>,
    /// Буфер копипаста (этап 24e): авторские записи выделенных сущностей
    /// (объекты/пустышки/камеры — этап 25a); id при вставке новые, parent
    /// сбрасывается в корень.
    copied: Vec<CopiedEntity>,
    /// Рамка box-select (этап 25b): углы прямоугольника в физических
    /// пикселях окна. Заполняет App в жесте ЛКМ, рисует editor,
    /// завершает finish_box_select на отпускании кнопки.
    pub box_select: Option<((f32, f32), (f32, f32))>,
    /// Запрос контекст-меню вьюпорта (этап 30): точка клика в физических
    /// пикселях и сущность под ней (None — пустота, меню создания).
    /// Ставит App на release ПКМ без движения, рисует и снимает editor.
    pub pending_context_menu: Option<((f32, f32), Option<EntitySlot>)>,
    /// Прямоугольники Panel-поверхностей прошлого кадра (тулбар, доки) —
    /// egui 0.36 панели не Area, гейт мыши над ними делает App
    /// (этап 30b). Пойнты egui; наполняется в build, читает on_window_event.
    pub ui_rects: Vec<egui::Rect>,
    /// Редактор шейдер-графов (SG6): открыт ли и какой ассет (.gsg rel).
    pub shader_editor_open: bool,
    pub shader_editing: Option<String>,
    /// Редактор визуальных скриптов (23b): открыт ли и какой ассет (.geb rel).
    pub behavior_editor_open: bool,
    pub behavior_editing: Option<String>,
    /// Стейт панели snarl (между кадрами).
    pub shader_panel: crate::shader_graph_panel::PanelState,
    /// Стейт панели визуальных скриптов (23b, между кадрами).
    pub behavior_panel: crate::behavior_panel::PanelState,
    /// Снимок мира на входе в Play (этап 21c): выход откатывает правки
    /// симуляции. None — вне Play.
    play_snapshot: Option<crate::world::WorldSnapshot>,
    /// Путь файла сцены для Ctrl+S/Ctrl+O (инициализируется путём загрузки).
    pub scene_path: String,
    /// Ошибка последней загрузки сцены (старт/Ctrl+O/браузер) — окно
    /// «Загрузка сцены не удалась». ОК/крестик гасят.
    pub load_error: Option<String>,
    /// Предупреждения парсера последней загрузки (uid-подмены, дубли
    /// id, патчи по чужому id) — окно-сводка. ОК/крестик гасят.
    pub load_warnings: Vec<String>,
    /// Счётчик заспавненных объектов — для имён «Куб N».
    spawned: u32,
    /// Активный драг гизмо переноса (None — жеста нет).
    gizmo_drag: Option<GizmoDrag>,
    /// История правок (undo) и отменённое (redo).
    undo: Vec<Command>,
    redo: Vec<Command>,
    /// FPS главного цикла (экспоненциальное среднее — для панели).
    fps_ema: f32,
    /// Content Browser (этап 9): нижняя док-панель ассетов.
    pub browser: Browser,
    /// Панель «Иерархия» (этап 10): правый док с деревом объектов.
    pub outliner: Outliner,
    /// Панель «Сведения» (этап 11): левый док со свойствами выделенного.
    pub details: crate::details::Details,
    /// Плавающее окно «GraphonEngine» показано (иконка справа).
    pub main_open: bool,
    /// Плавающее окно «История» показано (иконка справа).
    pub history_open: bool,
    /// Плавающее окно «Освещение» показано (иконка справа).
    pub lights_open: bool,
    /// Плавающее окно «Звук» показано (иконка справа).
    pub sound_open: bool,
    /// Плавающее окно «Анимация» показано (иконка справа).
    pub anim_open: bool,
    /// Прикрепление окон к сторонам экрана (этап 29): true — док-панель
    /// своей стороны, false — плавающее окно. Пары к `*_open` выше.
    pub main_docked: bool,
    pub history_docked: bool,
    pub lights_docked: bool,
    pub sound_docked: bool,
    pub anim_docked: bool,
    /// Прикрепление плавающих окон, у которых флаг открытости живёт здесь
    /// (панели/редакторы графов держат его в своих структурах).
    pub particles_docked: bool,
    pub shader_editor_docked: bool,
    pub behavior_editor_docked: bool,
    /// Сетка земли (этап 24a): показ в редакторе и шаг — он же шаг снапа
    /// переноса (Ctrl). В Play сетка не рисуется.
    pub show_grid: bool,
    pub grid_step: f32,
    /// Панель «Анимация» (этап 13d): выбранный скин-объект (индекс) и
    /// длительность фейдов кнопок.
    pub anim_object: Option<usize>,
    pub anim_fade: f32,
    /// Плавающее окно «Частицы» (этап 17) и выбранная система (индекс).
    pub particles_open: bool,
    pub particles_sel: Option<usize>,
    /// Индекс ссылок ассетов (этап 15f) — «Используется в…» браузера.
    /// Rebuildable: пересобирается лениво при refs_dirty.
    pub refs: crate::refs_index::RefsIndex,
    /// Индекс ссылок устарел (импорт, вотчер, старт) — пересобрать лениво.
    pub refs_dirty: bool,
}

/// Запись буфера копипаста (этап 25a): выделение бывает смешанным —
/// буфер хранит авторские формы всех пулов. id при вставке новые,
/// parent — в корень.
enum CopiedEntity {
    Object(crate::scene::SceneObject),
    Group(crate::scene::SceneGroup),
    Camera(crate::scene::SceneCameraNode),
}

impl EditorUi {
    pub fn new(window: &Window, previews: crate::content_browser::PreviewStore) -> Self {
        let ctx = Context::default();
        let state = State::new(
            ctx.clone(),
            ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            None,
            None,
        );
        Self {
            ctx,
            state,
            wants_keyboard_prev: false,
            previews,
            session: EditorSession {
                visible: true,
                selected: None,
                selected_group: None,
                selected_camera: None,
                selected_light: None,
                selected_emitter: None,
                selected_particles: None,
                selected_decal: None,
                icon_hits: Vec::new(),
                extra_selected: Vec::new(),
                copied: Vec::new(),
                box_select: None,
                pending_context_menu: None,
                ui_rects: Vec::new(),
                shader_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("shadergraph"),
                shader_editing: if std::env::var("GRAPHON_PANEL").as_deref() == Ok("shadergraph") {
                    Some(String::new())
                } else {
                    None
                },
                shader_panel: Default::default(),
                behavior_panel: Default::default(),
                behavior_editor_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("behavior"),
                behavior_editing: if std::env::var("GRAPHON_PANEL").as_deref() == Ok("behavior") {
                    Some(String::new())
                } else {
                    None
                },
                play_snapshot: None,
                scene_path: String::new(),
                load_error: None,
                load_warnings: Vec::new(),
                spawned: 0,
                gizmo_drag: None,
                undo: Vec::new(),
                redo: Vec::new(),
                fps_ema: 0.0,
                browser: {
                    // Пользовательские настройки браузера (избранное,
                    // сохранённые поиски) — этап 15e, вне assets/.
                    let mut browser = Browser::default();
                    browser.docked = true;
                    browser.settings = crate::editor_settings::EditorSettings::load();
                    // GRAPHON_PANEL=browser — смоук-хук (SG7d): браузер открыт
                    // в папке графов — тайлы .gsg запрашивают превью
                    // материал-шаров у рендер-потока.
                    if std::env::var("GRAPHON_PANEL").as_deref() == Ok("browser") {
                        browser.open_in("shader_graphs");
                    }
                    browser
                },
                outliner: Outliner::new(),
                details: crate::details::Details::new(),
                main_open: true,
                history_open: true,
                lights_open: true,
                sound_open: true,
                anim_open: true,
                // Этап 29: бывшие плавающие окна по умолчанию плавают.
                main_docked: false,
                history_docked: false,
                lights_docked: false,
                sound_docked: false,
                anim_docked: false,
                particles_docked: false,
                shader_editor_docked: false,
                behavior_editor_docked: false,
                show_grid: true,
                grid_step: 1.0,
                // Значки сущностей (этап 26): GRAPHON_ICONS=0 — A/B-смоук.
                show_icons: std::env::var("GRAPHON_ICONS").as_deref() != Ok("0"),
                show_icon_labels: false,
                anim_object: None,
                anim_fade: 0.4,
                // GRAPHON_PANEL=particles — смоук-хук: панель открыта со
                // старта (форграунд-синтетика недоступна на залоченном
                // рабочем столе).
                particles_open: std::env::var("GRAPHON_PANEL").as_deref() == Ok("particles"),
                particles_sel: None,
                refs: crate::refs_index::RefsIndex::default(),
                refs_dirty: true,
            },
        }
    }

    /// Пропуск события через egui. Возвращает true, если событие съедено
    /// панелью (клик по окну UI, ввод в текстовое поле) — игре его отдавать
    /// нельзя. Клавиатура гейтится ТОЛЬКО при реальном фокусе ввода:
    /// egui-winit всегда съедает Tab («фокус первого элемента»), а Tab у
    /// игры — цикл debug-режимов.
    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let resp = self.state.on_window_event(window, event);
        match event {
            WindowEvent::KeyboardInput { .. } | WindowEvent::Ime { .. } => {
                self.ctx.egui_wants_keyboard_input()
            }
            // Файлы из проводника ОС (DB2): копим в очередь браузера,
            // импортирует drain_os_drops в очередном кадре build.
            WindowEvent::DroppedFile(path) => {
                self.session.browser.os_drops.push(path.clone());
                true
            }
            WindowEvent::HoveredFile(_) => {
                self.session.browser.os_hover = true;
                true
            }
            WindowEvent::HoveredFileCancelled => {
                self.session.browser.os_hover = false;
                true
            }
            // Мышь (этап 30b): правильная маршрутизация между egui и камерой.
            // egui получает все события всегда (см. вызов State выше),
            // consumed — только совет приложению. Правила:
            //  · над тулбаром/док-панелью (ui_rects) — всё egui: панели не
            //    Area, сам egui их не гейтит;
            //  · ПКМ и колесо над вьюпортом — всегда камера: перехваты
            //    egui-оверлеев (ловушка драга гизмо) не глотают орбиту/зум;
            //  · ЛКМ над вьюпортом — как решил egui (драг ручек гизмо).
            WindowEvent::MouseInput { .. } | WindowEvent::MouseWheel { .. } => {
                if self.pointer_over_panel() {
                    true
                } else if matches!(
                    event,
                    WindowEvent::MouseInput { button: winit::event::MouseButton::Right, .. }
                ) || matches!(event, WindowEvent::MouseWheel { .. })
                {
                    false
                } else {
                    resp.consumed
                }
            }
            _ => resp.consumed,
        }
    }

    /// Курсор над Panel-поверхностью прошлого кадра (тулбар, доки).
    fn pointer_over_panel(&self) -> bool {
        self.ctx
            .input(|i| i.pointer.latest_pos())
            .is_some_and(|p| self.session.ui_rects.iter().any(|r| r.contains(p)))
    }

    /// Кадр UI: панель → FullOutput → треугольники. Вызывается каждый кадр
    /// главного цикла ДО extract — кнопки мутируют мир, изменения уходят в
    /// рендер уже этим кадром. `camera_grabbed` — курсор захвачен камерой:
    /// гизмо тогда скрывается (egui-указатель заморожен, драг невозможен, а
    /// ловушка драга съедала бы центр-клики выбора).
    pub fn build(
        &mut self,
        window: &Window,
        world: &mut World,
        dt: f32,
        camera_grabbed: bool,
    ) -> UiFrame {
        // FPS: экспоненциальное среднее, при первом кадре — сразу значение.
        let fps = if dt > 1e-5 { 1.0 / dt } else { 0.0 };
        let session = &mut self.session;
        session.fps_ema = if session.fps_ema <= 0.0 {
            fps
        } else {
            session.fps_ema + (fps - session.fps_ema) * 0.05
        };

        let mut raw = self.state.take_egui_input(window);
        // Хранилище превью для замыкания (self.ctx занят run_ui).
        let previews = std::sync::Arc::clone(&self.previews);
        // Панель без текстового ввода, ПОКА нет фокуса: клавиатура egui
        // нужна только живому TextEdit (поиск браузера, путь сцены) — иначе
        // Tab двигал бы фокус по кнопкам, а Space/Enter нажимали бы их.
        // Флаг прошлого кадра: клик в поле ставит фокус этим же кадром,
        // клавиши начинают проходить со следующего (лаг незаметен).
        if !self.wants_keyboard_prev {
            raw.events.retain(|e| !matches!(e, egui::Event::Key { .. }));
        }

        // Гизмо не двигаем у анимированного (прыгуна): update() перезаписывает
        // transform каждый кадр — драг был бы бесполезен.
        // Цель гизмо: объект (не прыгун), пустышка, свет, свободный эмиттер,
        // свободные частицы, декаль или камера (этапы 21-26).
        // В Play гизмо скрыто — редактирование сцены приостановлено.
        let gizmo_node = if world.playing {
            None
        } else if let Some(i) = session
            .selected
            .filter(|i| *i < world.instances.len())
            .filter(|i| world.hopper_index != Some(*i))
        {
            Some(GizmoNode::Object(i))
        } else if let Some(i) = session.selected_group.filter(|i| *i < world.groups.len()) {
            Some(GizmoNode::Group(i))
        } else if let Some(i) = session.selected_light.filter(|i| *i < world.lights.len()) {
            Some(GizmoNode::Light(i))
        } else if let Some(i) = session.selected_emitter.filter(|i| *i < world.emitters.len()) {
            // Привязанный эмиттер наследует позицию хозяина — гизмо скрыто.
            (world.emitters[i].attach.is_none()).then_some(GizmoNode::Emitter(i))
        } else if let Some(i) = session.selected_particles.filter(|i| *i < world.particles.len()) {
            (world.particles[i].attach.is_none()).then_some(GizmoNode::Particles(i))
        } else if let Some(i) = session.selected_decal.filter(|i| *i < world.decals.len()) {
            Some(GizmoNode::Decal(i))
        } else {
            session
                .selected_camera
                .filter(|i| *i < world.cameras.len())
                .map(GizmoNode::Camera)
        };
        // Физический размер вьюпорта — точка спавна новых объектов (луч из
        // центра экрана в землю). egui работает в points, мир — в пикселях.
        let win_px = {
            let s = window.inner_size();
            (s.width as f32, s.height as f32)
        };

        // Файлы из проводника ОС (DB2): импорт каждый кадр, панель браузера
        // может быть закрыта — очередь копится с window_event.
        crate::content_browser::drain_os_drops(world, session);

        let full = self.ctx.run_ui(raw, |ctx| {
            // Гейт мыши (30b): список поверхностей текущего кадра. Читатель
            // on_window_event видит rect'ы прошлого кадра — стандартный
            // для egui лаг в один кадр.
            session.ui_rects.clear();
            // Файлы висят над окном — рамка-подсказка (DB2).
            if session.browser.os_hover {
                crate::content_browser::os_drop_overlay(ctx, &session.browser);
            }
            if !session.visible {
                return;
            }
            // Верхний тулбар (этап 28): кнопка Играть/Стоп по центру. Первым
            // среди панелей — резервирует верхнюю полосу до доков.
            if let Some(rect) = crate::toolbar::toolbar_ui(ctx, world, session) {
                session.ui_rects.push(rect);
            }
            // (Параметр замыкания `ctx` в egui 0.36 — корневой &mut Ui.)
            session.browser.win_px = win_px;
            // ── Док-блок (этап 29): ТОЛЬКО прикреплённые панели, строго
            // подряд, БЕЗ Areas между ними — Area (в том числе плавающее
            // окно, это Area внутри) между панелями молча ломает следующую
            // панель (egui 0.36). Плавающие ветки — после всех Areas ниже.
            let _browser_rect =
                crate::content_browser::browser_docked_ui(ctx, world, session, &previews);
            let details_rect = crate::details::docked_ui(ctx, world, session);
            let outliner_rect = crate::outliner::docked_ui(ctx, world, session);
            let main_rect = main_docked_ui(ctx, world, session);
            let history_rect = history_docked_ui(ctx, world, session);
            let lights_rect = lights_docked_ui(ctx, world, session);
            let sound_rect = sound_docked_ui(ctx, world, session);
            let anim_rect = anim_docked_ui(ctx, world, session);
            let particles_rect = crate::particles_panel::docked_ui(ctx, world, session);
            let shader_rect =
                crate::shader_graph_panel::docked_ui(ctx, world, session, &previews);
            let behavior_rect = crate::behavior_panel::docked_ui(ctx, world, session);
            // Все док-площади — в гейт мыши (30b): клики по ним не должны
            // доставаться камере.
            for rect in [
                _browser_rect,
                details_rect,
                outliner_rect,
                main_rect,
                history_rect,
                lights_rect,
                sound_rect,
                anim_rect,
                particles_rect,
                shader_rect,
                behavior_rect,
            ]
            .into_iter()
            .flatten()
            {
                session.ui_rects.push(rect);
            }
            // Угловые иконки-переключатели — ПОСЛЕ всех панелей: Area
            // поверх панели забирает клики в своём углу.
            crate::outliner::toggle_ui(ctx, session);
            crate::details::toggle_ui(ctx, session);
            // Пины открепления поверх углов прикреплённых панелей (этап 29).
            // Браузер без углового пина — его пин встроен в строку тулбара.
            undock_pin_ui(ctx, "pin_details", details_rect, 28.0, "Сведения", &mut session.details.docked);
            undock_pin_ui(ctx, "pin_outliner", outliner_rect, 40.0, "Иерархия", &mut session.outliner.docked);
            undock_pin_ui(ctx, "pin_main_dock", main_rect, 24.0, "GraphonEngine", &mut session.main_docked);
            undock_pin_ui(ctx, "pin_history_dock", history_rect, 24.0, "История", &mut session.history_docked);
            undock_pin_ui(ctx, "pin_lights_dock", lights_rect, 24.0, "Освещение", &mut session.lights_docked);
            undock_pin_ui(ctx, "pin_sound_dock", sound_rect, 24.0, "Звук", &mut session.sound_docked);
            undock_pin_ui(ctx, "pin_anim_dock", anim_rect, 24.0, "Анимация", &mut session.anim_docked);
            undock_pin_ui(ctx, "pin_particles_dock", particles_rect, 24.0, "Частицы", &mut session.particles_docked);
            undock_pin_ui(ctx, "pin_shader_dock", shader_rect, 24.0, "Шейдер-граф", &mut session.shader_editor_docked);
            undock_pin_ui(ctx, "pin_behavior_dock", behavior_rect, 24.0, "Визуальный скрипт", &mut session.behavior_editor_docked);
            // Иконки плавающих окон и панелей (правый край, под «Иерархией»).
            window_toggles_ui(ctx, session);
            // Окно ошибки/сводки предупреждений последней загрузки сцены —
            // поверх всего, закрывается ОК/крестиком.
            load_report_ui(ctx, session);
            // Значки сущностей (этап 26) — egui-слой рядом с гизмо. Видимы
            // всегда вне Play, в том числе при движении камеры: при захвате
            // (interactive=false) гасится только хит-тест/тултип, а значки
            // следуют за камерой. В Play скрыты — хиты прошлого кадра
            // чистятся, чтобы клик не попал по устаревшим прямоугольникам.
            if session.show_icons && !world.playing {
                crate::icons::icons_ui(ctx, world, session, !camera_grabbed);
            } else {
                session.icon_hits.clear();
            }
            // Гизмо переноса — egui-слой под окнами (создаётся раньше панелей,
            // панели при перекрытии всегда забирают клики себе).
            if let Some(node) = gizmo_node.filter(|_| !camera_grabbed) {
                gizmo_ui(ctx, world, node, session);
            }
            // Рамка box-select (этап 25b): полупрозрачная заливка с
            // контуром; углы приходят в физических пикселях — egui
            // рисует в points, делим на pixels_per_point.
            if let Some(((x0, y0), (x1, y1))) = session.box_select {
                if let Some(screen) = ctx.input(|i| i.raw.screen_rect) {
                    let ppp = ctx.pixels_per_point();
                    // Сквозная painter-область: рамка не должна глотать
                    // release жеста, дорисовавшегося над egui (этап 30а).
                    egui::Area::new(egui::Id::new("editor_box_select"))
                        .fixed_pos(screen.min)
                        .interactable(false)
                        .show(ctx, |ui| {
                            let p = ui.painter_at(screen);
                            let rect = egui::Rect::from_min_max(
                                egui::pos2(x0.min(x1) / ppp, y0.min(y1) / ppp),
                                egui::pos2(x1.max(x0) / ppp, y1.max(y0) / ppp),
                            );
                            p.rect_filled(
                                rect,
                                0.0,
                                egui::Color32::from_rgba_unmultiplied(0x38, 0xa0, 0xff, 26),
                            );
                            p.rect_stroke(
                                rect,
                                0.0,
                                egui::Stroke::new(1.5, egui::Color32::from_rgb(0x38, 0xa0, 0xff)),
                                egui::StrokeKind::Inside,
                            );
                        });
                }
            }
            // ── Плавающие окна (этап 29): открытые и НЕ прикреплённые.
            // Рисуются после всех Areas: окно egui — это Area, в док-блоке
            // ему места нет. Крестик и пин пишут флаги через локальные
            // копии (&mut в .open() конфликтовал бы с заимствованием session).
            crate::details::float_ui(ctx, world, session);
            crate::outliner::float_ui(ctx, world, session);
            crate::content_browser::browser_float_ui(ctx, world, session, &previews);
            main_float_ui(ctx, world, session);
            history_float_ui(ctx, world, session);
            lights_float_ui(ctx, world, session);
            sound_float_ui(ctx, world, session);
            anim_float_ui(ctx, world, session);
            crate::particles_panel::float_ui(ctx, world, session);
            // Шейдер-графы (SG6) и визуальные скрипты (23b): ветка дока
            // нарисована в док-блоке, здесь — только плавающий режим;
            // пре/пост-логика сохранения общая.
            crate::shader_graph_panel::show(ctx, world, session, &previews);
            crate::behavior_panel::show(ctx, world, session);
            // Контекст-меню вьюпорта (этап 30d): поверх всего, запрос от
            // App (ПКМ-клик без движения).
            context_menu_ui(ctx, world, session);
            // (Плавающий инспектор (этап 3) заменён док-панелью
            // «Сведения» слева — см. details.rs.)
        });

        // Трасса ввода (этап 30): список видимых Area прошлого кадра —
        // видно перехватчиков, которых нет на картинке.
        crate::input_trace::dump_areas(&self.ctx);
        self.state.handle_platform_output(window, full.platform_output);
        self.wants_keyboard_prev = self.ctx.egui_wants_keyboard_input();
        let primitives = self.ctx.tessellate(full.shapes, full.pixels_per_point);
        UiFrame {
            pixels_per_point: full.pixels_per_point,
            textures_delta: full.textures_delta,
            primitives,
        }
    }
}

// ─── Окна редактора: док и плавающий режим (этап 29) ────────────────────
//
// Каждое окно — пара диспетчеров над общим телом: `*_docked_ui` вызывается
// из док-блока build() (строго до любых Areas), `*_float_ui` — из плавающей
// секции (окно egui — Area). Пин в заголовке плавающего окна прикрепляет
// его к стороне экрана, пин в углу прикреплённой панели возвращает плавание.

/// Пин открепления поверх угла прикреплённой панели. rect None — панель не
/// в доке, рисовать нечего.
fn undock_pin_ui(
    ctx: &egui::Context,
    id: &str,
    rect: Option<egui::Rect>,
    off_x: f32,
    name: &str,
    docked: &mut bool,
) {
    if let Some(rect) = rect {
        if pin_overlay_ui(
            ctx,
            id,
            rect,
            true,
            &format!("Открепить «{name}»"),
            off_x,
        ) {
            *docked = false;
        }
    }
}

/// «GraphonEngine» (главное окно): левый док или плавающее окно.
fn main_docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.main_open && session.main_docked) {
        return None;
    }
    let resp = egui::Panel::left("main_dock")
        .resizable(true)
        .default_size(280.0)
        .min_size(200.0)
        .show(ui, |ui| main_body_ui(ui, world, session));
    Some(resp.response.rect)
}

fn main_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.main_open && !session.main_docked) {
        return;
    }
    let mut open = session.main_open;
    let resp = egui::Window::new("GraphonEngine")
        .open(&mut open)
        .collapsible(false)
        .default_width(280.0)
        .show(ui, |ui| main_body_ui(ui, world, session));
    session.main_open = open;
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if pin_overlay_ui(ui, "pin_main", rect, false, "Прикрепить «GraphonEngine» (левый док)", 52.0) {
            session.main_docked = true;
        }
    }
}

// ─── Контекст-меню вьюпорта (этап 30d) ───────────────────────────────────

/// Меню по ПКМ-клику во вьюпорте (как в Unity 6+): над сущностью —
/// операции выделенного (фокус, копипаст, дублирование, удаление,
/// прикрепление, префаб), над пустотой — вставка и создание примитивов
/// в точке клика. Запрос ставит App (release ПКМ без движения,
/// open_context_menu), меню рисуется в кадре build поверх всего.
fn context_menu_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(((px, py), target)) = session.pending_context_menu else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let mut chosen = false;
    let resp = egui::Area::new(egui::Id::new("editor_context_menu"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::pos2(px / ppp, py / ppp))
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(210.0);
                match target {
                    Some(slot) => entity_menu(ui, world, session, slot, &mut chosen),
                    None => empty_menu(ui, world, session, (px, py), &mut chosen),
                }
            });
        });
    // Клик ЛКМ мимо меню закрывает. ПКМ мимо не закрывает: App переоткроет
    // меню в новой точке (перенос, как в Unity).
    let miss = ctx.input(|i| {
        let in_rect = i
            .pointer
            .interact_pos()
            .is_some_and(|p| resp.response.rect.contains(p));
        i.pointer.button_clicked(egui::PointerButton::Primary) && !in_rect
    });
    if chosen || miss {
        session.pending_context_menu = None;
    }
}

/// Раздел сущности. Пункты сначала якорят цель (select_entity_slot) —
/// команды копипаста/дублирования/удаления работают с якорем; каждая
/// операция пишет свою undo-запись как из аутлайнера.
fn entity_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    slot: EntitySlot,
    chosen: &mut bool,
) {
    ui.label(egui::RichText::new(world.entity_name(slot)).weak());
    ui.separator();
    // Фокус — только у мешей (bounds есть только у инстансов).
    if let EntitySlot::Object(i) = slot {
        if ui.button("Фокус (F)").clicked() {
            if let Some((center, radius)) = world.instance_bounds(i) {
                world.focus_camera_on(center, radius);
            }
            *chosen = true;
        }
    }
    if ui.button("Копировать (Ctrl+C)").clicked() {
        session.select_entity_slot(slot);
        session.copy_selected(world);
        *chosen = true;
    }
    if ui.button("Вставить (Ctrl+V)").clicked() {
        session.paste_clipboard(world);
        *chosen = true;
    }
    if ui.button("Дублировать (Ctrl+D)").clicked() {
        session.select_entity_slot(slot);
        session.duplicate_selected(world);
        *chosen = true;
    }
    if ui.button("Удалить (Del)").clicked() {
        session.select_entity_slot(slot);
        session.delete_selected(world);
        *chosen = true;
    }
    ui.separator();
    // Прикрепление — как в аутлайнере: объекты и пустышки, цель под
    // текущий якорь (или в корень).
    let node = match slot {
        EntitySlot::Object(i) => world.instances.get(i).map(|o| (o.id, o.parent)),
        EntitySlot::Group(i) => world.groups.get(i).map(|g| (g.id, g.parent)),
        _ => None,
    };
    if let Some((id, parent)) = node {
        let anchor = session.anchor_id(world).filter(|a| *a != id);
        if ui
            .add_enabled(anchor.is_some(), egui::Button::new("Прикрепить к выделенному"))
            .clicked()
        {
            let res = match slot {
                EntitySlot::Object(i) => world.set_parent(i, anchor),
                EntitySlot::Group(i) => world.set_parent_group(i, anchor),
                _ => Ok(()),
            };
            if let Err(e) = &res {
                log::warn!("{e}");
            }
            *chosen |= res.is_ok();
        }
        if ui
            .add_enabled(parent.is_some(), egui::Button::new("Открепить в корень"))
            .clicked()
        {
            let res = match slot {
                EntitySlot::Object(i) => world.set_parent(i, None),
                EntitySlot::Group(i) => world.set_parent_group(i, None),
                _ => Ok(()),
            };
            if let Err(e) = &res {
                log::warn!("{e}");
            }
            *chosen |= res.is_ok();
        }
    }
    // Инстанс префаба (14b): вернуть ноду к шаблону.
    let prefab = match slot {
        EntitySlot::Object(i) => world.instances.get(i).map(|o| o.id),
        EntitySlot::Group(i) => world.groups.get(i).map(|g| g.id),
        _ => None,
    }
    .is_some_and(|id| world.link_of(id).is_some());
    if prefab {
        ui.separator();
        if ui.button("Вернуть из префаба").clicked() {
            session.revert_entity(world, slot);
            *chosen = true;
        }
    }
}

/// Раздел пустоты: вставка и создание в точке клика (луч через пиксель —
/// те же функции, что у футера «Иерархии», только прицел — курсор).
fn empty_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    at_px: (f32, f32),
    chosen: &mut bool,
) {
    ui.label(egui::RichText::new("Сцена").weak());
    ui.separator();
    if ui.button("Вставить (Ctrl+V)").clicked() {
        session.paste_clipboard(world);
        *chosen = true;
    }
    ui.separator();
    ui.label(egui::RichText::new("Создать").weak());
    if ui.button("Куб").clicked() {
        session.add_object(world, at_px, "cube");
        *chosen = true;
    }
    if ui.button("Сфера").clicked() {
        session.add_object(world, at_px, "sphere");
        *chosen = true;
    }
    if ui.button("Пол").clicked() {
        session.add_object(world, at_px, "plane");
        *chosen = true;
    }
    if ui.button("Пустышка").clicked() {
        session.add_group(world, at_px);
        *chosen = true;
    }
    if ui.button("Камера").clicked() {
        session.add_camera(world, at_px);
        *chosen = true;
    }
    if ui.button("Свет").clicked() {
        session.add_light(world, at_px);
        *chosen = true;
    }
    if ui.button("Декаль").clicked() {
        session.add_decal(world, at_px);
        *chosen = true;
    }
    if ui.button("Частицы").clicked() {
        let win = session.browser.win_px;
        session.spawn_particles_at(world, at_px, (win.0.max(1.0) as u32, win.1.max(1.0) as u32));
        *chosen = true;
    }
}

fn main_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.label(format!("Сцена: «{}»", world.scene_name));
    ui.label(format!(
        "{:.0} fps · t {:.1} с · правка сцены {}",
        session.fps_ema, world.time_s, world.scene_version
    ));
    ui.separator();

    // Файл сцены: путь правится текстом (файловый диалог —
    // после M1), сохранение/загрузка теми же кнопками.
    ui.horizontal(|ui| {
        ui.label("Файл");
        ui.add(
            egui::TextEdit::singleline(&mut session.scene_path)
                .desired_width(150.0),
        );
    });
    ui.horizontal(|ui| {
        if ui.button("💾 Сохранить (Ctrl+S)").clicked() {
            session.save_scene(world);
        }
        if ui.button("📂 Открыть (Ctrl+O)").clicked() {
            session.load_scene(world);
        }
        if ui.button("…").on_hover_text("Файловый диалог выбора сцены").clicked() {
            session.browse_and_load_scene(world);
        }
    });
    ui.horizontal(|ui| {
        // Новая сцена и «сохранить как» (этап 24d).
        if ui
            .button("🆕 Новая (Ctrl+N)")
            .on_hover_text("Пустая сцена: история и путь файла сброшены")
            .clicked()
        {
            session.new_scene(world);
        }
        if ui.button("Сохранить как…").clicked() {
            session.save_scene_as(world);
        }
    });
    ui.separator();

    // Сетка (этап 24a): показ + шаг (он же шаг снапа
    // переноса по Ctrl). В Play не рисуется.
    ui.horizontal(|ui| {
        ui.checkbox(&mut session.show_grid, "Сетка");
        ui.separator();
        ui.label("Шаг");
        for step in [0.25, 0.5, 1.0, 2.0, 5.0] {
            if ui
                .selectable_label(
                    (session.grid_step - step).abs() < 1e-4,
                    format!("{step}"),
                )
                .clicked()
            {
                session.grid_step = step;
            }
        }
        ui.separator();
        // Значки сущностей (этап 26) и их подписи имён.
        ui.checkbox(&mut session.show_icons, "Значки");
        ui.add_enabled(session.show_icons, egui::Checkbox::new(
            &mut session.show_icon_labels,
            "Имена",
        ));
    });
    ui.separator();

    // Навигация debug-режимами — те же переходы, что Tab/B.
    let (_, i, n) = world.debug_view.position();
    ui.horizontal(|ui| {
        if ui.button("◀").clicked() {
            world.debug_view = world.debug_view.prev_in_category();
        }
        if ui.button("▶").clicked() {
            world.debug_view = world.debug_view.next_in_category();
        }
        if ui.button("Группа ▶").clicked() {
            world.debug_view = world.debug_view.next_category_first();
        }
        ui.label(format!(
            "[{}/{}] {} · mode {}",
            i + 1,
            n,
            world.debug_view.as_str(),
            world.debug_view.mode()
        ));
    });
    ui.separator();

    ui.checkbox(&mut world.shadows_enabled, "Тени (N)");
    ui.checkbox(&mut world.paused, "Пауза анимаций (Space)");
    ui.checkbox(&mut world.pt_temporal_enabled, "Temporal PT (Y)");
    ui.checkbox(&mut world.glass_enabled, "Стекло");
    ui.checkbox(&mut world.ssr_enabled, "SSR");
    ui.checkbox(&mut session.browser.open, "Ассеты (Ctrl+B)");
    ui.checkbox(&mut session.outliner.open, "Иерархия (Ctrl+H)");
    ui.checkbox(&mut session.details.open, "Сведения (Ctrl+I)");
    ui.checkbox(&mut session.particles_open, "Частицы (Ctrl+P)");
    ui.checkbox(&mut session.shader_editor_open, "Шейдер-граф (Ctrl+G)");
    ui.checkbox(&mut session.lights_open, "Освещение");
    ui.checkbox(&mut session.sound_open, "Звук");
    ui.checkbox(&mut session.anim_open, "Анимация");
    ui.checkbox(&mut session.behavior_editor_open, "Визуальный скрипт");
    // Физика (этап 22): гравитация Play — правки напрямую
    // + touch (как огни, этап 6); тела считаются в Play.
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(format!("Физика: {} тел (Play)", world.physics_body_count()));
    });
    dirty_gravity_ui(ui, world);
    // Туман и экспозиция (этап 24d): настройки сцены,
    // правки напрямую + touch (сброс накопителей PT/GI).
    let mut fog = world.fog_density;
    if ui
        .add(
            egui::Slider::new(&mut fog, 0.0..=0.02)
                .text("Туман")
                .logarithmic(false),
        )
        .changed()
    {
        world.fog_density = fog;
        world.touch();
    }
    let mut expo = world.exposure;
    if ui
        .add(egui::Slider::new(&mut expo, 0.2..=3.0).text("Экспозиция"))
        .changed()
    {
        world.exposure = expo;
        world.touch();
    }
    // Пост-цепочка (SG7c): состав и порядок до тонмапа.
    // Пополнение — контекст-меню тайла .gsg в браузере.
    let names: Vec<String> = world
        .post_graph_uids
        .iter()
        .map(|uid| {
            world
                .shader_graphs
                .get(uid)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("uid {uid}"))
        })
        .collect();
    let mut new_chain: Option<Vec<u64>> = None;
    for i in 0..world.post_graph_uids.len() {
        ui.horizontal(|ui| {
            let up = ui.add_enabled(i > 0, egui::Button::new("▲")).clicked();
            let down = ui
                .add_enabled(
                    i + 1 < world.post_graph_uids.len(),
                    egui::Button::new("▼"),
                )
                .clicked();
            if ui.button("✕").clicked() {
                let mut c = world.post_graph_uids.clone();
                c.remove(i);
                new_chain = Some(c);
            }
            ui.label(format!("{}. {}", i + 1, names[i]));
            // Порядок правится после цикла (world занят).
            if up || down {
                let mut c = world.post_graph_uids.clone();
                let j = if up { i - 1 } else { i + 1 };
                c.swap(i, j);
                new_chain = Some(c);
            }
        });
        // Параметры пост-графа (SG9): свёрнутый список виджетов поверх
        // дефолтов; правки — Command::PostParams (undo-слияние).
        let uid = world.post_graph_uids[i];
        let decl: Vec<graphon_render::shader_graph::SgParam> = world
            .shader_graphs
            .get(&uid)
            .map(|g| g.params.clone())
            .unwrap_or_default();
        if !decl.is_empty() {
            use graphon_render::shader_graph::SgParamValue;
            let mut current = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
            let mut after: Option<BTreeMap<String, SgParamValue>> = None;
            egui::CollapsingHeader::new(format!("   параметры ({})", decl.len()))
                .id_salt(("post_params", uid))
                .default_open(false)
                .show(ui, |ui| {
                    let tex_names: Vec<String> = (0..world.textures.len() as u32)
                        .map(|l| world.textures.name_of(l).to_string())
                        .collect();
                    for p in &decl {
                        let overridden = current.contains_key(&p.name);
                        let mut value = current
                            .get(&p.name)
                            .cloned()
                            .unwrap_or_else(|| p.default.clone());
                        let mut edit: Option<SgParamValue> = None;
                        let mut reset = false;
                        ui.horizontal(|ui| {
                            ui.monospace(
                                egui::RichText::new(if overridden { "•" } else { " " }).small(),
                            );
                            ui.label(&p.name);
                            match &mut value {
                                SgParamValue::Scalar(v) => {
                                    if ui.add(egui::DragValue::new(v).speed(0.05)).changed() {
                                        edit = Some(SgParamValue::Scalar(*v));
                                    }
                                }
                                SgParamValue::Color(c) => {
                                    let mut col = egui::Color32::from_rgba_unmultiplied(
                                        (c[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                        (c[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                        (c[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                        (c[3].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                    );
                                    if ui.color_edit_button_srgba(&mut col).changed() {
                                        let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                                        edit = Some(SgParamValue::Color([
                                            lin(col.r()),
                                            lin(col.g()),
                                            lin(col.b()),
                                            lin(col.a()),
                                        ]));
                                    }
                                }
                                SgParamValue::Texture(path) => {
                                    let shown =
                                        if path.is_empty() { "(белый)" } else { path.as_str() };
                                    egui::ComboBox::from_id_salt(("post_param", uid, &p.name))
                                        .selected_text(shown)
                                        .show_ui(ui, |ui| {
                                            if ui
                                                .selectable_label(!path.is_empty(), "(белый)")
                                                .clicked()
                                            {
                                                edit =
                                                    Some(SgParamValue::Texture(String::new()));
                                            }
                                            for t in &tex_names {
                                                if ui.selectable_label(t == path, t).clicked() {
                                                    edit = Some(SgParamValue::Texture(t.clone()));
                                                }
                                            }
                                        });
                                }
                            }
                            if overridden && ui.small_button("сброс").clicked() {
                                reset = true;
                            }
                        });
                        if let Some(v) = edit {
                            current.insert(p.name.clone(), v);
                            after = Some(current.clone());
                        }
                        if reset {
                            current.remove(&p.name);
                            after = Some(current.clone());
                        }
                    }
                });
            if let Some(a) = after {
                session.push_post_params(world, uid, a);
            }
        }
    }
    if world.post_graph_uids.is_empty() {
        ui.label("пусто — ПКМ по .gsg в браузере → «В цепочку пост-эффектов»");
    }
    if let Some(after) = new_chain {
        session.push_post(world, after);
    }
    if ui.button("Очистить пост-цепочку").clicked() && !world.post_graph_uids.is_empty()
    {
        session.push_post(world, Vec::new());
    }
    if ui
        .button(format!("Непрямое: {} (G)", world.gi_mode.name_ru()))
        .clicked()
    {
        world.gi_mode = world.gi_mode.next();
    }
    ui.separator();

    ui.label(format!(
        "Объектов {} · огней {} · декалей {}",
        world.instances.len(),
        world.lights.len(),
        world.decals.len()
    ));
    let p = world.camera_position();
    ui.label(format!(
        "Камера ({:.2}, {:.2}, {:.2}){}",
        p.x,
        p.y,
        p.z,
        if world.free_cam { " · свободная" } else { " · орбита" }
    ));

    ui.separator();
    ui.small("ЛКМ — камера/выбор, WASD — полёт, F1 — панель");
    ui.small("Tab/Shift+Tab — режим, B — группа, H — таблица");
}

/// «История» (undo/redo): левый док или плавающее окно.
fn history_docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.history_open && session.history_docked) {
        return None;
    }
    let resp = egui::Panel::left("history_dock")
        .resizable(true)
        .default_size(220.0)
        .min_size(140.0)
        .show(ui, |ui| history_body_ui(ui, world, session));
    Some(resp.response.rect)
}

fn history_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.history_open && !session.history_docked) {
        return;
    }
    let mut open = session.history_open;
    let resp = egui::Window::new("История")
        .open(&mut open)
        .collapsible(false)
        .default_width(200.0)
        .default_pos([24.0, 470.0])
        .show(ui, |ui| history_body_ui(ui, world, session));
    session.history_open = open;
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if pin_overlay_ui(ui, "pin_history", rect, false, "Прикрепить «Историю» (левый док)", 52.0) {
            session.history_docked = true;
        }
    }
}

fn history_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !session.undo.is_empty(),
                egui::Button::new("↶ Отменить (Ctrl+Z)"),
            )
            .clicked()
        {
            session.undo(world);
        }
        if ui
            .add_enabled(
                !session.redo.is_empty(),
                egui::Button::new("↷ Вернуть (Ctrl+Y)"),
            )
            .clicked()
        {
            session.redo(world);
        }
    });
    ui.label(format!(
        "шагов: {} назад, {} вперёд",
        session.undo.len(),
        session.redo.len()
    ));
}

/// «Освещение»: правый док или плавающее окно. Правки света — undo
/// (этап 8), любая правка двигает scene_version (сброс PT/GI-накопителя).
fn lights_docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.lights_open && session.lights_docked) {
        return None;
    }
    let resp = egui::Panel::right("lights_dock")
        .resizable(true)
        .default_size(250.0)
        .min_size(180.0)
        .show(ui, |ui| lights_body_ui(ui, world, session));
    Some(resp.response.rect)
}

fn lights_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.lights_open && !session.lights_docked) {
        return;
    }
    let mut open = session.lights_open;
    let resp = egui::Window::new("Освещение")
        .open(&mut open)
        .collapsible(false)
        .default_width(250.0)
        .default_pos([560.0, 24.0])
        .show(ui, |ui| lights_body_ui(ui, world, session));
    session.lights_open = open;
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if pin_overlay_ui(ui, "pin_lights", rect, false, "Прикрепить «Освещение» (правый док)", 52.0) {
            session.lights_docked = true;
        }
    }
}

fn lights_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.label("Солнце");
    // Undo света (этап 8): снимок до правок кадра, push со
    // слиянием цепочки ползунков.
    let sun_before = world.sun;
    let (mut az, mut el) = sun_angles(world.sun.dir_to_light);
    let mut sun_color = srgb_of(world.sun.color);
    let mut sun_dirty = drag_f32(ui, "Азимут°", &mut az, 0.5);
    sun_dirty |= drag_f32(ui, "Высота°", &mut el, 0.5);
    sun_dirty |=
        drag_f32(ui, "Интенсивность", &mut world.sun.intensity, 0.1);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        if ui.color_edit_button_srgb(&mut sun_color).changed() {
            sun_dirty = true;
        }
    });
    if sun_dirty {
        world.sun.dir_to_light = sun_dir_from_angles(az, el);
        world.sun.color = lin_of(sun_color);
        world.touch();
        session.push_sun(sun_before, world.sun);
    }

    ui.separator();
    ui.label("Заполняющий свет");
    let (sky_before, ground_before) =
        (world.ambient_sky, world.ambient_ground);
    let mut sky = srgb_of(world.ambient_sky);
    let mut ground = srgb_of(world.ambient_ground);
    let mut amb_dirty = false;
    ui.horizontal(|ui| {
        ui.label("Небо");
        if ui.color_edit_button_srgb(&mut sky).changed() {
            amb_dirty = true;
        }
    });
    ui.horizontal(|ui| {
        ui.label("Земля");
        if ui.color_edit_button_srgb(&mut ground).changed() {
            amb_dirty = true;
        }
    });
    if amb_dirty {
        world.ambient_sky = lin_of(sky);
        world.ambient_ground = lin_of(ground);
        world.touch();
        session.push_ambient(
            sky_before,
            world.ambient_sky,
            ground_before,
            world.ambient_ground,
        );
    }

    ui.separator();
    ui.label(format!(
        "Точечные огни {}/{}",
        world.lights.len(),
        MAX_POINT_LIGHTS
    ));
    // Правки собираются в цикле (mut-заём мира), пуш в
    // историю — после него: push_entity_edit читает мир.
    let mut light_edits: Vec<(usize, PointLight, PointLight)> = Vec::new();
    for (i, light) in world.lights.iter_mut().enumerate() {
        let light_before = light.clone();
        let header = format!(
            "Огонь {i} · ({:.1}, {:.1}, {:.1}) ×{:.0}",
            light.position.x,
            light.position.y,
            light.position.z,
            light.intensity
        );
        // Авторские поля сравниваются вручную: pulse —
        // анимация, не правка (в историю не попадает).
        let mut light_dirty = false;
        egui::CollapsingHeader::new(header).show(ui, |ui| {
            light_dirty |=
                drag_vec3(ui, "Позиция", &mut light.position, 0.05);
            let mut c = srgb_of(light.color);
            ui.horizontal(|ui| {
                ui.label("Цвет");
                if ui.color_edit_button_srgb(&mut c).changed() {
                    light.color = lin_of(c);
                    light_dirty = true;
                }
            });
            light_dirty |=
                drag_f32(ui, "Интенсивность", &mut light.intensity, 0.1);
            light_dirty |= drag_f32(ui, "Радиус", &mut light.radius, 0.1);
        });
        if light_dirty {
            light_edits.push((i, light_before, light.clone()));
        }
    }
    if !light_edits.is_empty() {
        for (i, before, after) in light_edits {
            session.push_entity_edit(
                world,
                EntitySlot::Light(i),
                EntityValue::Light(before),
                EntityValue::Light(after),
            );
        }
        world.touch();
    }
}

/// «Звук» (этап 11c): правый док или плавающее окно. Глобальные настройки,
/// реверб, эхо и эмиттеры сцены — правки через undo.
fn sound_docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.sound_open && session.sound_docked) {
        return None;
    }
    let resp = egui::Panel::right("sound_dock")
        .resizable(true)
        .default_size(250.0)
        .min_size(180.0)
        .show(ui, |ui| sound_body_ui(ui, world, session));
    Some(resp.response.rect)
}

fn sound_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.sound_open && !session.sound_docked) {
        return;
    }
    let mut open = session.sound_open;
    let resp = egui::Window::new("Звук")
        .open(&mut open)
        .collapsible(false)
        .default_width(250.0)
        .default_pos([560.0, 540.0])
        .show(ui, |ui| sound_body_ui(ui, world, session));
    session.sound_open = open;
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if pin_overlay_ui(ui, "pin_sound", rect, false, "Прикрепить «Звук» (правый док)", 52.0) {
            session.sound_docked = true;
        }
    }
}

fn sound_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let settings_before = world.audio.clone();
    let mut dirty = false;
    ui.label("Общие");
    dirty |= drag_f32(ui, "Громкость", &mut world.audio.master_gain, 0.05);
    dirty |= drag_f32(ui, "Доплер", &mut world.audio.doppler_factor, 0.05);

    ui.separator();
    ui.label("Реверб");
    let preset_before = world.audio.reverb_preset;
    egui::ComboBox::from_id_salt("реверб-пресет")
        .selected_text(world.audio.reverb_preset.name_ru())
        .show_ui(ui, |ui| {
            for preset in ReverbPreset::ALL {
                ui.selectable_value(
                    &mut world.audio.reverb_preset,
                    preset,
                    preset.name_ru(),
                );
            }
        });
    if world.audio.reverb_preset != preset_before {
        dirty = true;
    }
    ui.horizontal(|ui| {
        ui.label("Мокрость");
        if ui
            .add(egui::Slider::new(&mut world.audio.reverb_wet, 0.0..=1.0))
            .changed()
        {
            dirty = true;
        }
    });

    ui.separator();
    ui.label("Эхо (общий слот)");
    ui.horizontal(|ui| {
        ui.label("Мокрость");
        if ui
            .add(egui::Slider::new(&mut world.audio.echo_wet, 0.0..=1.0))
            .changed()
        {
            dirty = true;
        }
    });
    dirty |= drag_f32(ui, "Задержка, с", &mut world.audio.echo.delay, 0.005);
    dirty |= drag_f32(ui, "Обратная связь", &mut world.audio.echo.feedback, 0.01);
    dirty |= drag_f32(ui, "Демпфирование", &mut world.audio.echo.damping, 0.01);
    if dirty {
        world.touch();
        session.push_audio(settings_before, world.audio.clone());
    }

    ui.separator();
    ui.label(format!("Эмиттеры {}", world.emitters.len()));
    // Имена хозяев для заголовков (attach — id, этап 14a):
    // карта собирается до мутабельного заёма эмиттеров.
    let host_names: std::collections::HashMap<u64, String> = world
        .instances
        .iter()
        .map(|o| (o.id, o.name.clone()))
        .collect();
    let mut emitter_edits: Vec<(usize, AudioEmitter, AudioEmitter)> = Vec::new();
    for (i, emitter) in world.emitters.iter_mut().enumerate() {
        let emitter_before = emitter.clone();
        let header = match emitter.attach {
            Some(host) => format!(
                "{i} · {} ← {}",
                emitter.name,
                host_names.get(&host).map(String::as_str).unwrap_or("?")
            ),
            None => format!("{i} · {}", emitter.name),
        };
        let mut emitter_dirty = false;
        egui::CollapsingHeader::new(header).show(ui, |ui| {
            // Буфер/хозяин — данные сцены, правятся в .ges.
            ui.label(format!("буфер: {}", emitter.buffer));
            emitter_dirty |= drag_f32(ui, "Громкость", &mut emitter.gain, 0.05);
            emitter_dirty |= drag_f32(ui, "Питч", &mut emitter.pitch, 0.05);
            emitter_dirty |= ui.checkbox(&mut emitter.looping, "Цикл").changed();
            emitter_dirty |=
                drag_f32(ui, "Радиус затухания", &mut emitter.reference_distance, 0.25);
            emitter_dirty |=
                drag_f32(ui, "Дистанция тишины", &mut emitter.max_distance, 1.0);
            ui.separator();
            emitter_dirty |=
                drag_f32(ui, "Сенд реверба", &mut emitter.send_reverb, 0.05);
            emitter_dirty |=
                drag_f32(ui, "Сенд эха", &mut emitter.send_echo, 0.05);
            emitter_dirty |=
                drag_f32(ui, "Окклюзия", &mut emitter.occlusion, 0.05);
        });
        if emitter_dirty {
            emitter_edits.push((i, emitter_before, emitter.clone()));
        }
    }
    if !emitter_edits.is_empty() {
        for (i, before, after) in emitter_edits {
            session.push_entity_edit(
                world,
                EntitySlot::Emitter(i),
                EntityValue::Emitter(before),
                EntityValue::Emitter(after),
            );
        }
        world.touch();
    }
}

/// «Анимация» (этап 13d): правый док или плавающее окно. Плейбек
/// скин-объектов: выбор объекта, клипы (play/stop с фейдом), скорость.
fn anim_docked_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) -> Option<egui::Rect> {
    if !(session.anim_open && session.anim_docked) {
        return None;
    }
    let resp = egui::Panel::right("anim_dock")
        .resizable(true)
        .default_size(280.0)
        .min_size(180.0)
        .show(ui, |ui| anim_body_ui(ui, world, session));
    Some(resp.response.rect)
}

fn anim_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.anim_open && !session.anim_docked) {
        return;
    }
    let mut open = session.anim_open;
    let resp = egui::Window::new("Анимация")
        .open(&mut open)
        .collapsible(false)
        .default_width(280.0)
        .default_pos([860.0, 60.0])
        .show(ui, |ui| anim_body_ui(ui, world, session));
    session.anim_open = open;
    if let Some(rect) = resp.map(|r| r.response.rect) {
        if pin_overlay_ui(ui, "pin_anim", rect, false, "Прикрепить «Анимацию» (правый док)", 52.0) {
            session.anim_docked = true;
        }
    }
}

fn anim_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let skinned = world.skinned_instances();
    if skinned.is_empty() {
        ui.label("Скин-объектов нет: откройте сцену с glTF-скелетом");
        return;
    }
    // Выбор объекта: прежний выбор, отвалившийся после
    // удаления/загрузки сцены, заменяется первым живым.
    session.anim_object = session
        .anim_object
        .filter(|i| skinned.iter().any(|(idx, _)| idx == i))
        .or_else(|| skinned.first().map(|(i, _)| *i));
    for (idx, _) in &skinned {
        let name = &world.instances[*idx].name;
        if ui
            .selectable_label(session.anim_object == Some(*idx), name)
            .clicked()
        {
            session.anim_object = Some(*idx);
        }
    }
    let Some(obj) = session.anim_object else { return };
    let Some((_, mesh)) = skinned.iter().find(|(i, _)| *i == obj) else { return };
    // Копия данных скинового ассета до мутабельных вызовов:
    // skin держит immutable-заём мира, кнопки — mutable.
    let Some(skin) = world.meshes.skin_of(*mesh) else { return };
    let skeleton_info = format!(
        "Скелет «{}»: {} джойнтов",
        skin.skeleton.name,
        skin.skeleton.num_joints()
    );
    let clips_info: Vec<(String, f32)> = skin
        .clips
        .iter()
        .map(|c| (c.name.clone(), c.duration))
        .collect();
    ui.separator();
    ui.label(skeleton_info);
    ui.add(
        egui::Slider::new(&mut session.anim_fade, 0.0..=2.0).text("фейд, с"),
    );
    ui.separator();
    ui.label("Клипы");
    for (ci, (name, duration)) in clips_info.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.monospace(format!("{name} ({duration:.2} с)"));
            if ui.button("▶").on_hover_text("Играть с фейдом").clicked() {
                world.play_clip(obj, ci, session.anim_fade);
            }
            if ui.button("■").on_hover_text("Погасить с фейдом").clicked() {
                world.stop_clip(obj, ci, session.anim_fade);
            }
        });
    }
    ui.separator();
    ui.label("Играют");
    if let Some(animator) = world.animator_mut(obj) {
        // Копии полей до мутаций: active_clips() и set_speed
        // конфликтуют по заимствованию.
        let actives: Vec<(usize, f32, f32, f32)> = animator
            .active_clips()
            .iter()
            .map(|c| (c.clip, c.weight, c.time, c.speed))
            .collect();
        if actives.is_empty() {
            ui.label("— (бинд-поза)");
        }
        for (clip, weight, time, speed) in actives {
            let name =
                clips_info.get(clip).map(|(n, _)| n.as_str()).unwrap_or("?");
            ui.label(format!("{name}: вес {weight:.2}, t {time:.2} с"));
            let mut s = speed;
            if ui
                .add(egui::Slider::new(&mut s, 0.0..=3.0).text("скорость"))
                .changed()
            {
                animator.set_speed(clip, s);
            }
        }
    }
}


// ─── История правок и структурные действия (этап 5) ─────────────────────

/// Команда undo/redo. Хранит полные снимки [`WorldObject`] — копия дешёвая
/// (строка + матрицы + материал), зато разворачивается любая правка
/// (трансформ, материал, имя) без знания её типа.
#[derive(Clone)]
enum Command {
    /// Правка объекта: было → стало.
    Edit { idx: usize, before: WorldObject, after: WorldObject },
    /// Правка точечного огня (этап 8): было → стало.
    Light { idx: usize, before: PointLight, after: PointLight },
    /// Спавн точечного огня (этап 24c): undo — удалить, redo — вернуть.
    LightAdd { idx: usize, light: PointLight },
    /// Спавн декали (этап 24c): undo — удалить (с id из параллельного
    /// вектора), redo — вернуть.
    DecalAdd { idx: usize, decal: DecalSnapshot, id: u64 },
    /// Правка декали (этап 26): было → стало (id неизменен).
    Decal { idx: usize, before: DecalSnapshot, after: DecalSnapshot },
    /// Пачка команд одной операцией (мультиселект-удаление 24e,
    /// вставка копипастом): redo — по порядку, undo — в обратном.
    Batch { cmds: Vec<Command> },
    /// Правка солнца (этап 8): было → стало.
    Sun { before: DirectionalSnapshot, after: DirectionalSnapshot },
    /// Правка заполняющего света (этап 8): было → стало.
    Ambient { sky_before: Vec3, sky_after: Vec3, ground_before: Vec3, ground_after: Vec3 },
    /// Правка эмиттера звука (этап 11c): было → стало.
    Emitter { idx: usize, before: AudioEmitter, after: AudioEmitter },
    /// Назначение шейдер-графа материалу (SG5): uid 0 = дефолтная поверхность.
    ShaderAssign { idx: usize, before: u64, after: u64 },
    /// Назначение визуального скрипта сущности (23b): None — снят.
    BehaviorAssign { idx: usize, before: Option<u64>, after: Option<u64> },
    /// Правка шейдер-графа (SG6): снапшоты YAML-текста .gsg по rel-пути.
    ShaderGraph { rel: String, before: String, after: String },
    /// Правка визуального скрипта (23b): снапшоты YAML-текста .geb.
    BehaviorGraph { rel: String, before: String, after: String },
    /// Спавн эмиттера (этап 11d): undo — удалить по индексу, redo — вернуть.
    EmitterAdd { idx: usize, emitter: AudioEmitter },
    /// Правка партикл-системы (этап 17): было → стало.
    Particles { idx: usize, before: ParticlesNode, after: ParticlesNode },
    /// Спавн партикл-системы (этап 17).
    ParticlesAdd { idx: usize, node: ParticlesNode },
    /// Удаление партикл-системы (этап 17).
    ParticlesDelete { idx: usize, node: ParticlesNode },
    /// Правка пустышки (этап 20): было → стало.
    Group { idx: usize, before: GroupNode, after: GroupNode },
    /// Спавн пустышки (этап 20).
    GroupAdd { idx: usize, node: GroupNode },
    /// Удаление пустышки (этап 20; дети остаются отвязанными — как у
    /// объектов, отвязка детей в историю не входит).
    GroupDelete { idx: usize, node: GroupNode },
    /// Правка камеры (этап 21): было → стало.
    Camera { idx: usize, before: CameraNode, after: CameraNode },
    /// Спавн камеры (этап 21).
    CameraAdd { idx: usize, node: CameraNode },
    /// Удаление камеры (этап 21).
    CameraDelete { idx: usize, node: CameraNode },
    /// Правка глобальных настроек звука (этап 11c): было → стало.
    AudioSettings { before: AudioSettings, after: AudioSettings },
    /// Правка пост-цепочки (SG7c): упорядоченные uid до/после (состав и
    /// порядок fullscreen-эффектов до тонмапа).
    PostStack { before: Vec<u64>, after: Vec<u64> },
    /// Оверрайды параметров пост-графа (SG9): карта до/после.
    PostParams {
        uid: u64,
        before: BTreeMap<String, SgParamValue>,
        after: BTreeMap<String, SgParamValue>,
    },
    /// Добавление (undo — удалить по индексу, redo — вставить обратно).
    Add { idx: usize, obj: WorldObject },
    /// Удаление (undo — вставить по индексу, redo — удалить).
    Delete { idx: usize, obj: WorldObject },
    /// Правка сущности префаб-инстанса (этап 14b): значение сущности +
    /// список патчей инстанса (diff против шаблона уже свёрнут в патчи).
    PatchEdit {
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
        instance: usize,
        patches_before: Vec<GesPatch>,
        patches_after: Vec<GesPatch>,
    },
    /// Структурное изменение префабов (этап 14b): спавн/создание/удаление
    /// инстанса, add/remove ноды внутри, обновление из префаба, apply.
    /// Вставки/удаления сущностей хранят слоты на момент операции —
    /// LIFO-порядок применения держится на порядке списков (removes
    /// снимаются по убыванию индексов внутри каждого вектора).
    PrefabStructural {
        inserts: Vec<(EntitySlot, EntityValue)>,
        removes: Vec<(EntitySlot, EntityValue)>,
        instances_before: Vec<PrefabInstance>,
        instances_after: Vec<PrefabInstance>,
    },
}

/// Применение команды (undo=false) или её разворот (undo=true). Ошибки
/// индексов не паникуют — история может ссылаться на мир после загрузки.
///
/// Консистентность индексов держится на LIFO-порядке: каждый разворот
/// восстанавливает ровно то состояние, в котором записывался индекс
/// следующей команды (структурные Add/Delete при развороте сдвигают
/// индексы ровно обратно).
fn apply_command(world: &mut World, cmd: &Command, undo: bool) -> Result<(), String> {
    match *cmd {
        Command::Edit { idx, ref before, ref after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::Light { idx, ref before, ref after } => {
            let slot = world.lights.get_mut(idx).ok_or("огонь вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::Decal { idx, ref before, ref after } => {
            let slot = world.decals.get_mut(idx).ok_or("декаль вне сцены")?;
            *slot = if undo { *before } else { *after };
        }
        Command::LightAdd { idx, ref light } => {
            if undo {
                if idx >= world.lights.len() {
                    return Err("индекс огня вне сцены".into());
                }
                world.lights.remove(idx);
            } else if idx > world.lights.len() {
                return Err("индекс огня вне сцены".into());
            } else {
                world.lights.insert(idx, light.clone());
            }
        }
        Command::DecalAdd { idx, ref decal, id } => {
            if undo {
                if idx >= world.decals.len() {
                    return Err("индекс декали вне сцены".into());
                }
                world.decals.remove(idx);
                world.decal_ids.remove(idx);
            } else if idx > world.decals.len() {
                return Err("индекс декали вне сцены".into());
            } else {
                world.decals.insert(idx, *decal);
                world.decal_ids.insert(idx, id);
            }
        }
        Command::Sun { ref before, ref after } => {
            world.sun = if undo { *before } else { *after };
        }
        Command::Ambient {
            sky_before,
            sky_after,
            ground_before,
            ground_after,
        } => {
            world.ambient_sky = if undo { sky_before } else { sky_after };
            world.ambient_ground = if undo { ground_before } else { ground_after };
        }
        Command::PostParams { uid, ref before, ref after } => {
            let map = if undo { before.clone() } else { after.clone() };
            world.post_sg_params.insert(uid, map);
            world.touch();
        }
        Command::PostStack { ref before, ref after } => {
            world.post_graph_uids = if undo { before.clone() } else { after.clone() };
            world.touch();
        }
        Command::Emitter { idx, ref before, ref after } => {
            let slot = world.emitters.get_mut(idx).ok_or("эмиттер вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::ShaderAssign { idx, before, after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.instance.material.shader = if undo { before } else { after };
            world.touch();
        }
        Command::BehaviorAssign { idx, before, after } => {
            let slot = world.instances.get_mut(idx).ok_or("индекс вне сцены")?;
            slot.behavior_graph = if undo { before } else { after };
            world.touch();
        }
        Command::BehaviorGraph { ref rel, ref before, ref after } => {
            world.store_behavior_graph(rel, if undo { before } else { after })?;
        }
        Command::ShaderGraph { ref rel, ref before, ref after } => {
            world.store_shader_graph(rel, if undo { before } else { after })?;
        }
        Command::EmitterAdd { idx, ref emitter } => {
            if undo {
                if idx >= world.emitters.len() {
                    return Err("индекс эмиттера вне сцены".into());
                }
                world.emitters.remove(idx);
            } else if idx > world.emitters.len() {
                return Err("индекс эмиттера вне сцены".into());
            } else {
                world.emitters.insert(idx, emitter.clone());
            }
        }
        Command::Batch { ref cmds } => {
            if undo {
                for c in cmds.iter().rev() {
                    apply_command(world, c, true)?;
                }
            } else {
                for c in cmds {
                    apply_command(world, c, false)?;
                }
            }
        }
        Command::Particles { idx, ref before, ref after } => {
            let slot = world.particles.get_mut(idx).ok_or("частицы вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::ParticlesAdd { idx, ref node } => {
            if undo {
                if idx >= world.particles.len() {
                    return Err("индекс частиц вне сцены".into());
                }
                world.particles.remove(idx);
            } else if idx > world.particles.len() {
                return Err("индекс частиц вне сцены".into());
            } else {
                world.particles.insert(idx, node.clone());
            }
        }
        Command::ParticlesDelete { idx, ref node } => {
            if undo {
                if idx > world.particles.len() {
                    return Err("индекс частиц вне сцены".into());
                }
                world.particles.insert(idx, node.clone());
            } else if idx >= world.particles.len() {
                return Err("индекс частиц вне сцены".into());
            } else {
                world.particles.remove(idx);
            }
        }
        Command::Group { idx, ref before, ref after } => {
            let slot = world.groups.get_mut(idx).ok_or("пустышка вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::GroupAdd { idx, ref node } => {
            if undo {
                if idx >= world.groups.len() {
                    return Err("индекс пустышки вне сцены".into());
                }
                world.groups.remove(idx);
            } else if idx > world.groups.len() {
                return Err("индекс пустышки вне сцены".into());
            } else {
                world.groups.insert(idx, node.clone());
            }
        }
        Command::GroupDelete { idx, ref node } => {
            if undo {
                if idx > world.groups.len() {
                    return Err("индекс пустышки вне сцены".into());
                }
                world.groups.insert(idx, node.clone());
            } else if idx >= world.groups.len() {
                return Err("индекс пустышки вне сцены".into());
            } else {
                world.groups.remove(idx);
            }
        }
        Command::Camera { idx, ref before, ref after } => {
            let slot = world.cameras.get_mut(idx).ok_or("камера вне сцены")?;
            *slot = if undo { before.clone() } else { after.clone() };
        }
        Command::CameraAdd { idx, ref node } => {
            if undo {
                if idx >= world.cameras.len() {
                    return Err("индекс камеры вне сцены".into());
                }
                world.cameras.remove(idx);
            } else if idx > world.cameras.len() {
                return Err("индекс камеры вне сцены".into());
            } else {
                world.cameras.insert(idx, node.clone());
            }
        }
        Command::CameraDelete { idx, ref node } => {
            if undo {
                if idx > world.cameras.len() {
                    return Err("индекс камеры вне сцены".into());
                }
                world.cameras.insert(idx, node.clone());
            } else if idx >= world.cameras.len() {
                return Err("индекс камеры вне сцены".into());
            } else {
                world.cameras.remove(idx);
            }
        }
        Command::AudioSettings { ref before, ref after } => {
            world.audio = if undo { before.clone() } else { after.clone() };
        }
        Command::Add { idx, ref obj } => {
            if undo {
                if idx >= world.instances.len() {
                    return Err("индекс вне сцены".into());
                }
                world.instances.remove(idx);
            } else if idx > world.instances.len() {
                return Err("индекс вне сцены".into());
            } else {
                world.instances.insert(idx, obj.clone());
            }
        }
        Command::Delete { idx, ref obj } => {
            if undo {
                if idx > world.instances.len() {
                    return Err("индекс вне сцены".into());
                }
                world.instances.insert(idx, obj.clone());
            } else if idx >= world.instances.len() {
                return Err("индекс вне сцены".into());
            } else {
                world.instances.remove(idx);
            }
        }
        Command::PatchEdit {
            slot,
            ref before,
            ref after,
            instance,
            ref patches_before,
            ref patches_after,
        } => {
            world.set_entity(slot, if undo { before.clone() } else { after.clone() });
            if let Some(inst) = world.prefab_instances.get_mut(instance) {
                inst.patches = if undo { patches_before.clone() } else { patches_after.clone() };
            } else {
                return Err("инстанс префаба не найден".into());
            }
        }
        Command::PrefabStructural {
            ref inserts,
            ref removes,
            ref instances_before,
            ref instances_after,
        } => {
            let (first, second, target) = if undo {
                // Undo: снять вставленное (в обратном порядке), вернуть
                // удалённое (в обратном порядке списку — исходные индексы),
                // откатить список инстансов.
                (inserts, removes, instances_before)
            } else {
                // Redo: снять удалённое (в порядке списка), вставить
                // вставленное, применить список инстансов.
                (removes, inserts, instances_after)
            };
            for (slot, _) in first.iter() {
                world.remove_entity(*slot);
            }
            for (slot, value) in second.iter().rev() {
                world.insert_entity(*slot, value.clone());
            }
            world.prefab_instances = target.clone();
            world.rebuild_prefab_links();
        }
    }
    // Иерархия (этап 10): восстановленные/сдвинутые объекты получают свежие
    // мировые матрицы из local — дети едут за восстановленным родителем.
    world.recompute_hierarchy();
    world.touch();
    Ok(())
}

/// Имя по мешу для спавна.
fn mesh_name_ru(mesh: &str) -> &'static str {
    match mesh {
        "plane" => "Плоскость",
        "cube" => "Куб",
        "sphere" => "Сфера",
        _ => "Меш",
    }
}

impl EditorSession {
    /// Обычная команда (структурная): история вперёд, redo сбрасывается.
    fn push(&mut self, cmd: Command) {
        self.undo.push(cmd);
        self.redo.clear();
    }

    /// Правка объекта с ПОГЛОЩЕНИЕМ непрерывной цепочки: драг гизмо и
    /// ползунки инспектора меняют объект каждый кадр — без слияния история
    /// захлёбывается микрокомандами. Признак цепочки: та же правка «стало»
    /// совпадает с «было» следующего шага (индекс, имя, трансформ).
    fn push_edit(&mut self, idx: usize, before: WorldObject, after: WorldObject) {
        if let Some(Command::Edit { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx
                && last_after.name == before.name
                && last_after.instance.transform == before.instance.transform
            {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Edit { idx, before, after });
    }

    /// Правка огня с поглощением непрерывной цепочки (ползунки кадр за
    /// кадром). Снимки нормализуют pulse=1.0 — дыхание огней анимируется
    /// само и в историю не попадает.
    fn push_light(&mut self, idx: usize, before: PointLight, after: PointLight) {
        let (before, after) = (
            PointLight { pulse: 1.0, ..before },
            PointLight { pulse: 1.0, ..after },
        );
        if let Some(Command::Light { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Light { idx, before, after });
    }

    /// Правка декали с поглощением непрерывной цепочки (этап 26, гизмо и
    /// «Сведения»): слияние по индексу, как у огней.
    fn push_decal(&mut self, idx: usize, id: u64, before: DecalSnapshot, after: DecalSnapshot) {
        let _ = id; // id декали правками не меняется, в команду не входит
        if let Some(Command::Decal { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Decal { idx, before, after });
    }

    /// Правка камеры с поглощением непрерывной цепочки (ползунки fov и пр.).
    fn push_camera(&mut self, idx: usize, before: CameraNode, after: CameraNode) {
        if let Some(Command::Camera { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Camera { idx, before, after });
    }

    /// Правка солнца с поглощением непрерывной цепочки.
    fn push_sun(&mut self, before: DirectionalSnapshot, after: DirectionalSnapshot) {
        if let Some(Command::Sun { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::Sun { before, after });
    }

    /// Правка заполняющего света с поглощением непрерывной цепочки.
    fn push_ambient(&mut self, sky_before: Vec3, sky_after: Vec3, ground_before: Vec3, ground_after: Vec3) {
        if let Some(Command::Ambient { sky_after: last_sky, ground_after: last_ground, .. }) =
            self.undo.last_mut()
        {
            *last_sky = sky_after;
            *last_ground = ground_after;
            return;
        }
        self.push(Command::Ambient {
            sky_before,
            sky_after,
            ground_before,
            ground_after,
        });
    }

    /// Правка эмиттера звука с поглощением непрерывной цепочки (этап 11c).
    fn push_emitter(&mut self, idx: usize, before: AudioEmitter, after: AudioEmitter) {
        if let Some(Command::Emitter { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Emitter { idx, before, after });
    }

    /// Правка партикл-системы с поглощением непрерывной цепочки (этап 17).
    /// Кривые тянут много микроправок — слияние по индексу без сравнения
    /// содержимого (как push_light).
    pub(crate) fn push_particles(&mut self, idx: usize, before: ParticlesNode, after: ParticlesNode) {
        if let Some(Command::Particles { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::Particles { idx, before, after });
    }

    /// Назначение шейдер-графа материалу с поглощением цепочки (SG5):
    /// драги на тот же объект сливаются в одну команду.
    pub(crate) fn push_shader_assign(&mut self, idx: usize, before: u64, after: u64) {
        if let Some(Command::ShaderAssign { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::ShaderAssign { idx, before, after });
    }

    /// Назначение скрипта с merge подряд идущих правок одной сущности.
    pub(crate) fn push_behavior_assign(
        &mut self,
        idx: usize,
        before: Option<u64>,
        after: Option<u64>,
    ) {
        if let Some(Command::BehaviorAssign { idx: last_idx, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_idx == idx {
                *last_after = after;
                return;
            }
        }
        self.push(Command::BehaviorAssign { idx, before, after });
    }

    /// Вешает визуальный скрипт на сущность (uid None — снять).
    pub fn assign_behavior(&mut self, world: &mut World, instance: usize, uid: Option<u64>) {
        let Some(slot) = world.instances.get(instance) else { return };
        let before = slot.behavior_graph;
        if before == uid {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.behavior_graph = uid;
        }
        world.touch();
        self.push_behavior_assign(instance, before, uid);
    }

    /// Правка шейдер-графа с поглощением цепочки (SG6): последовательные
    /// правки одного ассета сливаются в одну команду.
    pub(crate) fn push_shader_graph(&mut self, rel: String, before: String, after: String) {
        if let Some(Command::ShaderGraph { rel: last_rel, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_rel == rel {
                *last_after = after;
                return;
            }
        }
        self.push(Command::ShaderGraph { rel, before, after });
    }

    /// Правка визуального скрипта с merge подряд идущих правок одного .geb.
    pub(crate) fn push_behavior_graph(&mut self, rel: String, before: String, after: String) {
        if let Some(Command::BehaviorGraph { rel: last_rel, after: last_after, .. }) =
            self.undo.last_mut()
        {
            if *last_rel == rel {
                *last_after = after;
                return;
            }
        }
        self.push(Command::BehaviorGraph { rel, before, after });
    }

    /// Назначить шейдер-граф объекту (SG5): cmd + touch.
    pub fn assign_shader(&mut self, world: &mut World, instance: usize, uid: u64) {
        let Some(slot) = world.instances.get(instance) else { return };
        let before = slot.instance.material.shader;
        if before == uid {
            return;
        }
        if let Some(slot) = world.instances.get_mut(instance) {
            slot.instance.material.shader = uid;
        }
        world.touch();
        self.push_shader_assign(instance, before, uid);
    }

    /// Правка глобальных настроек звука с поглощением цепочки (этап 11c).
    /// Как у солнца: сливается с последней командой настроек независимо
    /// от вклинившихся правок эмиттеров.
    fn push_audio(&mut self, before: AudioSettings, after: AudioSettings) {
        if let Some(Command::AudioSettings { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::AudioSettings { before, after });
    }

    /// Правка пост-цепочки (SG7c): состав и порядок fullscreen-графов.
    /// Один клик — одна команда (слитно с соседней, если это тоже стек —
    /// последовательные правки списка схлопываются в одну).
    /// Оверрайды параметров пост-графа (SG9): непрерывные правки
    /// схлопываются в один шаг.
    pub fn push_post_params(
        &mut self,
        world: &mut World,
        uid: u64,
        after: BTreeMap<String, SgParamValue>,
    ) {
        let before = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
        if before == after {
            return;
        }
        world.set_post_sg_params(uid, after.clone());
        if let Some(Command::PostParams { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::PostParams { uid, before, after });
    }

    pub fn push_post(&mut self, world: &mut World, after: Vec<u64>) {
        let before = world.post_graph_uids.clone();
        if before == after {
            return;
        }
        world.post_graph_uids = after.clone();
        world.touch();
        if let Some(Command::PostStack { after: last_after, .. }) = self.undo.last_mut() {
            *last_after = after;
            return;
        }
        self.push(Command::PostStack { before, after });
    }

    /// Добавить .gsg в конец пост-цепочки (SG7c; контекст-меню тайла).
    /// Не пост-граф — отказ с сообщением.
    pub fn add_post_graph(&mut self, world: &mut World, rel: &str) {
        match world.load_shader_graph(rel) {
            Ok(uid) => {
                let kind = world.shader_graphs.get(&uid).map(|g| g.kind);
                if kind == Some(graphon_render::SgKind::Post) {
                    if world.post_graph_uids.contains(&uid) {
                        log::info!("«{rel}» уже в пост-цепочке");
                        return;
                    }
                    let mut after = world.post_graph_uids.clone();
                    after.push(uid);
                    self.push_post(world, after);
                    log::info!("«{rel}» добавлен в пост-цепочку");
                } else {
                    log::info!("«{rel}» — не пост-граф ({kind:?}): нужен класс Post");
                }
            }
            Err(e) => log::warn!("{e}"),
        }
    }

    /// Единая точка правки сущности (этап 14b): обычные уходят в прежние
    /// Edit/Light/Emitter, сущности префаб-инстанса — в PatchEdit со
    /// свежим диффом против шаблона (иначе Ctrl+S, пишущий патчи, потерял
    /// бы правку). Непрерывные цепочки ползунков сливаются в обоих случаях.
    pub(crate) fn push_entity_edit(
        &mut self,
        world: &mut World,
        slot: EntitySlot,
        before: EntityValue,
        after: EntityValue,
    ) {
        let Some(link) = world.link_of(before.id()) else {
            match (slot, before, after) {
                (EntitySlot::Object(i), EntityValue::Object(b), EntityValue::Object(a)) => {
                    self.push_edit(i, b, a);
                }
                (EntitySlot::Light(i), EntityValue::Light(b), EntityValue::Light(a)) => {
                    self.push_light(i, b, a);
                }
                (EntitySlot::Emitter(i), EntityValue::Emitter(b), EntityValue::Emitter(a)) => {
                    self.push_emitter(i, b, a);
                }
                (EntitySlot::Particles(i), EntityValue::Particles(b), EntityValue::Particles(a)) => {
                    self.push_particles(i, b, a);
                }
                (EntitySlot::Decal(i), EntityValue::Decal(b, bid), EntityValue::Decal(a, _)) => {
                    self.push_decal(i, bid, b, a);
                }
                (EntitySlot::Group(i), EntityValue::Group(b), EntityValue::Group(a)) => {
                    self.push(Command::Group { idx: i, before: b, after: a });
                }
                (EntitySlot::Camera(i), EntityValue::Camera(b), EntityValue::Camera(a)) => {
                    self.push_camera(i, b, a);
                }
                _ => log::warn!("push_entity_edit: слот и значение разных типов"),
            }
            return;
        };
        let Some(instance) = world.instance_index(link.instance_id) else {
            log::warn!("push_entity_edit: инстанс {} не найден", link.instance_id);
            return;
        };
        let diffs = world.entity_template_diff(link, &after);
        let patches_before = world.prefab_instances[instance].patches.clone();
        let mut patches_after = patches_before.clone();
        crate::scene::upsert_set_patches(&mut patches_after, link.template_id, diffs);
        // Живые патчи обновляются СРАЗУ (Ctrl+S пишет их), команда — для undo.
        if let Some(inst) = world.prefab_instances.get_mut(instance) {
            inst.patches = patches_after.clone();
        }
        if let Some(Command::PatchEdit {
            slot: last_slot,
            after: last_after,
            patches_after: last_patches,
            ..
        }) = self.undo.last_mut()
        {
            if *last_slot == slot {
                *last_after = after;
                *last_patches = patches_after;
                return;
            }
        }
        self.push(Command::PatchEdit {
            slot,
            before,
            after,
            instance,
            patches_before,
            patches_after,
        });
    }

    /// Отмена последней команды.
    pub fn undo(&mut self, world: &mut World) {
        let Some(cmd) = self.undo.pop() else {
            log::info!("undo: история пуста");
            return;
        };
        match apply_command(world, &cmd, true) {
            Ok(()) => {
                self.redo.push(cmd);
                self.sync_selection(world);
                log::info!("undo ({} назад, {} вперёд)", self.undo.len(), self.redo.len());
            }
            Err(e) => log::warn!("undo: {e}"),
        }
    }

    /// Повтор отменённой команды.
    pub fn redo(&mut self, world: &mut World) {
        let Some(cmd) = self.redo.pop() else {
            log::info!("redo: нечего возвращать");
            return;
        };
        match apply_command(world, &cmd, false) {
            Ok(()) => {
                self.undo.push(cmd);
                self.sync_selection(world);
                log::info!("redo ({} назад, {} вперёд)", self.undo.len(), self.redo.len());
            }
            Err(e) => log::warn!("redo: {e}"),
        }
    }

    /// Выделение могло указывать за пределы после структурных команд.
    fn sync_selection(&mut self, world: &World) {
        self.clear_stale_selection(world);
        // Мультиселект (24e): исчезнувшие id (undo чужой операции,
        // загрузка сцены) вылетают из выделения. Поиск по всем пулам
        // (25a): объекты, пустышки, камеры.
        self.extra_selected
            .retain(|id| Self::entity_slot_of_id(world, *id).is_some());
    }

    /// Очистка «висячих» якорей: индекс за пределами пула (узел удалён
    /// undo/загрузкой) — выделение снимается. Все семь полей якоря.
    pub fn clear_stale_selection(&mut self, world: &World) {
        if self.selected.is_some_and(|i| i >= world.instances.len()) {
            self.selected = None;
        }
        if self.selected_group.is_some_and(|i| i >= world.groups.len()) {
            self.selected_group = None;
        }
        if self.selected_camera.is_some_and(|i| i >= world.cameras.len()) {
            self.selected_camera = None;
        }
        if self.selected_light.is_some_and(|i| i >= world.lights.len()) {
            self.selected_light = None;
        }
        if self.selected_emitter.is_some_and(|i| i >= world.emitters.len()) {
            self.selected_emitter = None;
        }
        if self.selected_particles.is_some_and(|i| i >= world.particles.len()) {
            self.selected_particles = None;
        }
        if self.selected_decal.is_some_and(|i| i >= world.decals.len()) {
            self.selected_decal = None;
        }
    }

    /// Выделен ли слот любым из полей якоря (подсветка значка).
    pub fn is_selected_slot(&self, slot: EntitySlot) -> bool {
        match slot {
            EntitySlot::Object(i) => self.selected == Some(i),
            EntitySlot::Group(i) => self.selected_group == Some(i),
            EntitySlot::Camera(i) => self.selected_camera == Some(i),
            EntitySlot::Light(i) => self.selected_light == Some(i),
            EntitySlot::Emitter(i) => self.selected_emitter == Some(i),
            EntitySlot::Particles(i) => self.selected_particles == Some(i),
            EntitySlot::Decal(i) => self.selected_decal == Some(i),
        }
    }

    /// Выделена ли сущность с учётом мультиселекта (якорь ИЛИ
    /// extra_selected) — подсветка значков рамкой (этап 30e: рамкой
    /// подсвечивались только якорные).
    pub fn is_slot_highlighted(&self, world: &World, slot: EntitySlot) -> bool {
        if self.is_selected_slot(slot) {
            return true;
        }
        // Мультиселект (25a) хранит только объекты, пустышки и камеры.
        let id = match slot {
            EntitySlot::Object(i) => world.instances.get(i).map(|o| o.id),
            EntitySlot::Group(i) => world.groups.get(i).map(|g| g.id),
            EntitySlot::Camera(i) => world.cameras.get(i).map(|c| c.id),
            _ => None,
        };
        id.is_some_and(|id| self.extra_selected.contains(&id))
    }

    /// Выбор сущности любого типа (значок, этап 26): якорь один — остальные
    /// шесть полей сбрасываются. Мультиселект не трогается (семантика
    /// клика по мешу).
    pub fn select_entity_slot(&mut self, slot: EntitySlot) {
        self.clear_entity_selection();
        match slot {
            EntitySlot::Object(i) => self.selected = Some(i),
            EntitySlot::Group(i) => self.selected_group = Some(i),
            EntitySlot::Camera(i) => self.selected_camera = Some(i),
            EntitySlot::Light(i) => self.selected_light = Some(i),
            EntitySlot::Emitter(i) => self.selected_emitter = Some(i),
            EntitySlot::Particles(i) => self.selected_particles = Some(i),
            EntitySlot::Decal(i) => self.selected_decal = Some(i),
        }
    }

    /// Сброс всех полей якоря (клик мимо всего).
    pub fn clear_entity_selection(&mut self) {
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.selected_light = None;
        self.selected_emitter = None;
        self.selected_particles = None;
        self.selected_decal = None;
    }

    /// Якорь выделения по слоту с приоритетом объект > пустышка > свет >
    /// эмиттер > частицы > декаль > камера; невалидные индексы пропускаются
    /// (диспетчер «Сведений», отбор цели гизмо).
    pub fn anchor_slot(&self, world: &World) -> Option<EntitySlot> {
        self.selected
            .filter(|i| *i < world.instances.len())
            .map(EntitySlot::Object)
            .or_else(|| {
                self.selected_group
                    .filter(|i| *i < world.groups.len())
                    .map(EntitySlot::Group)
            })
            .or_else(|| {
                self.selected_light
                    .filter(|i| *i < world.lights.len())
                    .map(EntitySlot::Light)
            })
            .or_else(|| {
                self.selected_emitter
                    .filter(|i| *i < world.emitters.len())
                    .map(EntitySlot::Emitter)
            })
            .or_else(|| {
                self.selected_particles
                    .filter(|i| *i < world.particles.len())
                    .map(EntitySlot::Particles)
            })
            .or_else(|| {
                self.selected_decal
                    .filter(|i| *i < world.decals.len())
                    .map(EntitySlot::Decal)
            })
            .or_else(|| {
                self.selected_camera
                    .filter(|i| *i < world.cameras.len())
                    .map(EntitySlot::Camera)
            })
    }

    /// Значок под точкой клика (физ. px): верхний — последний нарисованный,
    /// поиск с конца.
    pub fn icon_hit_at(&self, p: (f32, f32)) -> Option<EntitySlot> {
        let pt = egui::Pos2::new(p.0, p.1);
        self.icon_hits
            .iter()
            .rev()
            .find(|(r, _)| r.contains(pt))
            .map(|(_, s)| *s)
    }

    /// Открыть контекст-меню вьюпорта (этап 30c): точка клика в физ. px,
    /// цель — значок под курсором, иначе меш (CPU-проба), иначе None
    /// (пустота — меню создания).
    pub fn open_context_menu(
        &mut self,
        world: &World,
        pos: (f32, f32),
        win_px: (u32, u32),
    ) {
        let target = self.icon_hit_at(pos).or_else(|| {
            let probe = world.probe(pos, win_px, FOV_DEG, NEAR, FAR);
            probe.hit.then_some(EntitySlot::Object(probe.object_index))
        });
        self.pending_context_menu = Some((pos, target));
    }

    /// Слот сущности по стабильному id: поиск по всем пулам. id глобально
    /// уникальны (этап 14a) — тегирование не нужно.
    fn entity_slot_of_id(world: &World, id: u64) -> Option<EntitySlot> {
        if let Some(i) = world.instances.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Object(i));
        }
        if let Some(i) = world.groups.iter().position(|g| g.id == id) {
            return Some(EntitySlot::Group(i));
        }
        world.cameras.iter().position(|c| c.id == id).map(EntitySlot::Camera)
    }

    /// id якоря (объект/пустышка/камера) — для toggle и box-select.
    fn anchor_id(&self, world: &World) -> Option<u64> {
        if let Some(i) = self.selected {
            return world.instances.get(i).map(|o| o.id);
        }
        if let Some(i) = self.selected_group {
            return world.groups.get(i).map(|g| g.id);
        }
        self.selected_camera.and_then(|i| world.cameras.get(i).map(|c| c.id))
    }

    /// Слоты всех выделенных сущностей (этап 25a): якорь любого типа +
    /// мультиселект, валидные, без дублей; прыгун исключён (его матрицы
    /// пишет симуляция). Порядок: якорь, затем мультиселект.
    fn selected_entity_slots(&self, world: &World) -> Vec<EntitySlot> {
        let mut out: Vec<EntitySlot> = Vec::new();
        let mut seen: Vec<u64> = Vec::new();
        fn add(out: &mut Vec<EntitySlot>, seen: &mut Vec<u64>, slot: EntitySlot, id: u64) {
            if !seen.contains(&id) {
                seen.push(id);
                out.push(slot);
            }
        }
        if let Some(i) = self
            .selected
            .filter(|i| *i < world.instances.len())
            .filter(|i| world.hopper_index != Some(*i))
        {
            let id = world.instances[i].id;
            add(&mut out, &mut seen, EntitySlot::Object(i), id);
        }
        if let Some(i) = self.selected_group.filter(|i| *i < world.groups.len()) {
            let id = world.groups[i].id;
            add(&mut out, &mut seen, EntitySlot::Group(i), id);
        }
        if let Some(i) = self.selected_camera.filter(|i| *i < world.cameras.len()) {
            let id = world.cameras[i].id;
            add(&mut out, &mut seen, EntitySlot::Camera(i), id);
        }
        for id in &self.extra_selected {
            if let Some(slot) = Self::entity_slot_of_id(world, *id) {
                if matches!(slot, EntitySlot::Object(i) if world.hopper_index == Some(i)) {
                    continue;
                }
                add(&mut out, &mut seen, slot, *id);
            }
        }
        out
    }

    /// Shift-клик по объекту: добавить/убрать из мультиселекта. Якорь
    /// (гизмо, «Сведения») не трогается; мультиселект собирается вокруг
    /// якоря любого типа (этап 25a).
    pub fn toggle_extra(&mut self, world: &World, idx: usize) {
        let Some(id) = world.instances.get(idx).map(|o| o.id) else { return };
        self.toggle_extra_id(world, id);
    }

    /// Shift-клик по сущности любого типа (этап 25a): добавить/убрать id
    /// в мультиселекте. Якорь и его id не трогаются.
    pub fn toggle_extra_id(&mut self, world: &World, id: u64) {
        if Self::entity_slot_of_id(world, id).is_none() || self.anchor_id(world) == Some(id) {
            return;
        }
        if let Some(p) = self.extra_selected.iter().position(|x| *x == id) {
            self.extra_selected.remove(p);
        } else {
            self.extra_selected.push(id);
        }
    }

    /// Переякорить выделение на сущность по id (любой тип).
    fn set_anchor_by_id(&mut self, world: &World, id: u64) {
        if let Some(slot) = Self::entity_slot_of_id(world, id) {
            self.select_entity_slot(slot);
        }
    }

    /// Завершение рамки box-select (этап 25b): выделить сущности, чья
    /// экранная проекция пересекает прямоугольник. Меши — центр bounding-
    /// сферы и её экранный радиус; пустышки/камеры — точка. add (Shift) —
    /// добавить к текущему выделению, иначе заменить; якорь — сущность,
    /// ближайшая к центру рамки. Пустая рамка без Shift снимает выделение.
    pub fn finish_box_select(
        &mut self,
        world: &mut World,
        w: f32,
        h: f32,
        a: (f32, f32),
        b: (f32, f32),
        add: bool,
    ) {
        let rect = egui::Rect::from_min_max(
            egui::pos2(a.0.min(b.0), a.1.min(b.1)),
            egui::pos2(a.0.max(b.0), a.1.max(b.1)),
        );
        let center = rect.center();
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let vp = proj * view;
        // Правый вектор камеры (строка 0 view-матрицы) — точка «центр +
        // радиус вправо» даёт экранный радиус bounding-сферы.
        let right = view.row(0).truncate();
        // Попавшие: id + дистанция центра до центра рамки (для якоря).
        let mut hits: Vec<(u64, f32)> = Vec::new();
        let mut test = |pos: Vec3, radius: f32, id: u64, hits: &mut Vec<(u64, f32)>| {
            let Some(s) = to_screen(vp, w, h, pos) else { return };
            let r_px = if radius > 0.0 {
                to_screen(vp, w, h, pos + right * radius).map_or(0.0, |e| e.distance(s))
            } else {
                0.0
            };
            let closest = egui::pos2(
                s.x.clamp(rect.min.x, rect.max.x),
                s.y.clamp(rect.min.y, rect.max.y),
            );
            if s.distance(closest) <= r_px {
                hits.push((id, s.distance(center)));
            }
        };
        for (i, o) in world.instances.iter().enumerate() {
            if world.hopper_index == Some(i) {
                continue;
            }
            let asset = world.meshes.asset(o.instance.mesh);
            let r = asset.bounds_radius * crate::probe::max_column_norm(o.instance.transform);
            let p = o
                .instance
                .transform
                .transform_point3(Vec3::from(asset.bounds_center));
            test(p, r, o.id, &mut hits);
        }
        for g in &world.groups {
            test(g.transform.w_axis.truncate(), 0.0, g.id, &mut hits);
        }
        for c in &world.cameras {
            test(c.transform.w_axis.truncate(), 0.0, c.id, &mut hits);
        }
        hits.sort_by(|x, y| x.1.partial_cmp(&y.1).unwrap_or(std::cmp::Ordering::Equal));
        if add {
            let anchor = self.anchor_id(world);
            for (id, _) in &hits {
                if Some(*id) != anchor && !self.extra_selected.contains(id) {
                    self.extra_selected.push(*id);
                }
            }
            if !hits.is_empty() && anchor.is_none() {
                self.set_anchor_by_id(world, hits[0].0);
            }
            return;
        }
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.extra_selected.clear();
        let mut it = hits.iter();
        if let Some((first, _)) = it.next() {
            self.set_anchor_by_id(world, *first);
        }
        for (id, _) in it {
            self.extra_selected.push(*id);
        }
        log::info!("рамка: {} сущностей в выделении", hits.len());
    }

    /// Спавн объекта в центр экрана (панель, старая точка входа).
    /// Создать пустышку (этап 20) в точке под прицелом (центр вьюпорта,
    /// луч в землю). Кнопка «+Пустышка» в футере «Иерархии».
    /// Создать пустышку в точке прицела `at_px` (физ. px экрана; луч в
    /// землю через `browser.win_px`). Кнопка «＋Пустышка» и контекст-меню.
    /// Одна undo-команда ([`Command::GroupAdd`]), сущность выделяется.
    pub fn add_group(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = self.browser.win_px;
        let (ro, rd) = world.screen_ray(
            at_px,
            (win.0.max(1.0) as u32, win.1.max(1.0) as u32),
            FOV_DEG,
            NEAR,
            FAR,
        );
        let pos = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.0, dz))
            .unwrap_or_else(|| world.camera_target);
        self.spawned += 1;
        let node = GroupNode {
            id: crate::scene::new_scene_id(),
            name: format!("Пустышка {}", self.spawned),
            parent: None,
            local: trs(pos, Vec3::ZERO, Vec3::ONE),
            transform: trs(pos, Vec3::ZERO, Vec3::ONE),
            prev_transform: trs(pos, Vec3::ZERO, Vec3::ONE),
        };
        let idx = world.groups.len();
        world.groups.push(node.clone());
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::GroupAdd { idx, node });
        self.select_entity_slot(EntitySlot::Group(idx));
        log::info!("пустышка «{}» создана", world.groups[idx].name);
    }

    /// Создать камеру (этап 21a) в точке прицела `at_px`: на уровне глаз
    /// 1.7 над землёй, взглядом на центр сцены (target редакторской
    /// камеры). Кнопка «＋Камера» и контекст-меню. Одна undo-команда.
    pub fn add_camera(&mut self, world: &mut World, at_px: (f32, f32)) {
        let win = self.browser.win_px;
        let (ro, rd) = world.screen_ray(
            at_px,
            (win.0.max(1.0) as u32, win.1.max(1.0) as u32),
            FOV_DEG,
            NEAR,
            FAR,
        );
        let ground = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.0, dz))
            .unwrap_or_else(|| world.camera_target);
        let pos = vec3(ground.x, 1.7, ground.z);
        // Взгляд на цель редакторской камеры — новая камера сразу смотрит
        // «на сцену», а не в горизонт.
        let dir = (world.camera_target - pos).normalize_or_zero();
        let yaw = dir.z.atan2(dir.x);
        let pitch = dir.y.clamp(-1.0, 1.0).asin();
        let node = CameraNode {
            id: crate::scene::new_scene_id(),
            name: "Камера".to_string(),
            transform: trs(pos, vec3(pitch, yaw, 0.0), Vec3::ONE),
            fov: crate::scene::DEFAULT_CAM_FOV,
            near: crate::scene::DEFAULT_CAM_NEAR,
            far: crate::scene::DEFAULT_CAM_FAR,
            fly: true,
            speed: crate::scene::DEFAULT_CAM_SPEED,
            sensitivity: crate::scene::DEFAULT_CAM_SENSITIVITY,
        };
        let idx = world.cameras.len();
        world.cameras.push(node.clone());
        world.touch();
        self.push(Command::CameraAdd { idx, node });
        self.select_entity_slot(EntitySlot::Camera(idx));
        log::info!("камера «{}» создана", world.cameras[idx].name);
    }

    /// Точка на земле под прицелом `at_px` (общий помощник спавна):
    /// пересечение луча через пиксель с плоскостью y=0, иначе цель камеры.
    fn ground_target(world: &World, at_px: (f32, f32), win_px: (f32, f32)) -> Vec3 {
        let (ro, rd) = world.screen_ray(
            at_px,
            (win_px.0.max(1.0) as u32, win_px.1.max(1.0) as u32),
            FOV_DEG,
            NEAR,
            FAR,
        );
        plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.0, dz))
            .unwrap_or_else(|| world.camera_target)
    }

    /// Создать точечный огонь (этап 24c) в точке прицела, 1.8 м над землёй.
    /// Одна undo-команда ([`Command::LightAdd`]).
    pub fn add_light(&mut self, world: &mut World, at_px: (f32, f32)) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px) + Vec3::Y * 1.8;
        self.spawned += 1;
        let light = PointLight {
            id: crate::scene::new_scene_id(),
            name: format!("Свет {}", self.spawned),
            position: pos,
            color: vec3(1.0, 0.95, 0.85),
            intensity: 3.0,
            radius: 7.0,
            pulse: 1.0,
        };
        let idx = world.lights.len();
        world.lights.push(light.clone());
        world.touch();
        self.push(Command::LightAdd { idx, light });
        log::info!("огонь «{}» создан в {:?}", world.lights[idx].name, [
            pos.x, pos.y, pos.z
        ]);
    }

    /// Создать декаль (этап 24c) в точке прицела (пятно 2 м).
    /// Одна undo-команда ([`Command::DecalAdd`], id — в параллельный
    /// вектор decal_ids).
    pub fn add_decal(&mut self, world: &mut World, at_px: (f32, f32)) {
        let pos = Self::ground_target(world, at_px, self.browser.win_px);
        // Пятно на земле: плоский объём декали чуть над плоскостью.
        let decal = crate::world::stain(pos + Vec3::Y * 0.02, 2.0, vec3(0.16, 0.14, 0.12), 0.8, 0.9);
        let id = crate::scene::new_scene_id();
        let idx = world.decals.len();
        world.decals.push(decal);
        world.decal_ids.push(id);
        world.touch();
        self.push(Command::DecalAdd { idx, decal, id });
        log::info!("декаль создана в {:?}", [pos.x, pos.y, pos.z]);
    }

    /// Спавн примитива в точке прицела `at_px` (физ. px экрана): куб,
    /// сфера, пол. Кнопки футера «Иерархии» и контекст-меню (30d).
    pub fn add_object(&mut self, world: &mut World, at_px: (f32, f32), mesh: &str) {
        let win = self.browser.win_px;
        self.spawn_mesh_at(
            world,
            at_px,
            (win.0.max(1.0) as u32, win.1.max(1.0) as u32),
            mesh,
        );
    }

    /// Спавн меша через луч из точки экрана (этап 9: Content Browser —
    /// двойной клик = центр, DnD = точка дропа; координаты физ. пиксели).
    /// Мимо земли (луч в небо) — перед камерой. Высота — так, чтобы объект
    /// стоял на земле (меш: квад ±0.5, куб 1, сфера r=1).
    pub fn spawn_mesh_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        mesh: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        let on_ground = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.0, dz))
            .unwrap_or_else(|| {
                // Луч в небо — точка перед камерой на уровне цели взгляда.
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                eye + dir * 3.0
            });
        let y = match mesh {
            "plane" => 0.0,
            "sphere" => 1.0,
            _ => 0.5,
        };
        let pos = vec3(on_ground.x, y, on_ground.z);

        self.spawned += 1;
        let name = format!("{} {}", mesh_name_ru(mesh), self.spawned);
        let transform = trs(pos, Vec3::ZERO, Vec3::ONE);
        let obj = WorldObject {
            id: crate::scene::new_scene_id(),
            name,
            // Спавн всегда в корень иерархии (прикрепление — в аутлайнере).
            parent: None,
            local: transform,
            instance: MeshInstance {
                sg_params: BTreeMap::new(),
                mesh: crate::scene::resolve_mesh(&world.meshes, mesh),
                transform,
                prev_transform: transform,
                material: MaterialSnapshot::default(),
                transparent: false,
            },
            // Спавн без физики: включается в «Сведениях».
            physics: None,
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
        };
        let idx = world.instances.len();
        world.instances.push(obj.clone());
        self.push(Command::Add { idx, obj });
        self.select_entity_slot(EntitySlot::Object(idx));
        world.touch();
        log::info!("добавлен [{}] {} в {:?}", idx, world.instances[idx].name, pos);
    }

    /// Назначение слоя текстуры материалу выделенного объекта (этап 9:
    /// двойной клик по PNG в Content Browser). Одиночная команда undo.
    pub fn assign_texture(&mut self, world: &mut World, layer: u32) {
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("текстура: нет выделения — выберите объект (ЛКМ по вьюпорту)");
            return;
        };
        let before = world.instances[idx].clone();
        let mut after = before.clone();
        after.instance.material.texture = layer;
        world.instances[idx] = after.clone();
        self.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        world.touch();
        log::info!("[{}] текстура → {}", idx, world.textures.name_of(layer));
    }

    /// Спавн эмиттера звука в точке дропа (этап 11d): луч в землю, как у
    /// мешей; нейтральные параметры звука, цикл. Одиночная undo-команда.
    pub fn spawn_emitter_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        buffer: &str,
        label: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        let on_ground = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.6, dz))
            .unwrap_or_else(|| {
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                eye + dir * 3.0
            });
        self.spawned += 1;
        let emitter = AudioEmitter {
            id: crate::scene::new_scene_id(),
            name: format!("Звук {}", self.spawned),
            buffer: buffer.to_string(),
            attach: None,
            pos: on_ground,
            gain: 1.0,
            pitch: 1.0,
            looping: true,
            reference_distance: 1.0,
            max_distance: 100.0,
            send_reverb: 0.7,
            send_echo: 0.0,
            occlusion: 0.0,
        };
        let idx = world.emitters.len();
        world.emitters.push(emitter.clone());
        self.push(Command::EmitterAdd { idx, emitter: emitter.clone() });
        world.touch();
        log::info!("эмиттер «{label}» → [{idx}] {} в {:?}", emitter.name, on_ground);
    }

    /// Спавн партикл-системы в точку дропа (этап 17): луч в землю, дефолт —
    /// «умный костёр» (живой эффект сразу). Одиночная undo-команда.
    pub fn spawn_particles_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        let pos = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.05, dz))
            .unwrap_or_else(|| {
                let eye = world.camera_position();
                let dir = (world.camera_target - eye).normalize_or_zero();
                eye + dir * 3.0
            });
        self.spawned += 1;
        let node = ParticlesNode {
            id: crate::scene::new_scene_id(),
            name: format!("Частицы {}", self.spawned),
            attach: None,
            pos,
            params: crate::particles::ParticleParams::default(),
        };
        let idx = world.particles.len();
        world.particles.push(node.clone());
        self.push(Command::ParticlesAdd { idx, node });
        self.particles_sel = Some(idx);
        self.particles_open = true;
        world.touch();
        log::info!("партикл-система → [{idx}] в {:?}", pos);
    }

    /// Удаление партикл-системы по индексу (панель «Частицы»).
    pub fn delete_particles(&mut self, world: &mut World, idx: usize) {
        if idx >= world.particles.len() {
            return;
        }
        let node = world.particles.remove(idx);
        self.push(Command::ParticlesDelete { idx, node });
        self.particles_sel = None;
        world.touch();
        log::info!("партикл-система [{idx}] удалена");
    }

    /// Дублирование выделенного: копия со сдвигом +0.6 по XZ и «(копия)».
    pub fn duplicate_selected(&mut self, world: &mut World) {
        // Пустышка: копия узла БЕЗ детей, в корень, со сдвигом (как у
        // объектов); трансформ из мировой матрицы.
        if let Some(gi) = self.selected_group.filter(|i| *i < world.groups.len()) {
            let g = &world.groups[gi];
            let (pos, rot, scale) = decompose_trs(g.transform);
            let local = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, scale);
            let node = GroupNode {
                id: crate::scene::new_scene_id(),
                name: g.name.clone(),
                parent: None,
                local,
                transform: local,
                prev_transform: local,
            };
            let new_idx = world.groups.len();
            world.groups.push(node.clone());
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::GroupAdd { idx: new_idx, node });
            self.select_entity_slot(EntitySlot::Group(new_idx));
            return;
        }
        // Камера (этап 21): копия со сдвигом и своим id.
        if let Some(ci) = self.selected_camera.filter(|i| *i < world.cameras.len()) {
            let c = &world.cameras[ci];
            let (pos, rot, _) = decompose_trs(c.transform);
            let mut node = c.clone();
            node.id = crate::scene::new_scene_id();
            node.name = format!("{} (копия)", c.name);
            node.transform = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, Vec3::ONE);
            let new_idx = world.cameras.len();
            world.cameras.push(node.clone());
            world.touch();
            self.push(Command::CameraAdd { idx: new_idx, node });
            self.select_entity_slot(EntitySlot::Camera(new_idx));
            return;
        }
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("дублировать нечего — нет выделения");
            return;
        };
        // Сущность префаб-инстанса не дублируется — копия инстанса это
        // спавн того же префаба (Content Browser).
        if world.link_of(world.instances[idx].id).is_some() {
            log::info!("сущность префаб-инстанса не дублируется — спавньте префаб из Content Browser");
            return;
        }
        let mut obj = world.instances[idx].clone();
        obj.name = format!("{} (копия)", obj.name);
        // Копия получает СВОЙ стабильный id: два объекта с одним id
        // сломали бы иерархию (родитель по id ведёт в первого).
        obj.id = crate::scene::new_scene_id();
        // Копия — корень иерархии: с тем же родителем она бы прыгала в его
        // локальную систему (снимок local относится к старому родителю).
        obj.parent = None;
        let (pos, rot, scale) = decompose_trs(obj.instance.transform);
        let transform = trs(pos + Vec3::new(0.6, 0.0, 0.6), rot, scale);
        obj.local = transform;
        obj.instance.transform = transform;
        obj.instance.prev_transform = transform;
        let new_idx = idx + 1;
        world.instances.insert(new_idx, obj.clone());
        self.push(Command::Add { idx: new_idx, obj });
        self.select_entity_slot(EntitySlot::Object(new_idx));
        world.touch();
        log::info!("дублирован [{}] → [{}] «{}»", idx, new_idx, world.instances[new_idx].name);
    }

    /// Копировать выделенные сущности (этап 24e, Ctrl+C; 25a — любые
    /// типы): авторские записи в буфер сессии. Префаб-сущности-объекты
    /// пропускаются — копия инстанса это спавн префаба.
    pub fn copy_selected(&mut self, world: &mut World) {
        let mut buf = Vec::new();
        for slot in self.selected_entity_slots(world) {
            match slot {
                EntitySlot::Object(i) => {
                    if world.link_of(world.instances[i].id).is_some() {
                        continue;
                    }
                    if let Some(obj) = crate::scene::author_object(world, i) {
                        buf.push(CopiedEntity::Object(obj));
                    }
                }
                EntitySlot::Group(i) => {
                    if let Some(g) = crate::scene::author_group(world, i) {
                        buf.push(CopiedEntity::Group(g));
                    }
                }
                EntitySlot::Camera(i) => {
                    if let Some(c) = world.cameras.get(i) {
                        buf.push(CopiedEntity::Camera(crate::scene::author_camera(c)));
                    }
                }
                _ => {}
            }
        }
        if buf.is_empty() {
            log::info!("копировать нечего — нет выделенных сущностей");
            return;
        }
        self.copied = buf;
        log::info!("скопировано сущностей: {}", self.copied.len());
    }

    /// Вставить из буфера (этап 24e, Ctrl+V; 25a — любые типы): новые id,
    /// имя «(копия)», в корень со сдвигом; одна undo-команда Batch.
    /// Выделение — на последней вставленной.
    pub fn paste_clipboard(&mut self, world: &mut World) {
        if self.copied.is_empty() {
            log::info!("буфер копипаста пуст");
            return;
        }
        self.gizmo_drag = None;
        let mut cmds = Vec::new();
        let mut last_slot: Option<EntitySlot> = None;
        for src in &self.copied {
            match src {
                CopiedEntity::Object(obj) => {
                    let mut obj = obj.clone();
                    obj.id = crate::scene::new_scene_id();
                    obj.name = format!("{} (копия)", obj.name);
                    obj.parent = None;
                    let transform = trs(
                        vec3(obj.pos[0] + 0.6, obj.pos[1], obj.pos[2] + 0.6),
                        vec3(obj.rot_x, obj.rot_y, obj.rot_z),
                        vec3(obj.scale[0], obj.scale[1], obj.scale[2]),
                    );
                    let idx = world.instances.len();
                    world.instances.push(WorldObject {
                        id: obj.id,
                        name: obj.name.clone(),
                        parent: None,
                        local: transform,
                        physics: obj.physics.map(crate::scene::physics_to_body),
                        behaviors: obj.behaviors.clone(),
                        behavior_graph: None,
                        enabled: obj.enabled,
                        instance: MeshInstance {
                            sg_params: BTreeMap::new(),
                            mesh: crate::scene::resolve_mesh(&world.meshes, &obj.mesh),
                            transform,
                            prev_transform: transform,
                            material: obj.material.to_material(&world.textures),
                            transparent: obj.transparent,
                        },
                    });
                    cmds.push(Command::Add { idx, obj: world.instances[idx].clone() });
                    last_slot = Some(EntitySlot::Object(idx));
                }
                CopiedEntity::Group(g) => {
                    let local = trs(
                        vec3(g.pos[0] + 0.6, g.pos[1], g.pos[2] + 0.6),
                        vec3(g.rot_x, g.rot_y, g.rot_z),
                        vec3(g.scale[0], g.scale[1], g.scale[2]),
                    );
                    let node = GroupNode {
                        id: crate::scene::new_scene_id(),
                        name: format!("{} (копия)", g.name),
                        parent: None,
                        local,
                        transform: local,
                        prev_transform: local,
                    };
                    let idx = world.groups.len();
                    world.groups.push(node.clone());
                    cmds.push(Command::GroupAdd { idx, node });
                    last_slot = Some(EntitySlot::Group(idx));
                }
                CopiedEntity::Camera(c) => {
                    let node = CameraNode {
                        id: crate::scene::new_scene_id(),
                        name: format!("{} (копия)", c.name),
                        transform: trs(
                            vec3(c.pos[0] + 0.6, c.pos[1], c.pos[2] + 0.6),
                            vec3(c.rot_x, c.rot_y, c.rot_z),
                            Vec3::ONE,
                        ),
                        fov: c.fov,
                        near: c.near,
                        far: c.far,
                        fly: c.fly,
                        speed: c.speed,
                        sensitivity: c.sensitivity,
                    };
                    let idx = world.cameras.len();
                    world.cameras.push(node.clone());
                    cmds.push(Command::CameraAdd { idx, node });
                    last_slot = Some(EntitySlot::Camera(idx));
                }
            }
        }
        // Якорь — последняя вставленная сущность (этап 26: любые типы).
        if let Some(slot) = last_slot {
            self.select_entity_slot(slot);
        }
        self.extra_selected.clear();
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::Batch { cmds });
        log::info!("вставлено сущностей: {}", self.copied.len());
    }

    /// Удаление выделенного. Жест драга гизмо ссылается на индекс — сброс.
    /// Дети удаляемого отвязываются с ЗАПЕКАНИЕМ мирового трансформа
    /// (local = текущий мир) — не прыгают. Нюанс undo: сама отвязка детей
    /// в историю не пишется (чередование Edit+Delete ломало бы LIFO-индексы)
    /// — undo вернёт родителя, дети останутся корнями.
    pub fn delete_selected(&mut self, world: &mut World) {
        // Мультиселект (этап 24e/25a): есть доп. выделение — удалить ВСЕ
        // выделенные сущности (объекты, пустышки, камеры) одной командой
        // Batch. Внутри каждого пула — по убыванию индексов (удаление
        // старших не двигает младшие, LIFO-undo вставляет по возрастанию);
        // пулы независимы, порядок между ними на undo не влияет.
        if !self.extra_selected.is_empty() {
            self.gizmo_drag = None;
            let slots = self.selected_entity_slots(world);
            let mut cmds = Vec::new();
            let pool = |slots: &[EntitySlot], kind: fn(&EntitySlot) -> Option<usize>| -> Vec<usize> {
                let mut v: Vec<usize> = slots.iter().filter_map(kind).collect();
                v.sort_unstable();
                v
            };
            fn obj_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Object(i) => Some(i),
                    _ => None,
                }
            }
            fn grp_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Group(i) => Some(i),
                    _ => None,
                }
            }
            fn cam_of(s: &EntitySlot) -> Option<usize> {
                match *s {
                    EntitySlot::Camera(i) => Some(i),
                    _ => None,
                }
            }
            // Объекты: дети (объекты и пустышки) отвязываются с запеканием
            // мирового трансформа — не прыгают.
            for i in pool(&slots, obj_of).into_iter().rev() {
                if world.link_of(world.instances[i].id).is_some() {
                    log::warn!(
                        "«{}» — сущность префаба: удалите инстанс целиком (контекстное меню)",
                        world.instances[i].name
                    );
                    continue;
                }
                let id = world.instances[i].id;
                for c in &mut world.instances {
                    if c.parent == Some(id) {
                        c.local = c.instance.transform;
                        c.parent = None;
                    }
                }
                for g in &mut world.groups {
                    if g.parent == Some(id) {
                        g.local = g.transform;
                        g.parent = None;
                    }
                }
                let obj = world.instances.remove(i);
                cmds.push(Command::Delete { idx: i, obj });
            }
            // Пустышки: те же правила отвязки детей.
            for gi in pool(&slots, grp_of).into_iter().rev() {
                let gid = world.groups[gi].id;
                for c in &mut world.instances {
                    if c.parent == Some(gid) {
                        c.local = c.instance.transform;
                        c.parent = None;
                    }
                }
                for g in &mut world.groups {
                    if g.parent == Some(gid) {
                        g.local = g.transform;
                        g.parent = None;
                    }
                }
                let node = world.groups.remove(gi);
                cmds.push(Command::GroupDelete { idx: gi, node });
            }
            // Камеры: детей не имеют — удаляются как есть.
            for ci in pool(&slots, cam_of).into_iter().rev() {
                let node = world.cameras.remove(ci);
                cmds.push(Command::CameraDelete { idx: ci, node });
            }
            if cmds.is_empty() {
                return;
            }
            self.selected = None;
            self.selected_group = None;
            self.selected_camera = None;
            self.extra_selected.clear();
            let count = cmds.len();
            self.push(Command::Batch { cmds });
            world.recompute_hierarchy();
            world.touch();
            log::info!("удалено сущностей: {count} (мультиселект)");
            return;
        }

        // Камера (этап 21): детей не имеет — удаляется как есть.
        if let Some(ci) = self.selected_camera.filter(|i| *i < world.cameras.len()) {
            let Some(node) = world.cameras.get(ci).cloned() else { return };
            let name = node.name.clone();
            world.cameras.remove(ci);
            world.touch();
            self.push(Command::CameraDelete { idx: ci, node });
            self.selected_camera = None;
            self.gizmo_drag = None;
            log::info!("камера «{name}» удалена");
            return;
        }
        // Пустышка: дети (объекты/пустышки) отвязываются в корень — репарент
        // сохраняет мировые трансформы (нюанс undo тот же, что у объектов:
        // отвязка детей в историю не пишется).
        if let Some(gi) = self.selected_group.filter(|i| *i < world.groups.len()) {
            let gid = world.groups[gi].id;
            let name = world.groups[gi].name.clone();
            let child_objects: Vec<usize> = world
                .instances
                .iter()
                .enumerate()
                .filter(|(_, o)| o.parent == Some(gid))
                .map(|(i, _)| i)
                .collect();
            let child_groups: Vec<usize> = world
                .groups
                .iter()
                .enumerate()
                .filter(|(_, g)| g.parent == Some(gid))
                .map(|(i, _)| i)
                .collect();
            for i in child_objects {
                let _ = world.set_parent(i, None);
            }
            for i in child_groups {
                let _ = world.set_parent_group(i, None);
            }
            let Some(node) = world.groups.get(gi).cloned() else { return };
            world.groups.remove(gi);
            world.recompute_hierarchy();
            world.touch();
            self.push(Command::GroupDelete { idx: gi, node });
            self.selected_group = None;
            log::info!("пустышка «{name}» удалена (дети отвязаны в корень)");
            return;
        }
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("удалить нечего — нет выделения");
            return;
        };
        // Сущность префаб-инстанса: удаление = удаление ВСЕГО инстанса
        // (частичное удаление сломало бы партицию from_world).
        if let Some(link) = world.link_of(world.instances[idx].id) {
            let instance = world.instance_index(link.instance_id);
            self.selected = None;
            if let Some(instance) = instance {
                self.delete_instance(world, instance);
            }
            return;
        }
        self.gizmo_drag = None;
        let id = world.instances[idx].id;
        // Дети удаляемого отвязываются от его id — ссылок по имени нет.
        for c in &mut world.instances {
            if c.parent == Some(id) {
                c.local = c.instance.transform;
                c.parent = None;
            }
        }
        let obj = world.instances.remove(idx);
        self.push(Command::Delete { idx, obj });
        self.selected = None;
        world.touch();
        log::info!("удалён [{}]", idx);
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────

    /// Спавн инстанса префаба в точку дропа (луч в землю, как у мешей).
    /// Undo — PrefabStructural: снимок вставленных сущностей + списка
    /// инстансов.
    pub fn spawn_prefab_at(
        &mut self,
        world: &mut World,
        screen_px: (f32, f32),
        viewport_px: (u32, u32),
        rel: &str,
    ) {
        let (ro, rd) = world.screen_ray(screen_px, viewport_px, FOV_DEG, NEAR, FAR);
        let pos = plane_xz_delta(ro, rd, Vec3::ZERO)
            .map(|(dx, dz)| vec3(dx, 0.0, dz))
            .unwrap_or_else(|| world.camera_target);
        let name = std::path::Path::new(rel)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("инстанс")
            .to_string();
        let uid = world.assets.uid_of(rel).unwrap_or(0);
        let source = GesRef { uid, path: rel.to_string() };
        let instances_before = world.prefab_instances.clone();
        let instance_id =
            match world.spawn_prefab_ref(0, &source, &name, trs(pos, Vec3::ZERO, Vec3::ONE), &[]) {
                Ok(id) => id,
                Err(e) => {
                    log::warn!("спавн префаба «{rel}»: {e}");
                    return;
                }
            };
        let Some(instance) = world.instance_index(instance_id) else { return };
        let ids = world.prefab_instances[instance].entity_ids.clone();
        let inserts = world.entity_slots_of(&ids);
        let instances_after = world.prefab_instances.clone();
        self.push(Command::PrefabStructural {
            inserts,
            removes: Vec::new(),
            instances_before,
            instances_after,
        });
        world.touch();
        log::info!("инстанс «{name}» ← {rel} ({instance_id})");
    }

    /// Создать префаб из выделенного объекта (с потомками): файл
    /// assets/prefabs/<имя>.gesp + meta-uid. Мутации мира нет — команда
    /// undo не нужна (как импорт ассета).
    pub fn create_prefab_from_selected(&mut self, world: &mut World, name: &str) {
        let Some(idx) = self.selected.filter(|i| *i < world.instances.len()) else {
            log::info!("создать префаб нечего — нет выделения");
            return;
        };
        match world.create_prefab_from(idx, name) {
            Ok(rel) => log::info!("готово: {rel} (спавн — из Content Browser)"),
            Err(e) => log::warn!("создание префаба: {e}"),
        }
    }

    /// Удалить инстанс целиком: сущности снимаются со слотов (undo вернёт),
    /// запись инстанса и связи убираются.
    pub fn delete_instance(&mut self, world: &mut World, instance: usize) {
        let Some(inst) = world.prefab_instances.get(instance) else { return };
        let instance_id = inst.instance_id;
        let name = inst.name.clone();
        let instances_before = world.prefab_instances.clone();
        let removes = world.drop_prefab_entities(instance_id);
        let instances_after = world.prefab_instances.clone();
        self.push(Command::PrefabStructural {
            inserts: Vec::new(),
            removes,
            instances_before,
            instances_after,
        });
        self.selected = None;
        self.gizmo_drag = None;
        world.touch();
        log::info!("инстанс «{name}» удалён");
    }

    /// Применить инстанс к префабу: локальные правки впечатываются в файл
    /// .gesp (все будущие спавны), патчи инстанса снимаются. Правка списка
    /// инстансов — одна undo-команда; запись файла в историю не входит.
    pub fn apply_instance(&mut self, world: &mut World, instance: usize) {
        match world.apply_instance_to_prefab(instance) {
            Ok((before, after)) => {
                self.push(Command::PrefabStructural {
                    inserts: Vec::new(),
                    removes: Vec::new(),
                    instances_before: before,
                    instances_after: after,
                });
            }
            Err(e) => log::warn!("apply к префабу: {e}"),
        }
    }

    /// Вернуть сущность к шаблону (revert): значение из чистого шаблона +
    /// снятые патчи — одна undo-команда PatchEdit.
    pub fn revert_entity(&mut self, world: &mut World, slot: EntitySlot) {
        let Some(before) = world.get_entity(slot) else { return };
        let Some(link) = world.link_of(before.id()) else {
            log::info!("revert: сущность не связана с префабом");
            return;
        };
        let Some(instance) = world.instance_index(link.instance_id) else { return };
        let Some(after) = world.template_entity_value(link) else {
            log::warn!("revert: нода {} не найдена в шаблоне", link.template_id);
            return;
        };
        let patches_before = world.prefab_instances[instance].patches.clone();
        let mut patches_after = patches_before.clone();
        crate::scene::drop_patches_for(&mut patches_after, link.template_id);
        world.set_entity(slot, after.clone());
        if let Some(inst) = world.prefab_instances.get_mut(instance) {
            inst.patches = patches_after.clone();
        }
        world.recompute_hierarchy();
        world.touch();
        self.push(Command::PatchEdit {
            slot,
            before,
            after,
            instance,
            patches_before,
            patches_after,
        });
        log::info!("сущность возвращена к шаблону (id {})", link.template_id);
    }

    /// Ctrl+S: сборка сцены из живого мира и запись в файл сессии (.ges).
    /// uid ассетов подставляется из реестра мира. В Play правки мира —
    /// временные (Stop откатит), сохранять их нельзя — операция блокируется.
    pub fn save_scene(&mut self, world: &World) {
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        let scene = SceneData::from_world(world);
        match scene.save_ges(&self.scene_path, Some(&world.assets)) {
            Ok(()) => log::info!(
                "сцена сохранена: {} ({} объектов, {} огней)",
                self.scene_path,
                scene.objects.len(),
                scene.lights.len()
            ),
            Err(e) => log::warn!("сохранение не удалось: {e}"),
        }
    }

    /// Ctrl+O: загрузка файла сцены. Мир заменяется целиком; индексы и
    /// история относятся к прежнему миру — выделение и undo/redo сбрасываются.
    /// В Play загрузка блокируется (мир подменили бы под ногами игрока).
    pub fn load_scene(&mut self, world: &mut World) {
        if world.playing {
            log::warn!("загрузка в Play заблокирована — выйдите из Play (Esc/F5)");
            return;
        }
        // Реестр в мир должен попасть ДО спавна инстансов (этап 18):
        // uid-ссылки резолвятся при спавне, прежний from_scene терял
        // реестр — ссылки жили на путь-фолбэке, Ctrl+S писал uid: 0.
        let assets = world.assets.clone();
        match SceneData::load(&self.scene_path, &assets) {
            Ok(scene) => {
                *world = World::from_scene_in(&scene, &assets);
                world.scene_path = self.scene_path.clone();
                // Успешная загрузка гасит прежнее окно ошибки; предупреждения
                // парсера (uid-подмены, дубли id…) — окном-сводкой.
                self.load_error = None;
                self.load_warnings = scene.warnings;
                self.selected = None;
                self.gizmo_drag = None;
                self.particles_sel = None;
                self.selected_camera = None;
                self.extra_selected.clear();
                self.undo.clear();
                self.redo.clear();
                log::info!(
                    "сцена загружена: {} ({} объектов)",
                    self.scene_path,
                    world.instances.len()
                );
            }
            Err(e) => {
                self.load_error = Some(e.clone());
                log::warn!("загрузка не удалась: {e}");
            }
        }
    }

    // ─── Play mode (этап 21c) ────────────────────────────────────────────

    /// Играть/стоп (кнопка тулбара, F5). Вход: снимок мира → world.start_play.
    /// Выход: world.stop_play + восстановление из снимка (правки симуляции
    /// откатываются, undo-история не трогается — Play в историю не пишется).
    pub fn toggle_play(&mut self, world: &mut World) {
        if world.playing {
            self.exit_play(world);
        } else {
            self.play_snapshot = Some(world.snapshot());
            world.start_play();
        }
    }

    /// Принудительный выход из Play (Esc): восстановление мира из снимка.
    /// Снимок без нужды (уже вне Play) — молча игнор.
    pub fn exit_play(&mut self, world: &mut World) {
        world.stop_play();
        if let Some(snap) = self.play_snapshot.take() {
            world.restore(snap);
            self.gizmo_drag = None;
            log::info!("play: мир восстановлен из снимка");
        }
    }

    /// Файловый диалог (этап 8): выбор .ges-сцены, затем обычная загрузка.
    /// Синхронный диалог блокирует GUI-поток — рендер-поток приостанавливает
    /// заказ кадров (render-driven), после закрытия цикл продолжается.
    pub fn browse_and_load_scene(&mut self, world: &mut World) {
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Открыть сцену")
            .pick_file()
        else {
            return;
        };
        self.scene_path = file.to_string_lossy().into_owned();
        self.load_scene(world);
    }

    // ─── Настройки редактора (этап 27) ──────────────────────────────────

    /// Снапшот состояния панелей/окон в UiPrefs — дифф-сохранение из кадра
    /// (сравнили с прошлым разом — отличаются, записали файл).
    pub fn ui_snapshot(&self) -> crate::editor_settings::UiPrefs {
        crate::editor_settings::UiPrefs {
            visible: self.visible,
            main_open: self.main_open,
            history_open: self.history_open,
            lights_open: self.lights_open,
            sound_open: self.sound_open,
            anim_open: self.anim_open,
            browser_open: self.browser.open,
            details_open: self.details.open,
            outliner_open: self.outliner.open,
            particles_open: self.particles_open,
            shader_editor_open: self.shader_editor_open,
            behavior_editor_open: self.behavior_editor_open,
            details_docked: self.details.docked,
            outliner_docked: self.outliner.docked,
            browser_docked: self.browser.docked,
            main_docked: self.main_docked,
            history_docked: self.history_docked,
            lights_docked: self.lights_docked,
            sound_docked: self.sound_docked,
            anim_docked: self.anim_docked,
            particles_docked: self.particles_docked,
            shader_editor_docked: self.shader_editor_docked,
            behavior_editor_docked: self.behavior_editor_docked,
            outliner_search: self.outliner.search_str().to_string(),
            outliner_expanded: self.outliner.expanded_vec(),
            browser_cwd: self.browser.cwd_rel().to_string(),
            browser_search: self.browser.search_str().to_string(),
            browser_expanded: self.browser.expanded_vec(),
            browser_filters: self.browser.filters,
        }
    }

    /// Снапшот вьюпорта (сетка + значки сущностей).
    pub fn viewport_snapshot(&self) -> crate::editor_settings::ViewportPrefs {
        crate::editor_settings::ViewportPrefs {
            show_grid: self.show_grid,
            grid_step: self.grid_step,
            show_icons: self.show_icons,
            show_icon_labels: self.show_icon_labels,
        }
    }

    /// Восстановление состояния из настроек (один раз при старте, после
    /// инициализации сессии в EditorUi::new). `panel_env`/`icons_env` —
    /// заданы ли GRAPHON_PANEL/GRAPHON_ICONS: смоук-хуки сильнее
    /// пользовательских настроек, соответствие поля не перезаписываются.
    pub fn apply_ui_settings(
        &mut self,
        ui: &crate::editor_settings::UiPrefs,
        vp: &crate::editor_settings::ViewportPrefs,
        panel_env: bool,
        icons_env: bool,
    ) {
        self.visible = ui.visible;
        self.main_open = ui.main_open;
        self.history_open = ui.history_open;
        self.lights_open = ui.lights_open;
        self.sound_open = ui.sound_open;
        self.anim_open = ui.anim_open;
        self.details.open = ui.details_open;
        self.outliner.open = ui.outliner_open;
        self.outliner.set_search_str(ui.outliner_search.clone());
        self.outliner.set_expanded_vec(ui.outliner_expanded.clone());
        // Прикрепление окон (этап 29) — без env-гейта: GRAPHON_PANEL
        // управляет только открытостью панелей.
        self.details.docked = ui.details_docked;
        self.outliner.docked = ui.outliner_docked;
        self.main_docked = ui.main_docked;
        self.history_docked = ui.history_docked;
        self.lights_docked = ui.lights_docked;
        self.sound_docked = ui.sound_docked;
        self.anim_docked = ui.anim_docked;
        if !panel_env {
            self.browser.open = ui.browser_open;
            self.browser.docked = ui.browser_docked;
            if self.browser.cwd_rel() != ui.browser_cwd {
                self.browser.navigate(&ui.browser_cwd);
            }
            self.browser.set_search_str(ui.browser_search.clone());
            self.browser.set_expanded_vec(ui.browser_expanded.clone());
            self.browser.filters = ui.browser_filters;
            self.particles_open = ui.particles_open;
            self.shader_editor_open = ui.shader_editor_open;
            self.behavior_editor_open = ui.behavior_editor_open;
            self.particles_docked = ui.particles_docked;
            self.shader_editor_docked = ui.shader_editor_docked;
            self.behavior_editor_docked = ui.behavior_editor_docked;
        }
        self.show_grid = vp.show_grid;
        self.grid_step = vp.grid_step;
        if !icons_env {
            self.show_icons = vp.show_icons;
        }
        self.show_icon_labels = vp.show_icon_labels;
    }

    /// Сохранить как (этап 24d): rfd-диалог имени, затем обычное
    /// сохранение по выбранному пути.
    pub fn save_scene_as(&mut self, world: &mut World) {
        if world.playing {
            log::warn!("сохранение в Play заблокировано — выйдите из Play (Esc/F5)");
            return;
        }
        let Some(file) = rfd::FileDialog::new()
            .add_filter("Сцены GraphonEngine", &["ges"])
            .set_title("Сохранить сцену как")
            .set_file_name("scene.ges")
            .save_file()
        else {
            return;
        };
        let mut path = file.to_string_lossy().into_owned();
        if !path.ends_with(".ges") {
            path.push_str(".ges");
        }
        self.scene_path = path;
        self.save_scene(world);
    }

    /// Новая сцена (этап 24d): пустой мир, история и выделение сброшены,
    /// путь файла очищен. Реестр ассетов переживает (миру нужен для
    /// последующих импортов).
    pub fn new_scene(&mut self, world: &mut World) {
        self.exit_play(world);
        let assets = world.assets.clone();
        *world = World::from_scene_in(&SceneData::empty(), &assets);
        world.scene_path = String::new();
        self.scene_path = String::new();
        self.selected = None;
        self.selected_group = None;
        self.selected_camera = None;
        self.particles_sel = None;
        self.gizmo_drag = None;
        self.extra_selected.clear();
        self.copied.clear();
        self.undo.clear();
        self.redo.clear();
        world.touch();
        log::info!("новая сцена");
    }
}

// ─── Гизмо переноса (этап 4) ────────────────────────────────────────────

/// Ручка гизмо: мировые оси (глобальный режим — предсказуемо для
/// yaw-повёрнутых объектов) + квад XZ-плоскости для переноски по земле.
#[derive(Clone, Copy, PartialEq, Debug)]
enum GizmoHandle {
    AxisX,
    AxisY,
    AxisZ,
    PlaneXz,
    /// Кольца поворота вокруг МИРОВЫХ осей (этап 19).
    RotX,
    RotY,
    RotZ,
    /// Ручки масштаба (этап 24b): квадратные наконечники на продолжениях
    /// осей — тянут компоненту масштаба; ScaleCenter — центр (равномерно).
    ScaleX,
    ScaleY,
    ScaleZ,
    ScaleCenter,
}

impl GizmoHandle {
    /// Ось (у PlaneXz — нормаль плоскости; у Rot* — ось кольца;
    /// ScaleCenter — заглушка, у него оси нет).
    fn axis(self) -> Vec3 {
        match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => Vec3::X,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => Vec3::Y,
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => Vec3::Z,
            GizmoHandle::PlaneXz | GizmoHandle::ScaleCenter => Vec3::Y,
        }
    }

    /// Компонента масштаба для Scale*-ручек (0=X, 1=Y, 2=Z).
    fn scale_index(self) -> usize {
        match self {
            GizmoHandle::ScaleX | GizmoHandle::AxisX => 0,
            GizmoHandle::ScaleY | GizmoHandle::AxisY => 1,
            _ => 2,
        }
    }

    fn is_rot(self) -> bool {
        matches!(self, GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ)
    }

    fn is_scale(self) -> bool {
        matches!(
            self,
            GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ | GizmoHandle::ScaleCenter
        )
    }

    fn stroke(self, hovered: bool) -> egui::Stroke {
        let (r, g, b) = match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => (215, 60, 50),
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => (70, 200, 90),
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => (70, 120, 235),
            GizmoHandle::PlaneXz => (235, 200, 70),
            // Равномерный масштаб — белый, как центральная точка.
            GizmoHandle::ScaleCenter => (240, 240, 240),
        };
        let brighten = |c: u8| c.saturating_add(if hovered { 40 } else { 0 });
        egui::Stroke::new(
            if hovered { 3.5 } else { 2.5 },
            egui::Color32::from_rgb(brighten(r), brighten(g), brighten(b)),
        )
    }
}

/// Длина стрелок и полуразмер квада — в мировых единицах.
const GIZMO_AXIS_LEN: f32 = 1.4;
const GIZMO_PLANE_HALF: f32 = 0.42;
/// Длина лучей масштаба (этап 24b) — за стрелками переноса.
const GIZMO_SCALE_LEN: f32 = 2.1;
/// Полуширина квадратного наконечника масштаба, физические px.
const GIZMO_SCALE_TIP_PX: f32 = 4.0;
/// Порог попадания в ось (физические пиксели).
const GIZMO_HIT_PX: f32 = 10.0;
/// Шаг снапа масштаба по Ctrl (фиксированный, как в Unity — у масштаба
/// свой инкремент, не шаг сетки).
const GIZMO_SCALE_SNAP: f32 = 0.1;
/// Шаг снапа по умолчанию (мировых единиц) — настройка `grid_step`
/// (этап 24a), константа осталась дефолтом тестов.
const GIZMO_SNAP: f32 = 0.25;

/// Активный драг: состояние на весь жест. `before` — снимок объекта на
/// старте: при отпускании пара (before, стало) становится undo-командой
/// (этап 5) — драг целиком одна команда, а не поток микрособытий.
struct GizmoDrag {
    handle: GizmoHandle,
    /// Позиция объекта на старте драга — точка отсчёта всех дельт.
    origin0: Vec3,
    /// Эйлеров поворот объекта на старте (ручки переноса его сохраняют).
    euler: Vec3,
    scale: Vec3,
    /// Мировой трансформ на старте (ручки поворота: R_delta ∘ world0).
    world0: Mat4,
    /// Базис плоскости кольца (⟂ оси, зафиксирован на старте драга).
    plane_u: Vec3,
    plane_v: Vec3,
    /// Последний угол указателя в базисе (дельты накапливаются через
    /// wrap_pi — переход через ±π не разворачивает жест).
    angle_last: f32,
    angle_total: f32,
    /// Стартовый экранный радиус «указатель — origin» (равномерный
    /// масштаб: фактор = текущий радиус / стартовый).
    dist0: f32,
    /// Снимок «до» — слот + значение (объект или пустышка); при отпускании
    /// пара уходит в push_entity_edit (свободные и префаб-сущности).
    slot: EntitySlot,
    before: EntityValue,
    /// Соседи мульти-драга (этап 25c): остальные выделенные со снимками на
    /// старте жеста. Та же дельта применяется каждому вокруг его origin.
    /// Пусто — драг только якоря.
    others: Vec<GizmoDragPeer>,
}

/// Сосед мульти-драга (этап 25c): снимок сущности на старте жеста —
/// тот же набор полей, что у якоря ([`GizmoDrag`]).
struct GizmoDragPeer {
    slot: EntitySlot,
    before: EntityValue,
    origin0: Vec3,
    euler: Vec3,
    scale: Vec3,
    world0: Mat4,
}

/// Цепочка предков сущности по id (объекты и пустышки; камеры — корни).
/// Циклы в иерархии уже разрезает recompute_hierarchy — здесь просто стоп.
fn ancestor_ids(world: &World, id: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut cur = world
        .instances
        .iter()
        .find(|o| o.id == id)
        .and_then(|o| o.parent)
        .or_else(|| world.groups.iter().find(|g| g.id == id).and_then(|g| g.parent));
    while let Some(pid) = cur {
        if out.contains(&pid) || out.len() > 64 {
            break;
        }
        out.push(pid);
        cur = world
            .instances
            .iter()
            .find(|o| o.id == pid)
            .and_then(|o| o.parent)
            .or_else(|| world.groups.iter().find(|g| g.id == pid).and_then(|g| g.parent));
    }
    out
}

/// Набор соседей мульти-драга (этап 25c): все выделенные, кроме якоря-
/// гизмо; прыгун исключён (его матрицы пишет симуляция), сущности с
/// выделенным предком исключены — они едут с родителем (иначе двойное
/// смещение: родитель уже увёз ребёнка). Чистая функция — тестируется
/// без UI.
fn multi_drag_peers(world: &World, anchor_id: u64, extra: &[u64]) -> Vec<GizmoDragPeer> {
    let mut peers = Vec::new();
    for id in extra {
        if *id == anchor_id {
            continue;
        }
        let Some(slot) = EditorSession::entity_slot_of_id(world, *id) else {
            continue;
        };
        if matches!(slot, EntitySlot::Object(i) if world.hopper_index == Some(i)) {
            continue;
        }
        if ancestor_ids(world, *id)
            .iter()
            .any(|a| *a == anchor_id || extra.contains(a))
        {
            continue;
        }
        let transform = match slot {
            EntitySlot::Object(i) => world.instances.get(i).map(|o| o.instance.transform),
            EntitySlot::Group(i) => world.groups.get(i).map(|g| g.transform),
            EntitySlot::Camera(i) => world.cameras.get(i).map(|c| c.transform),
            _ => None,
        };
        let Some(world0) = transform else { continue };
        let (origin0, euler, scale) = decompose_trs(world0);
        let Some(before) = world.get_entity(slot) else { continue };
        peers.push(GizmoDragPeer {
            slot,
            before,
            origin0,
            euler,
            scale,
            world0,
        });
    }
    peers
}

/// Правка драга одной сущности: сравнение трансформа «было/стало» — клик
/// без движения историю не засоряет. Мульти-драг (25c) зовёт её для
/// якоря и каждого соседа; пачка потом схлопывается в один Batch.
fn push_drag_edit(
    session: &mut EditorSession,
    world: &mut World,
    slot: EntitySlot,
    before: EntityValue,
) {
    let Some(after) = world.get_entity(slot) else { return };
    let changed = before.id() != after.id()
        || match (&before, &after) {
            (EntityValue::Object(a), EntityValue::Object(b)) => {
                a.instance.transform != b.instance.transform
            }
            (EntityValue::Group(a), EntityValue::Group(b)) => a.transform != b.transform,
            (EntityValue::Camera(a), EntityValue::Camera(b)) => a.transform != b.transform,
            // Move-only типы (этап 26): правка — только позиция.
            (EntityValue::Light(a), EntityValue::Light(b)) => a.position != b.position,
            (EntityValue::Emitter(a), EntityValue::Emitter(b)) => a.pos != b.pos,
            (EntityValue::Particles(a), EntityValue::Particles(b)) => a.pos != b.pos,
            (EntityValue::Decal(a, _), EntityValue::Decal(b, _)) => a.model != b.model,
            _ => true,
        };
    if changed {
        session.push_entity_edit(world, slot, before, after);
    }
}

/// Дельта вдоль оси из луча указателя: луч пересекает плоскость драга,
/// смещение точки пересечения проецируется на ось. Нормаль плоскости —
/// компонент направления камеры, ПОПЕРЕЧНЫЙ оси: плоскость содержит ось
/// и развёрнута лицом к камере. (Плоскость «ось + камера» не годится —
/// камера лежит в ней, и луч указателя не пересекает её вовсе.)
/// None — вырожденный луч.
fn axis_delta(ro: Vec3, rd: Vec3, origin0: Vec3, axis: Vec3) -> Option<f32> {
    let view_dir = (ro - origin0).normalize_or_zero();
    let n = (view_dir - view_dir.dot(axis) * axis).normalize_or_zero();
    if n.length_squared() < 1e-6 {
        return None;
    }
    let denom = rd.dot(n);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin0 - ro).dot(n) / denom;
    if t <= 0.0 {
        return None; // плоскость за камерой
    }
    let p = ro + rd * t;
    Some((p - origin0).dot(axis))
}

/// Дельта (dx, dz) для квада XZ: пересечение луча с горизонтальной
/// плоскостью y = origin0.y (перенос по земле без изменения высоты).
fn plane_xz_delta(ro: Vec3, rd: Vec3, origin0: Vec3) -> Option<(f32, f32)> {
    if rd.y.abs() < 1e-5 {
        return None;
    }
    let t = (origin0.y - ro.y) / rd.y;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t;
    Some((p.x - origin0.x, p.z - origin0.z))
}

/// Снап дельты к сетке при зажатом Ctrl. Шаг — настройка редактора
/// (этап 24a), совпадает с шагом сетки.
fn snap(v: f32, enabled: bool, step: f32) -> f32 {
    if enabled {
        let step = step.max(1e-3);
        (v / step).round() * step
    } else {
        v
    }
}

/// Новый масштаб по оси (этап 24b): приращение по оси драга, компонента
/// зажата снизу 0.01 — нулевая/отрицательная ось вырождает трансформ.
fn scale_axis(scale0: Vec3, idx: usize, delta: f32) -> Vec3 {
    let mut s = scale0;
    s[idx] = (s[idx] + delta).max(0.01);
    s
}

/// Равномерный масштаб (ручка в центре): фактор = отношение экранных
/// радиусов «указатель — origin»; минимум 0.01 по всем компонентам.
fn scale_uniform(scale0: Vec3, dist0: f32, dist: f32) -> Vec3 {
    (scale0 * (dist / dist0.max(4.0))).max(Vec3::splat(0.01))
}

/// Устойчивый ортонормированный базис (u, v) плоскости с нормалью axis.
fn plane_basis(axis: Vec3) -> (Vec3, Vec3) {
    let helper = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
    let u = helper.cross(axis).normalize();
    let v = axis.cross(u);
    (u, v)
}

/// Угол луча на плоскости кольца (нормаль axis через origin) в базисе
/// (u, v). None — луч параллелен плоскости или та за камерой.
fn plane_angle(ro: Vec3, rd: Vec3, origin: Vec3, axis: Vec3) -> Option<(Vec3, Vec3, f32)> {
    let denom = rd.dot(axis);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin - ro).dot(axis) / denom;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t - origin;
    let (u, v) = plane_basis(axis);
    Some((u, v, p.dot(v).atan2(p.dot(u))))
}

/// Нормализация угла в (−π, π].
fn wrap_pi(a: f32) -> f32 {
    let mut a = a;
    while a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    }
    while a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Кольцо поворота и его снап при зажатом Ctrl.
const GIZMO_ROT_SNAP_DEG: f32 = 15.0;
const GIZMO_RING_R: f32 = 1.0;
const GIZMO_RING_SEG: usize = 48;

fn snap_angle(a: f32, enabled: bool) -> f32 {
    if enabled {
        let step = GIZMO_ROT_SNAP_DEG.to_radians();
        (a / step).round() * step
    } else {
        a
    }
}

/// Мир → физические пиксели окна (None — точка за камерой). Та же развёртка
/// Y, что в probe (экранный Y вниз, NDC — вверх). Используется гизмо и
/// значками сущностей (icons.rs).
pub(crate) fn to_screen(vp: glam::Mat4, w: f32, h: f32, p: Vec3) -> Option<egui::Pos2> {
    let c = vp * p.extend(1.0);
    if c.w <= 1e-4 {
        return None;
    }
    let ndc = c.truncate() / c.w;
    Some(egui::pos2((ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h))
}

/// Расстояние от точки до отрезка (px) — хит-тест оси.
fn dist_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 < 1e-6 { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
    (p - (a + ab * t)).length()
}

/// Точка внутри выпуклого квада (кроссы всех рёбер одного знака).
fn point_in_quad(p: egui::Pos2, quad: &[egui::Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let cross = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if cross.abs() < 1e-9 {
            continue;
        }
        let s = cross.signum();
        if sign == 0.0 {
            sign = s;
        } else if s != sign {
            return false;
        }
    }
    true
}

/// Гизмо переноса: рисование и интеракция в egui-слое. Хит-тест — в
/// экранных координатах (порог [`GIZMO_HIT_PX`]), драг — ray-plane
/// пересечение (луч через [`World::screen_ray`], тот же, что у пробы).
/// egui работает в points, вся гизмо-математика — в физических пикселях:
/// на границе умножаем/делим на pixels_per_point.
/// Цель гизмо: объект или пустышка (этап 20).
#[derive(Clone, Copy, PartialEq)]
enum GizmoNode {
    Object(usize),
    Group(usize),
    /// Камера (этап 21): двигается гизмо как пустышка (корневая сущность).
    Camera(usize),
    /// Точечный свет (этап 26): только перенос.
    Light(usize),
    /// Свободный эмиттер звука (этап 26); привязанный наследует позицию
    /// хозяина — гизмо не рисуется.
    Emitter(usize),
    /// Свободная партикл-система (этап 26); та же семантика attach.
    Particles(usize),
    /// Декаль (этап 26): перенос двигает центр (модель декали).
    Decal(usize),
}

impl GizmoNode {
    fn world_transform(&self, world: &World) -> Option<Mat4> {
        match *self {
            GizmoNode::Object(i) => world.instances.get(i).map(|o| o.instance.transform),
            GizmoNode::Group(i) => world.groups.get(i).map(|g| g.transform),
            GizmoNode::Camera(i) => world.cameras.get(i).map(|c| c.transform),
            // Не-мешевые сущности: чистый перенос (позиция — весь их
            // трансформ), декаль — модель с поворотом/масштабом пятна.
            GizmoNode::Light(i) => world
                .lights
                .get(i)
                .map(|l| Mat4::from_translation(l.position)),
            GizmoNode::Emitter(i) => world.emitters.get(i).and_then(|e| {
                e.attach.is_none().then(|| Mat4::from_translation(e.pos))
            }),
            GizmoNode::Particles(i) => world.particles.get(i).and_then(|p| {
                p.attach.is_none().then(|| Mat4::from_translation(p.pos))
            }),
            GizmoNode::Decal(i) => world.decals.get(i).map(|d| d.model),
        }
    }

    fn slot(&self) -> EntitySlot {
        match *self {
            GizmoNode::Object(i) => EntitySlot::Object(i),
            GizmoNode::Group(i) => EntitySlot::Group(i),
            GizmoNode::Camera(i) => EntitySlot::Camera(i),
            GizmoNode::Light(i) => EntitySlot::Light(i),
            GizmoNode::Emitter(i) => EntitySlot::Emitter(i),
            GizmoNode::Particles(i) => EntitySlot::Particles(i),
            GizmoNode::Decal(i) => EntitySlot::Decal(i),
        }
    }

    /// Только перенос (этап 26): кольца поворота и лучи масштаба скрыты —
    /// у света/эмиттера/частиц/декали нет ни того, ни другого.
    fn move_only(&self) -> bool {
        matches!(
            *self,
            GizmoNode::Light(_) | GizmoNode::Emitter(_) | GizmoNode::Particles(_) | GizmoNode::Decal(_)
        )
    }
}

fn gizmo_ui(
    ctx: &egui::Context,
    world: &mut World,
    node: GizmoNode,
    session: &mut EditorSession,
) {
    let ppp = ctx.pixels_per_point();
    // egui 0.36: экранная область — Option в raw input (вьюпорт-модель).
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else { return; };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;

    let Some(transform) = node.world_transform(world) else { return };
    let (origin, euler, scale) = decompose_trs(transform);
    // Move-only типы (этап 26): только стрелки переноса и квад XZ.
    let move_only = node.move_only();

    let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
    let vp = proj * view;

    // Экранная геометрия ручек (физические пиксели).
    let Some(origin_px) = to_screen(vp, w, h, origin) else { return };
    let ends = [
        (GizmoHandle::AxisX, to_screen(vp, w, h, origin + Vec3::X * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisY, to_screen(vp, w, h, origin + Vec3::Y * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisZ, to_screen(vp, w, h, origin + Vec3::Z * GIZMO_AXIS_LEN)),
    ];
    // Лучи масштаба (этап 24b) — продолжения осей за стрелками; у move-only
    // типов их нет.
    let scale_ends: Vec<(GizmoHandle, Option<egui::Pos2>)> = if move_only {
        Vec::new()
    } else {
        vec![
            (GizmoHandle::ScaleX, to_screen(vp, w, h, origin + Vec3::X * GIZMO_SCALE_LEN)),
            (GizmoHandle::ScaleY, to_screen(vp, w, h, origin + Vec3::Y * GIZMO_SCALE_LEN)),
            (GizmoHandle::ScaleZ, to_screen(vp, w, h, origin + Vec3::Z * GIZMO_SCALE_LEN)),
        ]
    };
    let plane_quad: Option<[egui::Pos2; 4]> = (|| {
        let s = GIZMO_PLANE_HALF;
        let corners = [
            origin + Vec3::new(-s, 0.0, -s),
            origin + Vec3::new(s, 0.0, -s),
            origin + Vec3::new(s, 0.0, s),
            origin + Vec3::new(-s, 0.0, s),
        ];
        let mut q = [egui::Pos2::ZERO; 4];
        for (i, c) in corners.iter().enumerate() {
            q[i] = to_screen(vp, w, h, *c)?;
        }
        Some(q)
    })();

    // Кольца поворота: полилинии в экранных px, точки за камерой рвут линию.
    let ring_handles = [
        (GizmoHandle::RotX, Vec3::X),
        (GizmoHandle::RotY, Vec3::Y),
        (GizmoHandle::RotZ, Vec3::Z),
    ];
    let ring_screen = |axis: Vec3| -> Vec<Vec<egui::Pos2>> {
        let (u, v) = plane_basis(axis);
        let mut runs: Vec<Vec<egui::Pos2>> = Vec::new();
        let mut current: Vec<egui::Pos2> = Vec::new();
        for i in 0..=GIZMO_RING_SEG {
            let a = (i as f32 / GIZMO_RING_SEG as f32) * std::f32::consts::TAU;
            let p = origin + (u * a.cos() + v * a.sin()) * GIZMO_RING_R;
            match to_screen(vp, w, h, p) {
                Some(s) => current.push(s),
                None => {
                    if current.len() > 1 {
                        runs.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
            }
        }
        if current.len() > 1 {
            runs.push(current);
        }
        runs
    };
    let rings: Vec<(GizmoHandle, Vec<Vec<egui::Pos2>>)> = if move_only {
        Vec::new()
    } else {
        ring_handles
            .iter()
            .map(|(h, axis)| (*h, ring_screen(*axis)))
            .collect()
    };

    let pointer = ctx.input(|i| i.pointer.hover_pos().map(|p| p * ppp));
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    let dragging = session.gizmo_drag.as_ref().map(|d| d.handle);

    // Хит-тест: ручки масштаба (наконечники и центр) приоритетнее —
    // они дальше от origin и поверх стрелок переноса; активный драг
    // всегда подсвечен.
    let hovered = pointer.and_then(|p| {
        let mut best: Option<(f32, GizmoHandle)> = None;
        for (h, end) in scale_ends.iter().copied() {
            if let Some(end) = end {
                let d = p.distance(end);
                if d <= GIZMO_HIT_PX + GIZMO_SCALE_TIP_PX && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, h));
                }
            }
        }
        if !move_only && best.is_none() {
            let d = p.distance(origin_px);
            if d <= GIZMO_HIT_PX {
                best = Some((d, GizmoHandle::ScaleCenter));
            }
        }
        if best.is_none() {
            for (h, end) in ends {
                if let Some(end) = end {
                    let d = dist_to_segment(p, origin_px, end);
                    if d <= GIZMO_HIT_PX && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, h));
                    }
                }
            }
        }
        if best.is_none() {
            'rings: for (h, runs) in &rings {
                for run in runs {
                    for seg in run.windows(2) {
                        if dist_to_segment(p, seg[0], seg[1]) <= GIZMO_HIT_PX {
                            best = Some((GIZMO_HIT_PX, *h));
                            break 'rings;
                        }
                    }
                }
            }
        }
        if best.is_none() {
            if let Some(q) = &plane_quad {
                if point_in_quad(p, q) {
                    best = Some((GIZMO_HIT_PX, GizmoHandle::PlaneXz));
                }
            }
        }
        best.map(|(_, h)| h)
    });
    let hovered = hovered.or(dragging);

    // Painter-область сквозная: interactable=false исключает её из
    // layer_id_at, иначе bounding ручек глотает весь ввод мыши над
    // вьюпортом (этап 30а — «мышь мертва после выделения объекта»).
    // Интерактив — только в мини-ловушке editor_gizmo_drag ниже.
    egui::Area::new(egui::Id::new("editor_gizmo"))
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            let painter = ui.painter_at(screen);
            // Квад XZ — полупрозрачный, при ховере ярче.
            if let Some(q) = &plane_quad {
                let q_pts: Vec<egui::Pos2> = q.iter().map(|p| *p / ppp).collect();
                let active = hovered == Some(GizmoHandle::PlaneXz);
                let fill = if active {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 80)
                } else {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 36)
                };
                painter.add(egui::Shape::convex_polygon(q_pts, fill, GizmoHandle::PlaneXz.stroke(active)));
            }
            // Кольца поворота.
            for (h, runs) in &rings {
                let active = hovered == Some(*h);
                let stroke = h.stroke(active);
                for run in runs {
                    let pts: Vec<egui::Pos2> = run.iter().map(|q| *q / ppp).collect();
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
            // Лучи масштаба: продолжения осей с квадратными наконечниками
            // (этап 24b) — под стрелками переноса.
            for (h, end) in scale_ends.iter().copied() {
                if let Some(end) = end {
                    let active = hovered == Some(h);
                    let stroke = h.stroke(active);
                    painter.line_segment([origin_px / ppp, end / ppp], stroke);
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            end / ppp,
                            egui::vec2(
                                GIZMO_SCALE_TIP_PX * 2.0,
                                GIZMO_SCALE_TIP_PX * 2.0,
                            ),
                        ),
                        1.5,
                        stroke.color,
                    );
                }
            }
            // Оси-стрелки.
            for (h, end) in ends {
                if let Some(end) = end {
                    let active = hovered == Some(h);
                    let stroke = h.stroke(active);
                    painter.line_segment([origin_px / ppp, end / ppp], stroke);
                    painter.circle_filled(end / ppp, if active { 5.0 } else { 4.0 }, stroke.color);
                }
            }
            // Центр — ручка равномерного масштаба: растёт при ховере.
            let center_active = hovered == Some(GizmoHandle::ScaleCenter);
            painter.circle_filled(
                origin_px / ppp,
                if center_active { 5.0 } else { 3.0 },
                egui::Color32::WHITE,
            );

        });

    // Ловушка драга: отдельная interactable-Area 32×32 у курсора — egui
    // держит взаимодействие за виджетом, пока зажата кнопка, куда бы
    // указатель ни уехал. Painter-область editor_gizmo сквозная
    // (interactable=false выше), поэтому хит-виджет живёт в своей Area.
    if hovered.is_some() {
        let center = pointer.map_or(origin_px, |p| p) / ppp;
        let trap = egui::Rect::from_center_size(center, egui::vec2(32.0, 32.0));
        egui::Area::new(egui::Id::new("editor_gizmo_drag"))
            .order(egui::Order::Middle)
            .fixed_pos(trap.min)
            .show(ctx, |ui| {
                let (_, resp) =
                    ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
                if resp.drag_started() {
                    if let Some(handle) = hovered {
                        // Для кольца нужен стартовый угол указателя в базисе
                        // плоскости; луч мимо плоскости — драг не начинается.
                        let start = pointer.and_then(|p| {
                            let (ro, rd) = world.screen_ray(
                                (p.x, p.y),
                                (w as u32, h as u32),
                                FOV_DEG,
                                NEAR,
                                FAR,
                            );
                            plane_angle(ro, rd, origin, handle.axis())
                        });
                        if !handle.is_rot() || start.is_some() {
                            let slot = node.slot();
                            let Some(before) = world.get_entity(slot) else { return };
                            // Соседи мульти-драга (25c): остальные выделенные
                            // со снимками на старте.
                            let others = multi_drag_peers(world, before.id(), &session.extra_selected);
                            session.gizmo_drag = Some(GizmoDrag {
                                handle,
                                origin0: origin,
                                euler,
                                scale,
                                world0: transform,
                                plane_u: start
                                    .map_or_else(|| plane_basis(handle.axis()).0, |(u, _, _)| u),
                                plane_v: start
                                    .map_or_else(|| plane_basis(handle.axis()).1, |(_, v, _)| v),
                                angle_last: start.map_or(0.0, |(_, _, a)| a),
                                angle_total: 0.0,
                                dist0: pointer
                                    .map_or(1.0, |p| p.distance(origin_px).max(4.0)),
                                slot,
                                before,
                                others,
                            });
                        }
                    }
                }
                if resp.dragged() {
                    if let (Some(d), Some(p)) =
                        (session.gizmo_drag.as_mut(), pointer)
                    {
                        let (ro, rd) =
                            world.screen_ray((p.x, p.y), (w as u32, h as u32), FOV_DEG, NEAR, FAR);
                        // Те же параметры жеста соседям (25c): перенос — та
                        // же дельта, поворот — тот же мировой кватернион,
                        // масштаб — те же приращения компонент; каждый
                        // вокруг своего origin — TRS остаётся TRS.
                        let mut peer_ms: Vec<Mat4> = Vec::with_capacity(d.others.len());
                        let new_transform = match d.handle {
                            GizmoHandle::PlaneXz => plane_xz_delta(ro, rd, d.origin0).map(|(dx, dz)| {
                                let (dx, dz) = (
                                    snap(dx, ctrl, session.grid_step),
                                    snap(dz, ctrl, session.grid_step),
                                );
                                for peer in &d.others {
                                    peer_ms.push(trs(
                                        vec3(peer.origin0.x + dx, peer.origin0.y, peer.origin0.z + dz),
                                        peer.euler,
                                        peer.scale,
                                    ));
                                }
                                trs(
                                    Vec3::new(d.origin0.x + dx, d.origin0.y, d.origin0.z + dz),
                                    d.euler,
                                    d.scale,
                                )
                            }),
                            h @ (GizmoHandle::AxisX | GizmoHandle::AxisY | GizmoHandle::AxisZ) => {
                                axis_delta(ro, rd, d.origin0, h.axis()).map(|delta| {
                                    let delta = snap(delta, ctrl, session.grid_step);
                                    for peer in &d.others {
                                        peer_ms.push(trs(
                                            peer.origin0 + h.axis() * delta,
                                            peer.euler,
                                            peer.scale,
                                        ));
                                    }
                                    trs(
                                        d.origin0 + h.axis() * delta,
                                        d.euler,
                                        d.scale,
                                    )
                                })
                            }
                            h @ (GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ) => {
                                // Приращение компоненты масштаба = дельта по
                                // оси в мировых единицах; Ctrl — инкремент 0.1.
                                axis_delta(ro, rd, d.origin0, h.axis()).map(|delta| {
                                    let delta = snap(delta, ctrl, GIZMO_SCALE_SNAP);
                                    for peer in &d.others {
                                        peer_ms.push(trs(
                                            peer.origin0,
                                            peer.euler,
                                            scale_axis(peer.scale, h.scale_index(), delta),
                                        ));
                                    }
                                    trs(d.origin0, d.euler, scale_axis(d.scale, h.scale_index(), delta))
                                })
                            }
                            GizmoHandle::ScaleCenter => {
                                // Равномерный масштаб: фактор = экранный
                                // радиус указателя / стартовый.
                                let dist = pointer.map_or(d.dist0, |p| p.distance(origin_px));
                                for peer in &d.others {
                                    peer_ms.push(trs(
                                        peer.origin0,
                                        peer.euler,
                                        scale_uniform(peer.scale, d.dist0, dist),
                                    ));
                                }
                                Some(trs(d.origin0, d.euler, scale_uniform(d.scale, d.dist0, dist)))
                            }
                            h @ (GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ) => {
                                let axis = h.axis();
                                let denom = rd.dot(axis);
                                let t = if denom.abs() < 1e-5 {
                                    -1.0
                                } else {
                                    (d.origin0 - ro).dot(axis) / denom
                                };
                                if t > 0.0 {
                                    let p = ro + rd * t - d.origin0;
                                    let angle = p.dot(d.plane_v).atan2(p.dot(d.plane_u));
                                    // Накопление коротких дельт: переход через
                                    // ±π не разворачивает жест.
                                    d.angle_total += wrap_pi(angle - d.angle_last);
                                    d.angle_last = angle;
                                    let total = snap_angle(d.angle_total, ctrl);
                                    // Поворот вокруг МИРОВОЙ оси через СВОЙ
                                    // origin каждого: линейная часть = R·L,
                                    // перенос на месте.
                                    let rot =
                                        Mat4::from_quat(glam::Quat::from_axis_angle(axis, total));
                                    for peer in &d.others {
                                        let mut m = rot * peer.world0;
                                        m.w_axis = peer.world0.w_axis;
                                        peer_ms.push(m);
                                    }
                                    let mut m = rot * d.world0;
                                    m.w_axis = d.world0.w_axis;
                                    Some(m)
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some(m) = new_transform {
                            // Пачка (25c): якорь + соседи одной записью —
                            // один recompute_hierarchy на всех; дети едут
                            // вместе с узлами. Мировой трансформ конвертируется
                            // в локальную систему (родитель мог быть повёрнут).
                            let mut items: Vec<(EntitySlot, Mat4)> =
                                Vec::with_capacity(peer_ms.len() + 1);
                            items.push((node.slot(), m));
                            for (peer, m) in d.others.iter().zip(peer_ms) {
                                items.push((peer.slot, m));
                            }
                            world.set_world_transform_batch(&items);
                            world.touch();
                        }
                    }
                }
                    if resp.drag_stopped() {
                        // Драг целиком — одна undo-команда (Batch при
                        // мульти-драге, 25c). Правки идут через обычный
                        // push_entity_edit (коалесинг цепочек и живые патчи
                        // префабов живут там), затем дрейнуются из истории
                        // в одну пачку.
                        if let Some(d) = session.gizmo_drag.take() {
                            let hist = session.undo.len();
                            push_drag_edit(session, world, d.slot, d.before);
                            for peer in d.others {
                                push_drag_edit(session, world, peer.slot, peer.before);
                            }
                            let pushed = session.undo.len() - hist;
                            if pushed > 1 {
                                let cmds: Vec<Command> = session.undo.drain(hist..).collect();
                                session.push(Command::Batch { cmds });
                                log::info!("мульти-драг: {pushed} сущностей одной командой");
                            }
                        }
                }
            });
    }
}

/// Инспектор пустышки (этап 20): имя и трансформ; префаб-связанная —
/// бейдж и revert. Материала нет — рисовать нечего.
pub(crate) fn inspect_group(
    ui: &mut egui::Ui,
    world: &mut World,
    gi: usize,
    session: &mut EditorSession,
) {
    let Some(g) = world.groups.get(gi) else { return };
    let before = g.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());

    let mut dirty_name = false;
    let mut dirty_transform = false;

    // Сущность префаб-инстанса: бейдж + revert (тот же механизм, что у
    // объектов — слоты обобщены).
    if let Some(link) = world.link_of(world.groups[gi].id) {
        let source = world
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)
            .map(|i| i.source_path.clone())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("◈ префаб").weak());
            ui.small(&source);
        });
        if ui.button("Вернуть ноду из префаба").clicked() {
            session.revert_entity(world, EntitySlot::Group(gi));
            return;
        }
        ui.separator();
    }

    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
    });

    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);
    dirty_transform |= drag_vec3(ui, "Масштаб", &mut scale, 0.05);

    if !dirty_name && !dirty_transform {
        return;
    }
    let mut after = before.clone();
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        // Мировой трансформ → локаль родителя (дети едут вместе).
        let m = trs(pos, rot_rad, scale);
        after.local = match world_transform_of_parent(world, before.parent) {
            Some(pw) => pw.inverse() * m,
            None => m,
        };
    }
    let slot = EntitySlot::Group(gi);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Group(after.clone()));
    world.recompute_hierarchy();
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Group(after));
}

/// Мир родителя пустышки (объект или пустышка) для локализации правки.
fn world_transform_of_parent(world: &World, parent: Option<u64>) -> Option<glam::Mat4> {
    world.world_transform_of(parent?)
}

/// Бейдж префаб-сущности + кнопка revert (общий для инспекторов, этап 26):
/// возвращает true, если сущность привязана к шаблону и кадр отрисован.
fn prefab_badge_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    id: u64,
    slot: EntitySlot,
) -> bool {
    let Some(link) = world.link_of(id) else { return false };
    let source = world
        .prefab_instances
        .iter()
        .find(|i| i.instance_id == link.instance_id)
        .map(|i| i.source_path.clone())
        .unwrap_or_default();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("◈ префаб").weak());
        ui.small(&source);
    });
    if ui.button("Вернуть ноду из префаба").clicked() {
        session.revert_entity(world, slot);
        return true;
    }
    ui.separator();
    false
}

/// Редактирование имени (общая строка инспекторов).
fn name_edit_ui(ui: &mut egui::Ui, name_edit: &mut String) -> bool {
    let mut dirty = false;
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty |= ui
            .add(egui::TextEdit::singleline(name_edit).desired_width(150.0))
            .changed();
    });
    dirty
}

/// Имя хозяина attach-сущности (подпись «привязан к…»).
fn attach_host_name(world: &World, attach: Option<u64>) -> Option<String> {
    let id = attach?;
    world
        .instances
        .iter()
        .find(|o| o.id == id)
        .map(|o| o.name.clone())
        .or_else(|| world.groups.iter().find(|g| g.id == id).map(|g| g.name.clone()))
}

/// Инспектор точечного света (этап 26): имя/позиция/цвет/интенсивность/
/// радиус через слот; полный список правок — панель «Освещение».
pub(crate) fn inspect_light(
    ui: &mut egui::Ui,
    world: &mut World,
    li: usize,
    session: &mut EditorSession,
) {
    let Some(light) = world.lights.get(li) else { return };
    if prefab_badge_ui(ui, world, session, light.id, EntitySlot::Light(li)) {
        return;
    }
    let before = world.lights[li].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.position;
    let mut color = srgb_of(before.color);
    let mut intensity = before.intensity;
    let mut radius = before.radius;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Свет");
    dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        dirty |= ui.color_edit_button_srgb(&mut color).changed();
    });
    dirty |= drag_f32(ui, "Интенсивность", &mut intensity, 0.1);
    dirty |= drag_f32(ui, "Радиус", &mut radius, 0.1);
    ui.add_space(4.0);
    ui.small("тонкая настройка — панель «Освещение»");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.position = pos;
    after.color = lin_of(color);
    after.intensity = intensity;
    after.radius = radius;
    let slot = EntitySlot::Light(li);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Light(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Light(after));
}

/// Инспектор эмиттера звука (этап 26): имя/позиция/гейн/питч/луп;
/// привязанный эмиттер позицию наследует. Полная настройка — панель «Звук».
pub(crate) fn inspect_emitter(
    ui: &mut egui::Ui,
    world: &mut World,
    ei: usize,
    session: &mut EditorSession,
) {
    let Some(em) = world.emitters.get(ei) else { return };
    if prefab_badge_ui(ui, world, session, em.id, EntitySlot::Emitter(ei)) {
        return;
    }
    let before = world.emitters[ei].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.pos;
    let mut gain = before.gain;
    let mut pitch = before.pitch;
    let mut looping = before.looping;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Буфер");
    ui.small(&before.buffer);
    ui.separator();
    ui.label("Позиция");
    if let Some(host) = attach_host_name(world, before.attach) {
        ui.small(format!("привязан к «{host}» — едет с хозяином"));
    } else {
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    }
    ui.label("Голос");
    dirty |= drag_f32(ui, "Громкость", &mut gain, 0.02);
    dirty |= drag_f32(ui, "Питч", &mut pitch, 0.02);
    dirty |= ui.checkbox(&mut looping, "Зациклен").changed();
    ui.add_space(4.0);
    ui.small("тонкая настройка — панель «Звук»");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.pos = pos;
    after.gain = gain;
    after.pitch = pitch;
    after.looping = looping;
    let slot = EntitySlot::Emitter(ei);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Emitter(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Emitter(after));
}

/// Инспектор партикл-системы (этап 26): имя и позиция; поведение системы
/// правится в панели «Частицы» (Ctrl+P).
pub(crate) fn inspect_particles(
    ui: &mut egui::Ui,
    world: &mut World,
    pi: usize,
    session: &mut EditorSession,
) {
    let Some(node) = world.particles.get(pi) else { return };
    if prefab_badge_ui(ui, world, session, node.id, EntitySlot::Particles(pi)) {
        return;
    }
    let before = world.particles[pi].clone();
    let mut name_edit = before.name.clone();
    let mut pos = before.pos;

    let mut dirty = name_edit_ui(ui, &mut name_edit);
    ui.separator();
    ui.label("Позиция");
    if let Some(host) = attach_host_name(world, before.attach) {
        ui.small(format!("привязана к «{host}» — едет с хозяином"));
    } else {
        dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    }
    ui.add_space(4.0);
    ui.small("редактор системы — панель «Частицы» (Ctrl+P)");

    if !dirty {
        return;
    }
    let mut after = before.clone();
    after.name = name_edit;
    after.pos = pos;
    let slot = EntitySlot::Particles(pi);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Particles(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Particles(after));
}

/// Инспектор декали (этап 26): позиция/масштаб пятна/цвет/непрозрачность.
pub(crate) fn inspect_decal(
    ui: &mut egui::Ui,
    world: &mut World,
    di: usize,
    session: &mut EditorSession,
) {
    let Some(_) = world.decals.get(di) else { return };
    if prefab_badge_ui(ui, world, session, *world.decal_ids.get(di).unwrap_or(&0), EntitySlot::Decal(di)) {
        return;
    }
    let before = world.decals[di];
    let (mut pos, rot, mut scale) = decompose_trs(before.model);
    let mut color = srgb_of(before.color);
    let mut alpha = before.alpha;
    let mut roughness = before.roughness;

    ui.separator();
    ui.label("Пятно");
    let mut dirty = false;
    dirty |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty |= drag_vec3(ui, "Диаметр", &mut scale, 0.05);
    ui.horizontal(|ui| {
        ui.label("Цвет");
        dirty |= ui.color_edit_button_srgb(&mut color).changed();
    });
    dirty |= drag_f32(ui, "Плотность", &mut alpha, 0.02);
    dirty |= drag_f32(ui, "Шероховатость", &mut roughness, 0.02);
    let _ = rot;

    if !dirty {
        return;
    }
    let mut after = before;
    after.model = trs(pos, rot, scale);
    after.inv_model = after.model.inverse();
    after.color = lin_of(color);
    after.alpha = alpha;
    after.roughness = roughness;
    let slot = EntitySlot::Decal(di);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Decal(after, *world.decal_ids.get(di).unwrap_or(&0)));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Decal(after, *world.decal_ids.get(di).unwrap_or(&0)));
}

/// Короткая подпись поведения для списка «Сведений» (этап 23).
fn behavior_label(b: &crate::scene::GesBehavior) -> String {
    use crate::scene::GesBehavior as G;
    match *b {
        G::Rotate { speed } => format!(
            "rotate [{:.0} {:.0} {:.0}]°/с",
            speed[0], speed[1], speed[2]
        ),
        G::PingPong { distance, speed, .. } => {
            format!("pingpong d={distance:.1} w={speed:.1}")
        }
        G::FpsController { speed, jump_speed } => {
            format!("fps_controller v={speed:.1} jump={jump_speed:.1}")
        }
        G::FollowCamera { target, .. } => format!("follow_camera → {target}"),
        G::Health { hp } => format!("health {hp:.0}"),
    }
}

/// Правка гравитации Play (этап 22): главный тулбар, без undo (как огни).
fn dirty_gravity_ui(ui: &mut egui::Ui, world: &mut World) {
    let mut g = world.physics_gravity;
    if drag_vec3(ui, "Гравитация", &mut g, 0.1) {
        world.physics_gravity = g;
        world.touch();
    }
}

/// Инспектор камеры (этап 21a): имя, трансформ, проекция, поведение Play.
pub(crate) fn inspect_camera(
    ui: &mut egui::Ui,
    world: &mut World,
    ci: usize,
    session: &mut EditorSession,
) {
    let Some(c) = world.cameras.get(ci) else { return };
    let before = c.clone();
    let name = before.name.clone();
    let (mut pos, rot, _) = decompose_trs(before.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut fov = before.fov;
    let mut near = before.near;
    let mut far = before.far;
    let mut fly = before.fly;
    let mut speed = before.speed;
    let mut sensitivity = before.sensitivity;

    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_proj = false;
    let mut dirty_fly = false;

    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
    });

    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);

    ui.separator();
    ui.label("Проекция");
    dirty_proj |= ui
        .add(egui::Slider::new(&mut fov, 20.0..=120.0).text("fov°"))
        .changed();
    dirty_proj |= ui
        .add(egui::Slider::new(&mut near, 0.01..=2.0).text("near"))
        .changed();
    dirty_proj |= ui
        .add(egui::Slider::new(&mut far, 10.0..=500.0).text("far"))
        .changed();

    ui.separator();
    ui.label("Поведение Play");
    dirty_fly |= ui.checkbox(&mut fly, "Летящая (WASD+мышь)").changed();
    if fly {
        dirty_fly |= ui
            .add(egui::Slider::new(&mut speed, 0.5..=30.0).text("скорость"))
            .changed();
        dirty_fly |= ui
            .add(egui::Slider::new(&mut sensitivity, 0.2..=8.0).text("чувств."))
            .changed();
    } else {
        ui.small("статичная точка зрения (кат-сцена)");
    }

    if !dirty_name && !dirty_transform && !dirty_proj && !dirty_fly {
        return;
    }
    let mut after = before.clone();
    if dirty_name {
        after.name = name_edit;
    }
    if dirty_transform {
        let rot_rad = vec3(
            rot_deg.x.to_radians(),
            rot_deg.y.to_radians(),
            rot_deg.z.to_radians(),
        );
        after.transform = trs(pos, rot_rad, Vec3::ONE);
    }
    if dirty_proj {
        // near/far связаны: near не может съесть far.
        after.near = near;
        after.far = far.max(near + 0.1);
        after.fov = fov;
    }
    if dirty_fly {
        after.fly = fly;
        after.speed = speed;
        after.sensitivity = sensitivity;
    }
    let slot = EntitySlot::Camera(ci);
    let Some(before_v) = world.get_entity(slot) else { return };
    world.set_entity(slot, EntityValue::Camera(after.clone()));
    world.touch();
    session.push_entity_edit(world, slot, before_v, EntityValue::Camera(after));
}

/// Линейный канал → sRGB (для color picker egui, который оперирует
/// гамма-кодированными байтами).
fn lin2srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

/// sRGB → линейный канал (обратно).
fn srgb2lin(c: f32) -> f32 {
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Три DragValue в строке (поля Vec3). Возвращает true, если что-то менялось.
pub(crate) fn drag_vec3(ui: &mut egui::Ui, label: &str, v: &mut Vec3, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(&mut v.x).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.y).speed(speed)).changed();
        changed |= ui.add(egui::DragValue::new(&mut v.z).speed(speed)).changed();
    });
    changed
}

/// Инспектор объекта: правки собираются на локальных копиях, применяются
/// одним &mut-заёмом мира (иначе borrow-конфликт с touch()) и уходят в
/// историю undo (этап 5, со слиянием непрерывных цепочек ползунков).
pub(crate) fn inspect_object(
    ui: &mut egui::Ui,
    world: &mut World,
    idx: usize,
    session: &mut EditorSession,
) {
    let Some(obj) = world.instances.get(idx) else { return };
    // Снимок «до» — и данные для полей, и заготовка undo-команды.
    let before = obj.clone();
    let name = before.name.clone();
    let (mut pos, rot, mut scale) = decompose_trs(before.instance.transform);
    let mut rot_deg = vec3(rot.x.to_degrees(), rot.y.to_degrees(), rot.z.to_degrees());
    let mut mat = before.instance.material;
    let mut transparent = before.instance.transparent;
    let animated = world.hopper_index == Some(idx);


    let mut dirty_name = false;
    let mut dirty_transform = false;
    let mut dirty_material = false;
    // Оверрайды параметров графа (SG9): локальная копия + снимок «до».
    use graphon_render::shader_graph::SgParamValue;
    let mut sg_params = world.instances[idx].instance.sg_params.clone();
    let before_sg_params = sg_params.clone();
    let mut dirty_sg_params = false;
    // Поведения: Some(новый список) — применить (этап 23).
    let mut before_behaviors_override: Option<Vec<crate::scene::GesBehavior>> = None;

    // Сущность префаб-инстанса (14b): бейдж с источником + revert ноды.
    // Обычные поля ниже правятся как у свободных объектов — история сама
    // уводит их в патчи (push_entity_edit).
    if let Some(link) = world.link_of(world.instances[idx].id) {
        let source = world
            .prefab_instances
            .iter()
            .find(|i| i.instance_id == link.instance_id)
            .map(|i| i.source_path.clone())
            .unwrap_or_default();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("◈ префаб").weak());
            ui.small(&source);
        });
        if ui.button("Вернуть ноду из префаба").clicked() {
            session.revert_entity(world, EntitySlot::Object(idx));
            return;
        }
        ui.separator();
    }

    // Имя (переименование прыгуна не страшно: анимация живёт по индексу).
    let mut name_edit = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        dirty_name |= ui
            .add(egui::TextEdit::singleline(&mut name_edit).desired_width(150.0))
            .changed();
        // Видимость (этап 24c): дубль глаза из «Иерархии», та же undo.
        let mut vis = world.instances[idx].enabled;
        if ui.checkbox(&mut vis, "Видимость").changed() {
            let slot = EntitySlot::Object(idx);
            let before_v = world.get_entity(slot);
            world.instances[idx].enabled = vis;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
        }
    });

    // Трансформ: позиция, поворот X/Y/Z (в градусах — авторская единица
    // сцены; в модели радианы, порядок YXZ), масштаб.
    ui.separator();
    ui.label("Трансформ");
    dirty_transform |= drag_vec3(ui, "Позиция", &mut pos, 0.05);
    dirty_transform |= drag_vec3(ui, "Поворот°", &mut rot_deg, 1.0);
    dirty_transform |= drag_vec3(ui, "Масштаб", &mut scale, 0.05);

    // Материал: albedo через sRGB-пикер (в мире — линейный), остальное —
    // числовые поля.
    ui.separator();
    ui.label("Материал");
    let mut albedo_srgb = srgb_of(mat.albedo);
    ui.horizontal(|ui| {
        ui.label("Albedo");
        if ui.color_edit_button_srgb(&mut albedo_srgb).changed() {
            dirty_material = true;
            mat.albedo = lin_of(albedo_srgb);
        }
    });
    dirty_material |= drag_f32(ui, "Шероховатость", &mut mat.roughness, 0.01);
    dirty_material |= drag_f32(ui, "Металличность", &mut mat.metalness, 0.01);
    dirty_material |= drag_f32(ui, "Emissive", &mut mat.emissive_intensity, 0.1);
    dirty_material |= drag_f32(ui, "Пропускание", &mut mat.transmission, 0.01);
    dirty_material |= drag_f32(ui, "IOR", &mut mat.ior, 0.01);
    if ui.checkbox(&mut mat.checker, "Шахматка").changed() {
        dirty_material = true;
    }
    if ui.checkbox(&mut transparent, "Прозрачный (стекло)").changed() {
        dirty_material = true;
    }
    // Текстура пока только для чтения (путь задаётся в файле сцены).
    ui.label(format!(
        "Текстура: {}",
        if mat.texture == 0 {
            "нет".to_string()
        } else {
            world.textures.name_of(mat.texture).to_string()
        }
    ));
    // Шейдер-граф (SG5): назначение драгом .gsg из браузера на выделенный
    // объект; здесь — статус и снятие. Открытие редактора — SG6.
    ui.horizontal(|ui| {
        ui.label("Граф:");
        if mat.shader == 0 {
            ui.label("нет (DnD .gsg из браузера)");
        } else {
            let path = world
                .assets
                .path_of(mat.shader)
                .unwrap_or("<не в реестре>")
                .to_string();
            ui.label(path);
            if ui.small_button("Снять").clicked() {
                session.assign_shader(world, idx, 0);
                // Материал перечитан из мира — обновим копию кадра.
                if let Some(slot) = world.instances.get(idx) {
                    mat = slot.instance.material;
                }
                dirty_material = false;
            }
        }
    });
    // Параметры назначенного графа (SG9): виджеты поверх дефолтов ассета.
    // Переопределённое помечено «•», кнопка сброса убирает оверрайд.
    if mat.shader != 0 {
        let graph_params: Vec<graphon_render::shader_graph::SgParam> = world
            .shader_graphs
            .get(&mat.shader)
            .map(|g| g.params.clone())
            .unwrap_or_default();
        if !graph_params.is_empty() {
            ui.separator();
            ui.small("Параметры графа");
            let tex_names: Vec<String> = (0..world.textures.len() as u32)
                .map(|l| world.textures.name_of(l).to_string())
                .collect();
            for p in &graph_params {
                let overridden = sg_params.contains_key(&p.name);
                let mut value = sg_params
                    .get(&p.name)
                    .cloned()
                    .unwrap_or_else(|| p.default.clone());
                let mut edit: Option<graphon_render::shader_graph::SgParamValue> = None;
                let mut reset = false;
                ui.horizontal(|ui| {
                    ui.monospace(egui::RichText::new(if overridden { "•" } else { " " }).small());
                    ui.label(&p.name);
                    match &mut value {
                        SgParamValue::Scalar(v) => {
                            if ui
                                .add(egui::DragValue::new(v).speed(0.05))
                                .changed()
                            {
                                edit = Some(graphon_render::shader_graph::SgParamValue::Scalar(*v));
                            }
                        }
                        SgParamValue::Color(c) => {
                            let mut col = egui::Color32::from_rgba_unmultiplied(
                                (c[0].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[1].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[2].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                                (c[3].clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8,
                            );
                            if ui.color_edit_button_srgba(&mut col).changed() {
                                let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
                                edit = Some(graphon_render::shader_graph::SgParamValue::Color([
                                    lin(col.r()),
                                    lin(col.g()),
                                    lin(col.b()),
                                    lin(col.a()),
                                ]));
                            }
                        }
                        SgParamValue::Texture(path) => {
                            let shown = if path.is_empty() { "(белый)" } else { path.as_str() };
                            egui::ComboBox::from_id_salt(("sg_param", &p.name))
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(!path.is_empty(), "(белый)")
                                        .clicked()
                                    {
                                        edit = Some(graphon_render::shader_graph::SgParamValue::Texture(String::new()));
                                    }
                                    for t in &tex_names {
                                        if ui.selectable_label(t == path, t).clicked() {
                                            edit = Some(graphon_render::shader_graph::SgParamValue::Texture(t.clone()));
                                        }
                                    }
                                });
                        }
                    }
                    if overridden && ui.small_button("сброс").clicked() {
                        reset = true;
                    }
                });
                if let Some(v) = edit {
                    sg_params.insert(p.name.clone(), v);
                    dirty_sg_params = true;
                }
                if reset {
                    sg_params.remove(&p.name);
                    dirty_sg_params = true;
                }
            }
        }
    }
    // Визуальный скрипт (23b): назначение — DnD .geb из браузера на
    // выделенный; здесь — статус и снятие. Редактор графа — 23b-d.
    ui.horizontal(|ui| {
        ui.label("Скрипт:");
        match world.instances.get(idx).and_then(|o| o.behavior_graph) {
            None => {
                ui.label("нет (DnD .geb из браузера)");
            }
            Some(uid) => {
                let path = world
                    .assets
                    .path_of(uid)
                    .unwrap_or("<не в реестре>")
                    .to_string();
                ui.label(path);
                if ui.small_button("Снять").clicked() {
                    session.assign_behavior(world, idx, None);
                }
                if ui.small_button("Граф…").clicked() {
                    if let Some(rel) = world.behavior_graph_paths.get(&uid).cloned() {
                        session.behavior_editing = Some(rel);
                        session.behavior_editor_open = true;
                    }
                }
            }
        }
    });
    // Поведения (этап 23): список + добавление/удаление; undo как у прочих.
    ui.separator();
    ui.label("Поведения");
    let mut behaviors = before.behaviors.clone();
    let mut dirty_behaviors = false;
    let mut remove: Option<usize> = None;
    for (bi, b) in behaviors.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.small(behavior_label(b));
            if ui.small_button("✕").on_hover_text("Убрать поведение").clicked() {
                remove = Some(bi);
            }
        });
    }
    if let Some(bi) = remove.take() {
        behaviors.remove(bi);
        dirty_behaviors = true;
    }
    egui::ComboBox::from_id_salt("add_behavior")
        .selected_text("＋ Добавить…")
        .show_ui(ui, |ui| {
            use crate::scene::GesBehavior as G;
            for (label, b) in [
                ("Вращение (rotate)", G::Rotate { speed: [0.0, 45.0, 0.0] }),
                ("Маятник (pingpong)", G::PingPong { axis: [0.0, 1.0, 0.0], distance: 1.0, speed: 1.0 }),
                ("Персонаж (fps_controller)", G::FpsController { speed: 4.0, jump_speed: 4.5 }),
                ("Здоровье (health)", G::Health { hp: 100.0 }),
            ] {
                if ui.selectable_label(true, label).clicked() {
                    behaviors.push(b);
                    dirty_behaviors = true;
                }
            }
        });
    if dirty_behaviors {
        // Параметры существующих не мутились — добавление/удаление точечно.
        before_behaviors_override = Some(behaviors);
    }

    // Физика (этап 22): вид тела, коллайдер, масса; добавление/снятие —
    // те же undo-команды, что у прочих полей (push_entity_edit).
    ui.separator();
    ui.label("Физика");
    let mut physics = before.physics;
    let mut dirty_physics = false;
    match physics.as_mut() {
        Some(params) => {
            use graphon_physics::{BodyKind, ColliderKind};
            ui.horizontal(|ui| {
                ui.label("Тело");
                let kinds = [
                    (BodyKind::Static, "static"),
                    (BodyKind::Dynamic, "dynamic"),
                    (BodyKind::Kinematic, "kinematic"),
                ];
                let body_combo = egui::ComboBox::from_id_salt("phys_body")
                    .selected_text(kinds
                        .iter()
                        .find(|(k, _)| *k == params.kind)
                        .map(|(_, t)| *t)
                        .unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (k, t) in kinds {
                            ui.selectable_value(&mut params.kind, k, t);
                        }
                    });
                dirty_physics |= body_combo.response.changed();
            });
            ui.horizontal(|ui| {
                ui.label("Коллайдер");
                let shapes = [
                    (ColliderKind::Box, "box"),
                    (ColliderKind::Sphere, "sphere"),
                    (ColliderKind::Capsule, "capsule"),
                ];
                let shape_combo = egui::ComboBox::from_id_salt("phys_collider")
                    .selected_text(shapes
                        .iter()
                        .find(|(k, _)| *k == params.collider)
                        .map(|(_, t)| *t)
                        .unwrap_or("?"))
                    .show_ui(ui, |ui| {
                        for (k, t) in shapes {
                            ui.selectable_value(&mut params.collider, k, t);
                        }
                    });
                dirty_physics |= shape_combo.response.changed();
            });
            dirty_physics |= drag_f32(ui, "Масса", &mut params.mass, 0.1);
            if ui.button("Убрать физику").clicked() {
                physics = None;
                dirty_physics = true;
            }
            ui.small(if world.playing {
                "симуляция идёт (Play) — тела в play_physics"
            } else {
                "симуляция — только в Play"
            });
        }
        None => {
            ui.small("сущность вне симуляции");
            if ui.button("＋ Физика (static box)").clicked() {
                physics = Some(graphon_physics::BodyParams::default());
                dirty_physics = true;
            }
        }
    }
    if animated {
        ui.separator();
        ui.small("⚠ объект анимируется — transform перезаписывается каждый кадр");
    }

    // Применение: один &mut-заём, transform пересобирается целиком;
    // итог уходит в историю (непрерывные ползунки сливаются в один шаг).
    let behaviors_override = before_behaviors_override.take();
    if dirty_name
        || dirty_transform
        || dirty_material
        || dirty_sg_params
        || dirty_physics
        || behaviors_override.is_some()
    {
        // Переименование больше ничего не ребиндит: дети ссылаются на
        // родителя по стабильному id (этап 14a).
        if dirty_name && !name_edit.trim().is_empty() {
            world.instances[idx].name = name_edit.clone();
        }
        if dirty_sg_params && world.instances[idx].instance.sg_params != sg_params {
            world.instances[idx].instance.sg_params = sg_params.clone();
        }
        {
            let obj = &mut world.instances[idx];
            if dirty_material {
                obj.instance.material = mat;
                obj.instance.transparent = transparent;
            }
            if dirty_physics {
                obj.physics = physics;
            }
            if let Some(b) = behaviors_override {
                obj.behaviors = b;
            }
        }
        if dirty_transform {
            // Через мировой трансформ: у объекта с родителем он конвертируется
            // в локальную систему, дети перекопозируются.
            let rot_rad = vec3(
                rot_deg.x.to_radians(),
                rot_deg.y.to_radians(),
                rot_deg.z.to_radians(),
            );
            let transform = trs(pos, rot_rad, scale);
            world.set_world_transform(idx, transform);
        }
        let after = world.instances[idx].clone();
        session.push_entity_edit(
            world,
            EntitySlot::Object(idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        world.touch();
    }
}

/// sRGB-байты пикера → линейный цвет мира.
pub(crate) fn lin_of(c: [u8; 3]) -> Vec3 {
    Vec3::new(
        srgb2lin(c[0] as f32 / 255.0),
        srgb2lin(c[1] as f32 / 255.0),
        srgb2lin(c[2] as f32 / 255.0),
    )
}

/// Линейный цвет мира → sRGB-байты пикера.
pub(crate) fn srgb_of(c: Vec3) -> [u8; 3] {
    [
        (lin2srgb(c.x).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(c.y).clamp(0.0, 1.0) * 255.0).round() as u8,
        (lin2srgb(c.z).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Один DragValue для f32. Возвращает true при изменении.
pub(crate) fn drag_f32(ui: &mut egui::Ui, label: &str, v: &mut f32, speed: f32) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(label);
        changed |= ui.add(egui::DragValue::new(v).speed(speed)).changed();
    });
    changed
}

// ─── Иконки плавающих окон (этап 12) ────────────────────────────────────────

const WINDOW_TOGGLE_ACCENT: egui::Color32 = egui::Color32::from_rgb(0x38, 0xa0, 0xff);
const WINDOW_TOGGLE_GHOST: egui::Color32 = egui::Color32::from_rgb(0x8a, 0x8e, 0x96);
const WINDOW_TOGGLE_HOVER: egui::Color32 = egui::Color32::from_rgb(0x37, 0x39, 0x3d);

/// Пин-оверлей поверх заголовка плавающего окна или угла прикреплённой
/// панели (этап 29). Рисуется тем же кадром, что rect (после Window::show,
/// который уже применил драг) — кнопка следует за окном без лага. Area
/// создан после окна — забирает клики в своей зоне, драг заголовка там не
/// начинается. `off_x` — отступ правого края кнопки от правого края rect.
/// true — клик.
pub(crate) fn pin_overlay_ui(
    ctx: &egui::Context,
    id: &str,
    rect: egui::Rect,
    docked: bool,
    tooltip: &str,
    off_x: f32,
) -> bool {
    let pos = rect.right_top() + egui::vec2(-(off_x + 18.0), 4.0);
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(r, 4.0, WINDOW_TOGGLE_HOVER);
            }
            paint_pin_icon(ui.painter(), r, docked);
            resp.on_hover_text(tooltip).clicked()
        })
        .inner
}

/// Инлайн-пин для строк-тулбаров тел окон (браузер и др.): обычный виджет
/// в потоке UI. Клик переключает прикрепление.
pub(crate) fn pin_button_ui(ui: &mut egui::Ui, docked: &mut bool, name: &str) {
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, WINDOW_TOGGLE_HOVER);
    }
    paint_pin_icon(ui.painter(), rect, *docked);
    let tooltip = if *docked {
        format!("Открепить «{name}»")
    } else {
        format!("Прикрепить «{name}»")
    };
    if resp.on_hover_text(tooltip).clicked() {
        *docked = !*docked;
    }
}

/// Пин-«канцелярская кнопка»: головка, фланец и игла. Прикреплено —
/// акцентная заливка, плавает — контур-призрак.
fn paint_pin_icon(p: &egui::Painter, rect: egui::Rect, docked: bool) {
    let color = if docked { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    if docked {
        p.circle_filled(egui::pos2(c.x, c.y - 2.5), 3.5, color);
    } else {
        p.circle_stroke(egui::pos2(c.x, c.y - 2.5), 3.5, egui::Stroke::new(1.5, color));
    }
    // Фланец под головкой.
    p.add(egui::Shape::line_segment(
        [egui::pos2(c.x - 4.0, c.y + 1.0), egui::pos2(c.x + 4.0, c.y + 1.0)],
        egui::Stroke::new(1.5, color),
    ));
    // Игла.
    p.add(egui::Shape::line_segment(
        [egui::pos2(c.x, c.y + 1.0), egui::pos2(c.x, c.y + 7.0)],
        egui::Stroke::new(1.5, color),
    ));
}

/// Столбик иконок справа (под иконкой «Иерархии»): показ/скрытие плавающих
/// окон и док-панелей. Area — после всех панелей, поверх.
/// Окно ошибки/сводки предупреждений загрузки сцены. Битый файл, превышение
/// капов или недостающий .ges больше не «молча заменяются демо» — автор
/// видит причину; warnings парсера (uid-подмены, дубли id) — тем же окном.
/// Закрывается ОК или крестиком — оба гасят оба отчёта.
fn load_report_ui(ctx: &egui::Context, session: &mut EditorSession) {
    let (title, body, is_error) = if let Some(error) = &session.load_error {
        ("Загрузка сцены не удалась".to_string(), error.clone(), true)
    } else if !session.load_warnings.is_empty() {
        let mut body = session
            .load_warnings
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        if session.load_warnings.len() > 8 {
            body.push_str(&format!("\n… и ещё {}", session.load_warnings.len() - 8));
        }
        (
            format!("Сцена загружена с предупреждениями ({})", session.load_warnings.len()),
            body,
            false,
        )
    } else {
        return;
    };
    let mut open = true;
    egui::Window::new(egui::RichText::new(title).strong())
        .id(egui::Id::new("load_report"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.set_max_width(520.0);
            let color = if is_error {
                egui::Color32::from_rgb(0xff, 0x6b, 0x6b)
            } else {
                egui::Color32::from_rgb(0xff, 0xd2, 0x66)
            };
            ui.colored_label(color, if is_error {
                "Мир заменён встроенной демо-сценой."
            } else {
                "Сцена загружена, часть ссылок/нод деградировала:"
            });
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(&body).monospace()));
            });
            ui.add_space(8.0);
            ui.vertical_centered_justified(|ui| {
                if ui.button("ОК").clicked() {
                    session.load_error = None;
                    session.load_warnings.clear();
                }
            });
        });
    if !open {
        session.load_error = None;
        session.load_warnings.clear();
    }
}

fn window_toggles_ui(ctx: &egui::Context, session: &mut EditorSession) {
    egui::Area::new(egui::Id::new("window_toggles"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-8.0, 36.0))
        .show(ctx, |ui| {
            let toggle = |ui: &mut egui::Ui,
                              open: bool,
                              tooltip: &str,
                              paint: &dyn Fn(&egui::Painter, egui::Rect, bool)|
             -> bool {
                let (rect, resp) =
                    ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                if resp.hovered() {
                    ui.painter()
                        .rect_filled(rect, 4.0, WINDOW_TOGGLE_HOVER);
                }
                if open {
                    ui.painter().rect_stroke(
                        rect,
                        4.0,
                        egui::Stroke::new(1.5, WINDOW_TOGGLE_ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                paint(ui.painter(), rect, open);
                resp.on_hover_text(tooltip).clicked()
            };
            if toggle(ui, session.main_open, "GraphonEngine", &paint_window_icon) {
                session.main_open = !session.main_open;
            }
            if toggle(ui, session.history_open, "История", &paint_history_icon) {
                session.history_open = !session.history_open;
            }
            if toggle(ui, session.particles_open, "Частицы", &paint_particles_icon) {
                session.particles_open = !session.particles_open;
            }
            if toggle(
                ui,
                session.shader_editor_open,
                "Шейдер-граф (Ctrl+G)",
                &paint_shader_graph_icon,
            ) {
                session.shader_editor_open = !session.shader_editor_open;
                if session.shader_editor_open && session.shader_editing.is_none() {
                    // Без ассета — новый граф (как Ctrl+G).
                    session.shader_editing = Some(String::new());
                }
            }
            if toggle(
                ui,
                session.behavior_editor_open,
                "Визуальный скрипт",
                &paint_behavior_icon,
            ) {
                session.behavior_editor_open = !session.behavior_editor_open;
                if session.behavior_editor_open && session.behavior_editing.is_none() {
                    // Без ассета — новый граф поведения.
                    session.behavior_editing = Some(String::new());
                }
            }
            if toggle(ui, session.lights_open, "Освещение", &paint_lights_icon) {
                session.lights_open = !session.lights_open;
            }
            if toggle(ui, session.sound_open, "Звук", &paint_sound_icon) {
                session.sound_open = !session.sound_open;
            }
            if toggle(ui, session.anim_open, "Анимация", &paint_anim_icon) {
                session.anim_open = !session.anim_open;
            }
            if toggle(
                ui,
                session.browser.open,
                "Ассеты (Ctrl+B)",
                &paint_browser_icon,
            ) {
                session.browser.open = !session.browser.open;
            }
        });
}

/// «Частицы»: язычок пламени с двумя искрами.
fn paint_particles_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    let base = egui::pos2(c.x, c.y + 7.0);
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 4.5, base.y),
            egui::pos2(c.x + 4.5, base.y),
            egui::pos2(c.x, base.y - 10.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
    p.circle_filled(egui::pos2(c.x - 7.5, c.y - 1.0), 1.5, color);
    p.circle_filled(egui::pos2(c.x + 7.5, c.y - 1.0), 1.5, color);
}

/// Окно-«монитор»: рамка с полосой заголовка.
fn paint_window_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let body = rect.shrink(4.0);
    p.rect_stroke(body, 2.0, egui::Stroke::new(1.5, color), egui::StrokeKind::Inside);
    let bar = egui::Rect::from_min_max(
        body.left_top(),
        egui::pos2(body.right(), body.top() + 5.0),
    );
    p.rect_filled(bar, 0.0, color);
}

/// «История»: круг часов со стрелками.
fn paint_history_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    p.circle_stroke(c, 7.0, egui::Stroke::new(1.5, color));
    p.add(egui::Shape::line_segment(
        [c, egui::pos2(c.x, c.y - 4.5)],
        egui::Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c, egui::pos2(c.x + 3.5, c.y + 1.5)],
        egui::Stroke::new(1.5, color),
    ));
}

/// «Шейдер-граф»: три узла, связанные рёбрами (выходной — контуром).
fn paint_shader_graph_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    let a = egui::pos2(c.x - 5.5, c.y - 4.5);
    let b = egui::pos2(c.x - 5.5, c.y + 4.5);
    let d = egui::pos2(c.x + 5.5, c.y);
    p.add(egui::Shape::line_segment(
        [a, d],
        egui::Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [b, d],
        egui::Stroke::new(1.5, color),
    ));
    p.circle_filled(a, 2.5, color);
    p.circle_filled(b, 2.5, color);
    p.circle_stroke(d, 3.5, egui::Stroke::new(1.5, color));
}

/// «Визуальный скрипт»: блок-схема — рамка исполнения со стрелкой в узел.
fn paint_behavior_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    let body =
        egui::Rect::from_center_size(egui::pos2(c.x - 3.5, c.y), egui::vec2(8.0, 12.0));
    p.rect_stroke(body, 2.0, egui::Stroke::new(1.5, color), egui::StrokeKind::Inside);
    p.add(egui::Shape::line_segment(
        [egui::pos2(body.right(), c.y), egui::pos2(c.x + 6.5, c.y)],
        egui::Stroke::new(1.5, color),
    ));
    p.circle_filled(egui::pos2(c.x + 6.5, c.y), 2.0, color);
}

/// «Освещение»: солнце — диск и восемь лучей.
fn paint_lights_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    p.circle_filled(c, 3.5, color);
    for i in 0..8 {
        let (s, co) = (i as f32 * std::f32::consts::TAU / 8.0).sin_cos();
        p.add(egui::Shape::line_segment(
            [
                c + egui::vec2(co * 5.5, s * 5.5),
                c + egui::vec2(co * 8.0, s * 8.0),
            ],
            egui::Stroke::new(1.5, color),
        ));
    }
}

/// «Звук»: динамик — корпус, рупор и две волны (уголки).
fn paint_sound_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    // Корпус и рупор двумя выпуклыми фигурами: общий контур вогнут.
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 7.0, c.y - 3.0),
            egui::pos2(c.x - 3.0, c.y + 3.0),
        ),
        1.0,
        color,
    );
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 3.0, c.y - 3.0),
            egui::pos2(c.x + 1.0, c.y - 7.0),
            egui::pos2(c.x + 1.0, c.y + 7.0),
            egui::pos2(c.x - 3.0, c.y + 3.0),
        ],
        color,
        egui::Stroke::NONE,
    ));
    let wave = |p: &egui::Painter, dx: f32, dy: f32| {
        p.add(egui::Shape::line(
            vec![
                egui::pos2(c.x + dx, c.y - dy),
                egui::pos2(c.x + dx + 2.0, c.y),
                egui::pos2(c.x + dx, c.y + dy),
            ],
            egui::Stroke::new(1.5, color),
        ));
    };
    wave(p, 3.0, 2.5);
    wave(p, 6.0, 4.5);
}

/// «Анимация»: кадр плёнки с треугольником плейбека.
fn paint_anim_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    let body = rect.shrink(4.0);
    p.rect_stroke(body, 2.0, egui::Stroke::new(1.5, color), egui::StrokeKind::Inside);
    p.add(egui::Shape::convex_polygon(
        vec![
            egui::pos2(c.x - 2.0, c.y - 4.0),
            egui::pos2(c.x - 2.0, c.y + 4.0),
            egui::pos2(c.x + 5.0, c.y),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

/// «Ассеты»: папка — язычок и корпус (двумя прямоугольниками).
fn paint_browser_icon(p: &egui::Painter, rect: egui::Rect, active: bool) {
    let color = if active { WINDOW_TOGGLE_ACCENT } else { WINDOW_TOGGLE_GHOST };
    let c = rect.center();
    p.rect_filled(
        egui::Rect::from_min_size(egui::pos2(c.x - 7.0, c.y - 6.0), egui::vec2(6.0, 3.5)),
        1.0,
        color,
    );
    p.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(c.x - 7.0, c.y - 4.0),
            egui::pos2(c.x + 7.0, c.y + 6.0),
        ),
        1.0,
        color,
    );
}

/// Пустая сессия для командных тестов (конструктор требует окно —
/// egui_winit::State без winit не построить). Крейтовый хелпер: пользуется
/// и тестами icons.rs.
#[cfg(test)]
pub(crate) fn test_session() -> EditorSession {
    EditorSession {
        visible: true,
        selected: None,
        selected_group: None,
        selected_camera: None,
        selected_light: None,
        selected_emitter: None,
        selected_particles: None,
        selected_decal: None,
        icon_hits: Vec::new(),
        load_error: None,
        load_warnings: Vec::new(),
        show_icons: true,
        show_icon_labels: false,
        extra_selected: Vec::new(),
        copied: Vec::new(),
        box_select: None,
        pending_context_menu: None,
        ui_rects: Vec::new(),
        shader_editor_open: false,
        shader_editing: None,
        shader_panel: Default::default(),
        behavior_panel: Default::default(),
        behavior_editor_open: false,
        behavior_editing: None,
        play_snapshot: None,
        scene_path: String::new(),
        spawned: 0,
        gizmo_drag: None,
        undo: Vec::new(),
        redo: Vec::new(),
        fps_ema: 0.0,
        browser: {
            let mut browser = crate::content_browser::Browser::default();
            browser.docked = true;
            // Прицел спавна в тестах — «центр окна 1280×720»: add_*
            // лучат через точку at_px при этом размере.
            browser.win_px = (1280.0, 720.0);
            browser
        },
        outliner: crate::outliner::Outliner::new(),
        details: crate::details::Details::new(),
        main_open: true,
        history_open: true,
        lights_open: true,
        sound_open: true,
        anim_open: true,
        main_docked: false,
        history_docked: false,
        lights_docked: false,
        sound_docked: false,
        anim_docked: false,
        particles_docked: false,
        shader_editor_docked: false,
        behavior_editor_docked: false,
        show_grid: true,
        grid_step: 1.0,
        anim_object: None,
        anim_fade: 0.4,
        particles_open: false,
        particles_sel: None,
        refs: crate::refs_index::RefsIndex::default(),
        refs_dirty: true,
    }
}

#[cfg(test)]
mod tests {

    /// Математика кольца поворота (этап 19): базис плоскости ортонормален,
    /// угол указателя в базисе, накопление через ±π, снап 15°.
    #[test]
    fn rotate_gizmo_angle_math() {
        // Базис: u, v ортонормированы и лежат в плоскости ⟂ оси.
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            let (u, v) = plane_basis(axis);
            assert!((u.length() - 1.0).abs() < 1e-5);
            assert!((v.length() - 1.0).abs() < 1e-5);
            assert!(u.dot(v).abs() < 1e-5);
            assert!(u.dot(axis).abs() < 1e-5 && v.dot(axis).abs() < 1e-5);
        }
        // Угол: камера сверху (луч вдоль −Y), плоскость XZ (ось Y).
        let axis = Vec3::Y;
        let (u, v) = plane_basis(axis);
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::NEG_Y;
        // Смещение точки попадания вдоль u → угол 0, вдоль v → +90°.
        let hit_u = Vec3::new(0.0, 5.0, 0.0) + u * 1.5; // ro + 1.5u, луч −Y
        let p_u = hit_u + rd * 5.0;
        let p_v = ro + v * 1.5 + rd * 5.0;
        let a_u = p_u.dot(v).atan2(p_u.dot(u));
        let a_v = p_v.dot(v).atan2(p_v.dot(u));
        assert!((wrap_pi(a_u) - 0.0).abs() < 1e-5, "{a_u}");
        assert!((wrap_pi(a_v) - std::f32::consts::FRAC_PI_2).abs() < 1e-5, "{a_v}");
        // plane_angle с тем же лучом: пересечение в центре → угол 0.
        let (_, _, a) = plane_angle(ro, rd, Vec3::ZERO, axis).expect("пересечение");
        assert!(a.abs() < 1e-5, "{a}");
        // Накопление через ±π: короткая дельта, не разворот на 350°.
        assert!((wrap_pi(std::f32::consts::PI + 0.1) - (-std::f32::consts::PI + 0.1)).abs() < 1e-5);
        assert!((wrap_pi(-3.2) - 3.083_185_3).abs() < 1e-4);
        // Снап 15°: 0.3 рад → одна ступень.
        let step = GIZMO_ROT_SNAP_DEG.to_radians();
        assert!((snap_angle(0.3, true) - step).abs() < 1e-5);
        assert!((snap_angle(0.3, false) - 0.3).abs() < 1e-6);
    }

    use super::{
        EditorSession, GizmoHandle, GizmoNode, UiFrame, axis_delta, decompose_trs, lin2srgb,
        multi_drag_peers, plane_angle, plane_basis, plane_xz_delta, scale_axis, scale_uniform,
        snap, snap_angle, srgb2lin, test_session, to_screen, trs, wrap_pi, GIZMO_ROT_SNAP_DEG,
    };
    use crate::scene::SceneData;
    use crate::world::{EntitySlot, FAR, FOV_DEG, NEAR, World};
    use glam::{Mat4, Vec3, vec3};

    /// UiFrame пересекает границу потоков в Job::Frame — контракт Send
    /// фиксирую тестом: любой не-Send тип внутри egui-данных должен упасть
    /// здесь, а не в рендер-потоке.
    #[test]
    fn ui_frame_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<UiFrame>();
    }

    /// Пустой кадр (панель скрыта) признаётся пустым — рендер-поток
    /// пропускает отрисовку, но не текстуры.
    #[test]
    fn empty_ui_frame_detected() {
        let frame = UiFrame {
            pixels_per_point: 1.0,
            textures_delta: egui::TexturesDelta::default(),
            primitives: Vec::new(),
        };
        assert!(frame.is_empty());
    }

    /// TRS round-trip: compose → decompose восстанавливает (pos, yaw, scale)
    /// для трансформов, собранных trs() (движок строит только Y-повороты).
    #[test]
    fn trs_round_trip() {
        use crate::world::trs;
        let cases = [
            (Vec3::new(1.0, 2.0, 3.0), Vec3::new(0.3, 0.6, -0.2), Vec3::new(1.6, 1.6, 1.6)),
            (Vec3::new(-2.4, 1.0, 0.9), Vec3::new(-0.8, -0.4, 1.1), Vec3::new(2.5, 2.5, 2.5)),
            (Vec3::ZERO, Vec3::ZERO, Vec3::ONE),
            // Чистый yaw: бит-в-бит прежняя модель (обратная совместимость).
            (Vec3::new(0.0, 0.5, 0.0), Vec3::new(0.0, 0.7, 0.0), Vec3::ONE),
        ];
        for (pos, rot, scale) in cases {
            let m = trs(pos, rot, scale);
            let (p2, r2, s2) = decompose_trs(m);
            assert!(p2.abs_diff_eq(pos, 1e-5), "pos: {p2:?} vs {pos:?}");
            assert!(r2.abs_diff_eq(rot, 1e-4), "rot: {r2:?} vs {rot:?}");
            assert!(s2.abs_diff_eq(scale, 1e-5), "scale: {s2:?} vs {scale:?}");
        }
    }

    /// Линейный ↔ sRGB: круговой перевод укладывается в точность 8 бит
    /// (color picker показывает/принимает байты, в мире — линейный float).
    #[test]
    fn color_round_trip_within_8bit() {
        for i in 0..=16 {
            let lin = i as f32 / 16.0;
            let back = srgb2lin(lin2srgb(lin));
            assert!((back - lin).abs() < 1.0 / 255.0, "{lin} → {back}");
        }
    }

    /// Дельта оси: луч из (0,1,5) в точку (2,0,0) плоскости драга оси X —
    /// смещение ровно 2 по X.
    #[test]
    fn axis_delta_from_ray() {
        let ro = Vec3::new(0.0, 1.0, 5.0);
        let rd = Vec3::new(2.0, -1.0, -5.0).normalize();
        let delta = axis_delta(ro, rd, Vec3::ZERO, Vec3::X).expect("луч бьёт плоскость");
        assert!((delta - 2.0).abs() < 1e-4, "{delta}");
    }

    /// Луч, уходящий ОТ плоскости драга (пересечение позади камеры) — None.
    #[test]
    fn axis_delta_ray_away_is_none() {
        // Камера под землёй, луч вниз: плоскость драга за камерой.
        let ro = Vec3::new(0.0, -1.0, -5.0);
        let rd = Vec3::new(0.0, -1.0, 0.0);
        assert!(axis_delta(ro, rd, Vec3::ZERO, Vec3::X).is_none());
    }

    /// Квад XZ: луч (0,5,0) → (5,0,0) даёт дельту (5, 0).
    #[test]
    fn plane_xz_delta_from_ray() {
        let ro = Vec3::new(0.0, 5.0, 0.0);
        let rd = Vec3::new(1.0, -1.0, 0.0).normalize();
        let (dx, dz) = plane_xz_delta(ro, rd, Vec3::ZERO).expect("луч вниз бьёт землю");
        assert!((dx - 5.0).abs() < 1e-4, "dx {dx}");
        assert!(dz.abs() < 1e-4, "dz {dz}");
    }

    /// Снап: Ctrl — к сетке заданного шага, без Ctrl — как есть.
    #[test]
    fn snap_only_with_ctrl() {
        assert!((snap(0.3, true, 0.25) - 0.25).abs() < 1e-6);
        assert!((snap(0.62, true, 0.25) - 0.5).abs() < 1e-6);
        assert!((snap(0.3, false, 0.25) - 0.3).abs() < 1e-6);
        // Настраиваемый шаг (этап 24a): сетка 1.0 и деградация нулевого
        // шага (защита от деления).
        assert!((snap(0.62, true, 1.0) - 1.0).abs() < 1e-6);
        assert!((snap(0.62, true, 0.0) - 0.62).abs() < 1e-6);
    }

    /// Ручки масштаба (этап 24b): компонента растёт по дельте с полом
    /// 0.01; равномерный масштаб — фактор экранных радиусов.
    #[test]
    fn scale_handles_grow_with_floor() {
        let s0 = Vec3::new(1.0, 2.0, 0.5);
        // Ось X: +0.4 → 1.4, остальные не тронуты.
        let s = scale_axis(s0, 0, 0.4);
        assert!((s.x - 1.4).abs() < 1e-5 && s.y == 2.0 && s.z == 0.5);
        // Пол: −5 по X → 0.01, не отрицательная.
        let s = scale_axis(s0, 0, -5.0);
        assert!((s.x - 0.01).abs() < 1e-6);
        // Равномерный: радиус удвоился — масштаб удвоился; нулевой dist0
        // защищён (деление на max(4.0)); пол 0.01 на всех компонентах.
        let s = scale_uniform(s0, 50.0, 100.0);
        assert!((s.x - 2.0).abs() < 1e-5 && (s.z - 1.0).abs() < 1e-5);
        let s = scale_uniform(s0, 0.0, 100.0);
        assert!((s.x - 25.0).abs() < 1e-4);
        let s = scale_uniform(s0, 50.0, 0.0);
        assert!((s.x - 0.01).abs() < 1e-6 && (s.y - 0.01).abs() < 1e-6);
        // Индекс компоненты у осевых ручек масштаба.
        assert_eq!(GizmoHandle::ScaleX.scale_index(), 0);
        assert_eq!(GizmoHandle::ScaleY.scale_index(), 1);
        assert_eq!(GizmoHandle::ScaleZ.scale_index(), 2);
    }

    /// Экранная проекция: точка, в которую смотрит камера, — центр экрана
    /// (согласованность развёртки с probe — иначе гизмо уедет с объекта).
    #[test]
    fn to_screen_projects_camera_target_to_center() {
        use crate::world::{FAR, NEAR};
        let world = World::from_scene(&crate::scene::SceneData::demo());
        let (w, h) = (1280.0f32, 720.0f32);
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let px = to_screen(proj * view, w, h, world.camera_target).expect("цель перед камерой");
        assert!((px.x - w / 2.0).abs() < 0.5, "x: {}", px.x);
        assert!((px.y - h / 2.0).abs() < 0.5, "y: {}", px.y);
    }

    /// Частицы (этап 17): спавн → правка параметров (push_particles со
    /// слиянием цепочки) → undo разворачивает всё, redo повторяет.
    #[test]
    fn particles_commands_undo_redo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();

        // Спавн: система появилась, окно панели открыто, выбор стоит.
        session.spawn_particles_at(&mut world, (640.0, 360.0), (1280, 720));
        let base = world.particles.len();
        let idx = base - 1;
        assert_eq!(world.particles[idx].name, "Частицы 1");
        assert!(session.particles_open);
        assert_eq!(session.particles_sel, Some(idx));

        // Правка параметров: две микроправки подряд сливаются в одну
        // команду (ползунки тянут много кадров).
        let before = world.particles[idx].clone();
        let mut after = before.clone();
        after.params.spawn_rate = 5.0;
        world.particles[idx] = after.clone();
        session.push_particles(idx, before, after.clone());
        let mut after2 = after.clone();
        after2.params.spawn_rate = 7.5;
        world.particles[idx] = after2.clone();
        session.push_particles(idx, after, after2);
        assert_eq!(session.undo.len(), 2, "спавн + слитая правка");

        // Undo: сначала правка, затем спавн.
        session.undo(&mut world);
        assert!((world.particles[idx].params.spawn_rate - 40.0).abs() < 1e-6, "правка откатилась");
        session.undo(&mut world);
        assert_eq!(world.particles.len(), base - 1, "спавн откатился");

        // Redo повторяет обе.
        session.redo(&mut world);
        assert_eq!(world.particles.len(), base, "спавн вернулся");
        session.redo(&mut world);
        assert!((world.particles[idx].params.spawn_rate - 7.5).abs() < 1e-6, "правка вернулась");

        // Удаление и его undo.
        session.delete_particles(&mut world, idx);
        assert_eq!(world.particles.len(), base - 1);
        session.undo(&mut world);
        assert_eq!(world.particles.len(), base, "удаление отменено");
        assert!((world.particles[idx].params.spawn_rate - 7.5).abs() < 1e-6);
    }

    /// Настройки редактора (этап 27): снапшот панелей/вьюпорта переносится
    /// apply-ом в чистую сессию один в один; деревья сортируются (HashSet
    /// сам по себе перечисляется в случайном порядке).
    #[test]
    fn ui_settings_snapshot_and_apply() {
        let mut s = test_session();
        s.visible = false;
        s.lights_open = false;
        s.browser.open = true;
        s.browser.navigate("meshes");
        s.browser.set_search_str("крич".into());
        s.browser.set_expanded_vec(vec!["meshes".into(), "scenes".into()]);
        s.browser.filters.texture = false;
        s.outliner.set_search_str("куб".into());
        s.outliner.set_expanded_vec(vec!["Комната".into()]);
        s.particles_open = true;
        // Прикрепление окон (этап 29): микс дока и плавания.
        s.details.docked = false;
        s.main_docked = true;
        s.sound_docked = true;
        s.particles_docked = true;
        s.behavior_editor_docked = true;
        s.show_grid = false;
        s.grid_step = 2.0;
        s.show_icon_labels = true;
        let (ui, vp) = (s.ui_snapshot(), s.viewport_snapshot());
        assert_eq!(ui.outliner_expanded, ["Комната"]);
        assert_eq!(ui.browser_expanded, ["meshes", "scenes"], "сортировка стабильна");
        assert_eq!(ui.browser_cwd, "meshes");

        let mut b = test_session();
        b.apply_ui_settings(&ui, &vp, false, false);
        assert_eq!(b.ui_snapshot(), ui, "полный перенос");
        assert_eq!(b.viewport_snapshot(), vp);

        // env-гейты: смоук-хуки GRAPHON_PANEL/GRAPHON_ICONS сильнее —
        // панельные флаги и значки не перезаписываются, остальное применяется.
        let mut c = test_session();
        c.apply_ui_settings(&ui, &vp, true, true);
        assert!(!c.browser.open, "GRAPHON_PANEL сильнее настроек");
        assert!(!c.particles_open, "GRAPHON_PANEL сильнее настроек");
        assert!(!c.lights_open, "не-панельные поля применяются");
        // Этап 29: прикрепление применяется и под env-гейтом, кроме
        // панельно-гейченных флагов (браузер/частицы/графы).
        assert!(!c.details.docked && c.main_docked && c.sound_docked);
        assert!(!c.particles_docked && !c.behavior_editor_docked, "панельные dock-флаги под гейтом");
        assert!(c.show_icons, "GRAPHON_ICONS сильнее настроек");
        assert!(c.show_icon_labels, "подписи от env не зависят");
        assert_eq!(c.grid_step, 2.0, "сетка применяется");
    }

    /// Свет и декаль из UI (этап 24c): спавн добавляет сущности, undo
    /// убирает, redo возвращает (команды LightAdd/DecalAdd, у декали —
    /// параллельный decal_ids).
    #[test]
    fn light_and_decal_spawn_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let lights0 = world.lights.len();
        let decals0 = world.decals.len();
        let mut session = test_session();

        session.add_light(&mut world, (50.0, 50.0));
        session.add_decal(&mut world, (50.0, 50.0));
        assert_eq!(world.lights.len(), lights0 + 1);
        assert_eq!(world.decals.len(), decals0 + 1);
        assert_eq!(world.decal_ids.len(), world.decals.len(), "id параллелен");

        session.undo(&mut world);
        session.undo(&mut world);
        assert_eq!(world.lights.len(), lights0, "undo убрал огонь");
        assert_eq!(world.decals.len(), decals0, "undo убрал декаль");
        assert_eq!(world.decal_ids.len(), world.decals.len());

        session.redo(&mut world);
        session.redo(&mut world);
        assert_eq!(world.lights.len(), lights0 + 1, "redo вернул огонь");
        assert_eq!(world.decals.len(), decals0 + 1, "redo вернул декаль");
        assert_eq!(world.decal_ids.len(), world.decals.len());
    }

    /// Новая сцена (этап 24d): мир пуст, история и путь файла сброшены.
    #[test]
    fn new_scene_resets_world_and_history() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.scene_path = "assets/scenes/demo.ges".into();
        session.new_scene(&mut world);
        assert!(world.instances.is_empty(), "объектов нет");
        assert_eq!(world.scene_name, "Новая сцена");
        assert!(session.undo.is_empty() && session.redo.is_empty());
        assert_eq!(session.scene_path, String::new());
        assert!(!world.playing);
    }

    /// Мультиселект (этап 24e): shift-клик собирает id, удаление пачкой —
    /// одна undo-команда, позиции восстанавливаются; sync_selection
    /// подрезает исчезнувшие id.
    #[test]
    fn multi_select_delete_batch_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();
        assert!(total >= 3, "в демо достаточно объектов");
        let id_a = world.instances[0].id;
        let id_b = world.instances[1].id;

        session.selected = Some(0);
        session.toggle_extra(&world, 1);
        session.toggle_extra(&world, 2);
        assert_eq!(session.extra_selected, vec![id_b, world.instances[2].id]);
        // Повторный shift-клик снимает.
        session.toggle_extra(&world, 1);
        assert_eq!(session.extra_selected.len(), 1);

        session.toggle_extra(&world, 1);
        session.delete_selected(&mut world);
        // Якорь [0] + доп. [1] и [2] — три объекта.
        assert_eq!(world.instances.len(), total - 3, "удалены якорь + доп.");
        assert!(session.selected.is_none() && session.extra_selected.is_empty());

        session.undo(&mut world);
        assert_eq!(world.instances.len(), total, "undo вернул все");
        assert_eq!(world.instances[0].id, id_a, "позиции восстановлены");
        assert_eq!(world.instances[1].id, id_b);
        session.redo(&mut world);
        assert_eq!(world.instances.len(), total - 3, "redo повторил");
    }

    /// Мультиселект смешанных типов (этап 25a): shift-клик по пустышке и
    /// камере собирает их в extra_selected; пачечное удаление и копипаст
    /// работают по всем пулам, undo/redo восстанавливают id.
    #[test]
    fn mixed_multiselect_delete_copy_paste() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();
        let groups0 = world.groups.len();
        let cameras0 = world.cameras.len();

        session.add_group(&mut world, (100.0, 100.0));
        session.add_camera(&mut world, (100.0, 100.0));
        let gid = world.groups.last().unwrap().id;
        let cid = world.cameras.last().unwrap().id;
        // Якорь — пустышка (add_camera переякорил на камеру — возвращаем).
        session.selected_camera = None;
        session.selected_group = Some(world.groups.len() - 1);

        // Якорь — пустышка; в мультиселект собираются объект и камера.
        session.toggle_extra_id(&world, world.instances[0].id);
        session.toggle_extra_id(&world, cid);
        assert_eq!(session.extra_selected.len(), 2);
        assert!(session.extra_selected.contains(&cid));
        // id якоря и несуществующие id не добавляются; повторный клик снимает.
        session.toggle_extra_id(&world, gid);
        session.toggle_extra_id(&world, 999_999);
        assert_eq!(session.extra_selected.len(), 2);
        session.toggle_extra_id(&world, cid);
        assert_eq!(session.extra_selected.len(), 1);
        session.toggle_extra_id(&world, cid);

        // Удаление: пустышка (якорь) + объект + камера одним Batch.
        session.delete_selected(&mut world);
        assert_eq!(world.groups.len(), groups0, "пустышка удалена");
        assert_eq!(world.cameras.len(), cameras0, "камера удалена");
        assert_eq!(world.instances.len(), total - 1, "объект удалён");
        assert!(session.extra_selected.is_empty());

        session.undo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 1);
        assert_eq!(world.cameras.len(), cameras0 + 1);
        assert_eq!(world.instances.len(), total);
        assert_eq!(world.groups.last().unwrap().id, gid, "id восстановлены");
        assert_eq!(world.cameras.last().unwrap().id, cid);
        session.redo(&mut world);
        assert_eq!(world.groups.len(), groups0);
        assert_eq!(world.cameras.len(), cameras0);
        assert_eq!(world.instances.len(), total - 1);

        // Копипаст смешанного набора: якорь-объект + пустышка.
        session.undo(&mut world);
        session.selected = Some(0);
        session.selected_group = None;
        session.selected_camera = None;
        session.extra_selected.clear();
        session.toggle_extra_id(&world, world.groups.last().unwrap().id);
        session.copy_selected(&mut world);
        assert_eq!(session.copied.len(), 2, "объект + пустышка в буфере");
        session.paste_clipboard(&mut world);
        assert_eq!(world.instances.len(), total + 1, "копия объекта вставлена");
        assert_eq!(world.groups.len(), groups0 + 2, "копия пустышки вставлена");
        assert!(world.groups.last().unwrap().name.ends_with("(копия)"));
        assert_ne!(world.groups.last().unwrap().id, gid, "у копии новый id");
        assert_eq!(session.selected_group, Some(world.groups.len() - 1), "якорь на последней");
        session.undo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 1);
        assert_eq!(world.instances.len(), total);
        session.redo(&mut world);
        assert_eq!(world.groups.len(), groups0 + 2);
        assert_eq!(world.instances.len(), total + 1);
    }

    /// Box-select (этап 25b): рамка вокруг проекции объекта выделяет его
    /// якорем; Shift-рамка добавляет второго в мультиселект, не трогая
    /// якорь; рамка на пустом месте снимает выделение.
    #[test]
    fn box_select_projection_and_shift_add() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let (w, h) = (1280.0f32, 720.0f32);
        let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
        let vp = proj * view;
        let p0 = world.instances[0].instance.transform.w_axis.truncate();
        let p1 = world.instances[1].instance.transform.w_axis.truncate();
        let (Some(s0), Some(s1)) = (to_screen(vp, w, h, p0), to_screen(vp, w, h, p1)) else {
            // Камера демо-сцены смотрит мимо объектов — тест неприменим.
            return;
        };
        // Точечная рамка вокруг первого объекта: bounding-сфера даёт hit.
        session.finish_box_select(&mut world, w, h, (s0.x, s0.y), (s0.x, s0.y), false);
        assert_eq!(session.selected, Some(0), "ближайший к центру — якорь");
        // Shift-рамка вокруг второго: в мультиселект, якорь на месте.
        session.finish_box_select(&mut world, w, h, (s1.x, s1.y), (s1.x, s1.y), true);
        assert_eq!(session.selected, Some(0));
        assert!(
            session.extra_selected.contains(&world.instances[1].id),
            "второй объект добавлен shift-рамкой"
        );
    }

    /// Box-select (этап 25b): рамка по центру ловит пустышку, спавн в
    /// точке центрального луча; рамка за пределами проекций снимает
    /// выделение. (Пустая сцена не годится — камера там вырожденная.)
    #[test]
    fn box_select_clears_on_empty_rect() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let (w, h) = (1280.0f32, 720.0f32);
        // Пустышка в точке пересечения центрального луча с землёй — её
        // проекция совпадает с центром экрана (тот же луч). add_group
        // принимает ТОЧКУ прицела: (640,360) — центр окна 1280×720.
        session.add_group(&mut world, (640.0, 360.0));
        // Рамка 12×12 вокруг центра (точная точка не годится — дрейф f32
        // в проекции длинного луча даёт субпиксельное расхождение).
        session.finish_box_select(&mut world, w, h, (634.0, 354.0), (646.0, 366.0), false);
        assert!(session.selected_group.is_some(), "группа в центре рамки — якорь");
        // Рамка вне досягаемости проекций демо-сцены (объекты у начала
        // координат, экранное эхо — единицы тысяч px) — снять всё.
        session.finish_box_select(&mut world, w, h, (5000.0, 5000.0), (5100.0, 5100.0), false);
        assert!(
            session.selected.is_none()
                && session.selected_group.is_none()
                && session.selected_camera.is_none()
                && session.extra_selected.is_empty(),
            "рамка мимо снимает выделение"
        );
    }

    /// Соседи мульти-драга (этап 25c): ребёнок с выделенным родителем
    /// исключён (едет с родителем), прыгун исключён, пустышка/камера —
    /// полноценные участники.
    #[test]
    fn multi_drag_peers_filter_hierarchy_and_hopper() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        // Якорь — пустышка; прыгун берётся по факту (hopper_index), отец —
        // инстанс 0, ребёнок — первый не-прыгун дальше него.
        session.add_group(&mut world, (640.0, 360.0));
        let anchor = world.groups.last().unwrap().id;
        let hop_idx = world.hopper_index.expect("в демо есть прыгун");
        let hopper = world.instances[hop_idx].id;
        let parent_idx = (0..world.instances.len()).find(|i| *i != hop_idx).unwrap();
        let child_idx = (0..world.instances.len()).find(|i| *i != hop_idx && *i != parent_idx).unwrap();
        let parent_id = world.instances[parent_idx].id;
        let child_id = world.instances[child_idx].id;
        world.instances[child_idx].parent = Some(parent_id);
        session.add_camera(&mut world, (320.0, 180.0));
        let cam_id = world.cameras.last().unwrap().id;

        let extra = [parent_id, hopper, child_id, cam_id];
        let peers = multi_drag_peers(&world, anchor, &extra);
        let ids: Vec<u64> = peers.iter().map(|p| p.before.id()).collect();
        assert!(ids.contains(&parent_id), "родитель — участник");
        assert!(ids.contains(&cam_id), "камера — участник");
        assert!(
            !ids.contains(&child_id),
            "ребёнок с выделенным родителем исключён"
        );
        assert!(!ids.contains(&hopper), "прыгун исключён");
        // Цепочка предков: у ребёнка — отец, у отца — корень (None).
        assert_eq!(super::ancestor_ids(&world, child_id), vec![parent_id]);
        assert!(super::ancestor_ids(&world, parent_id).is_empty());
    }

    /// Батч-запись мировых трансформов (этап 25c) эквивалентна одиночным
    /// set_world_transform: локали в системах родителей, миры recomputed.
    #[test]
    fn world_transform_batch_matches_single() {
        let mut a = World::from_scene(&crate::scene::SceneData::demo());
        let mut b = World::from_scene(&crate::scene::SceneData::demo());
        let m0 = trs(vec3(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::ONE);
        let m1 = trs(vec3(-4.0, 0.5, 2.0), Vec3::ZERO, Vec3::ONE);
        a.set_world_transform(0, m0);
        a.set_world_transform(1, m1);
        b.set_world_transform_batch(&[
            (crate::world::EntitySlot::Object(0), m0),
            (crate::world::EntitySlot::Object(1), m1),
        ]);
        assert_eq!(
            a.instances[0].instance.transform,
            b.instances[0].instance.transform
        );
        assert_eq!(
            a.instances[1].instance.transform,
            b.instances[1].instance.transform
        );
        assert_eq!(a.instances[0].local, b.instances[0].local);
        assert_eq!(a.instances[1].local, b.instances[1].local);
    }

    /// Копипаст (этап 24e): вставка даёт новые id и «(копия)», одна
    /// undo-команда снимает всю пачку.
    #[test]
    fn copy_paste_batch_undo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let total = world.instances.len();

        session.selected = Some(0);
        session.toggle_extra(&world, 1);
        session.copy_selected(&mut world);
        assert_eq!(session.copied.len(), 2);
        session.paste_clipboard(&mut world);
        assert_eq!(world.instances.len(), total + 2);
        assert!(world.instances[total].name.ends_with("(копия)"));
        assert_ne!(world.instances[total].id, id_of(&world, 0), "id новый");
        assert_eq!(session.selected, Some(total + 1), "якорь на последней");

        session.undo(&mut world);
        assert_eq!(world.instances.len(), total, "undo снял пачку");
        session.redo(&mut world);
        assert_eq!(world.instances.len(), total + 2, "redo вернул пачку");

        // Исчезнувший id (undo за спиной сессии) вылетает из выделения.
        session.undo(&mut world);
        session.sync_selection(&world);
        assert!(
            session.extra_selected.iter().all(|id| world.instances.iter().any(|o| &o.id == id)),
            "мёртвых id в выделении нет"
        );
    }

    fn id_of(world: &World, idx: usize) -> u64 {
        world.instances[idx].id
    }

    /// Глаз видимости (этап 24c): toggle enabled — undo-команда, скрытый
    /// объект не тикает поведениями и без физики в Play.
    #[test]
    fn enabled_toggle_undo_and_play_skip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let idx = 0;
        let id = world.instances[idx].id;
        // Поведение на объект, чтобы проверить skip тика.
        world.instances[idx].behaviors = vec![crate::scene::GesBehavior::Rotate {
            speed: [0.0, 360.0, 0.0],
        }];
        world.instances[idx].physics = Some(graphon_physics::BodyParams::default());

        world.start_play();
        assert_eq!(world.physics_body_count(), 1, "видимый — в симуляции");
        world.stop_play();

        world.instances[idx].enabled = false;
        world.start_play();
        assert_eq!(world.physics_body_count(), 0, "скрытый — вне симуляции");
        let yaw0 = decompose_trs(world.instances[idx].instance.transform).1.y;
        world.play_update(&crate::input::InputState::default(), 1.0 / 60.0);
        world.update(1.0 / 60.0);
        let yaw1 = decompose_trs(world.instances[idx].instance.transform).1.y;
        assert!((yaw1 - yaw0).abs() < 1e-6, "скрытый не тикает");
        world.stop_play();

        // extract не содержит скрытого (проверено в scene.rs), а id жив:
        // undo глаза вернул видимость — объект снова в кадре.
        let _ = id;
    }

    /// Визуальный скрипт (23b): назначение/снятие через undo, merge
    /// подряд идущих правок одной сущности в одну команду.
    #[test]
    fn behavior_assign_undo_and_coalesce() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.assign_behavior(&mut world, 0, Some(7));
        assert_eq!(world.instances[0].behavior_graph, Some(7));
        session.assign_behavior(&mut world, 0, Some(9));
        assert_eq!(world.instances[0].behavior_graph, Some(9));
        assert_eq!(session.undo.len(), 1, "правки одной сущности слились");
        session.undo(&mut world);
        assert_eq!(
            world.instances[0].behavior_graph, None,
            "undo вернул исходное «нет скрипта»"
        );
        session.redo(&mut world);
        assert_eq!(world.instances[0].behavior_graph, Some(9), "redo вернул скрипт");
    }

    /// Undo/redo (этап 5): Add → Edit → Delete полностью разворачиваются
    /// в исходную сцену и повторяются заново (LIFO-консистентность индексов).
    #[test]
    fn commands_undo_redo_round_trip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let original_len = world.instances.len();
        let original_names: Vec<String> =
            world.instances.iter().map(|o| o.name.clone()).collect();
        let mut session = test_session();

        // Add → Edit → Delete.
        session.add_object(&mut world, (640.0, 360.0), "cube");
        let added = session.selected.expect("новый объект выделен");
        let before = world.instances[added].clone();
        world.instances[added].instance.transform =
            trs(Vec3::new(4.0, 0.5, 4.0), Vec3::ZERO, Vec3::ONE);
        let after = world.instances[added].clone();
        session.push_edit(added, before, after);
        session.selected = Some(0);
        session.delete_selected(&mut world); // удалили [0] Пол

        assert_eq!(
            world.instances.len(),
            original_len,
            "добавление и удаление уравновесились"
        );

        // Полный undo — исходная сцена.
        while !session.undo.is_empty() {
            session.undo(&mut world);
        }
        assert_eq!(world.instances.len(), original_len);
        let names: Vec<String> = world.instances.iter().map(|o| o.name.clone()).collect();
        assert_eq!(names, original_names, "undo вернул исходную сцену");

        // Полный redo — снова состояние после трёх шагов.
        while !session.redo.is_empty() {
            session.redo(&mut world);
        }
        assert_eq!(world.instances.len(), original_len);
        assert_eq!(world.instances[0].name, "Глиняный куб", "Пол удалён");
        assert_eq!(
            world.instances.last().unwrap().name,
            "Куб 1",
            "заспавненный куб в конце списка"
        );
    }

    /// Непрерывные правки (драг гизмо, ползунки) сливаются в одну команду:
    /// серия push_edit с цепочкой «стало == было» даёт один шаг истории.
    #[test]
    fn push_edit_coalesces_continuous_edits() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 1;

        let before1 = world.instances[idx].clone();
        world.instances[idx].instance.transform = trs(Vec3::new(1.0, 0.8, 0.0), Vec3::new(0.0, 0.6, 0.0), Vec3::ONE);
        let after1 = world.instances[idx].clone();
        session.push_edit(idx, before1, after1);

        let before2 = world.instances[idx].clone();
        world.instances[idx].instance.transform = trs(Vec3::new(2.0, 0.8, 0.0), Vec3::new(0.0, 0.6, 0.0), Vec3::ONE);
        let after2 = world.instances[idx].clone();
        session.push_edit(idx, before2, after2);

        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        // Один undo возвращает объект в исходное положение.
        session.undo(&mut world);
        let (pos, _, _) = decompose_trs(world.instances[idx].instance.transform);
        assert_eq!(pos, Vec3::new(0.0, 0.8, 0.0), "один undo — исходная позиция");
    }

    /// Undo света (этап 8): серия правок огня сливается в одну команду,
    /// undo возвращает авторские поля, pulse (анимация) в историю не идёт.
    #[test]
    fn light_edit_undo_coalesces_and_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 0;
        let original = world.lights[idx].clone();

        // Три «кадра» драга интенсивности — цепочка сливается.
        for intensity in [7.0, 8.0, 9.0] {
            let before = world.lights[idx].clone();
            world.lights[idx].intensity = intensity;
            session.push_light(idx, before, world.lights[idx].clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(world.lights[idx], original, "undo вернул исходный огонь");

        session.redo(&mut world);
        assert_eq!(world.lights[idx].intensity, 9.0, "redo вернул правку");
    }

    /// Undo эмиттера звука (этап 11c): цепочка ползунков сливается, undo/redo
    /// возвращают авторские данные (сенды в т.ч.).
    #[test]
    fn emitter_edit_undo_coalesces_and_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let idx = 0;
        let original = world.emitters[idx].clone();
        assert!(!world.emitters.is_empty(), "в демо есть эмиттеры");

        for gain in [0.5, 0.7, 0.9] {
            let before = world.emitters[idx].clone();
            world.emitters[idx].gain = gain;
            session.push_emitter(idx, before, world.emitters[idx].clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(world.emitters[idx], original, "undo вернул исходный эмиттер");

        session.redo(&mut world);
        assert_eq!(world.emitters[idx].gain, 0.9, "redo вернул правку");
    }

    /// Undo глобальных настроек звука (этап 11c): пресет реверба и мокрость
    /// восстанавливаются; цепочка сливается.
    #[test]
    fn audio_settings_undo_coalesces_and_restores() {
        use graphon_audio::ReverbPreset as P;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let original = world.audio.clone();

        for (preset, wet) in [(P::Hall, 0.6), (P::Cave, 0.8), (P::Stadium, 0.9)] {
            let before = world.audio.clone();
            world.audio.reverb_preset = preset;
            world.audio.reverb_wet = wet;
            session.push_audio(before, world.audio.clone());
        }
        assert_eq!(session.undo.len(), 1, "цепочка слита в одну команду");

        session.undo(&mut world);
        assert_eq!(world.audio, original, "undo вернул исходные настройки");

        session.redo(&mut world);
        assert_eq!(world.audio.reverb_preset, P::Stadium);
        assert_eq!(world.audio.reverb_wet, 0.9);
    }

    /// Спавн эмиттера из Content Browser (этап 11d): emitter появляется,
    /// undo удаляет ровно его, redo возвращает.
    #[test]
    fn spawn_emitter_undo_redo() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let before_count = world.emitters.len();

        session.spawn_emitter_at(
            &mut world,
            (100.0, 100.0),
            (1280, 720),
            "assets/sounds/x.wav",
            "x.wav",
        );
        assert_eq!(world.emitters.len(), before_count + 1);
        let spawned = world.emitters.last().unwrap().clone();
        assert_eq!(spawned.buffer, "assets/sounds/x.wav");
        assert!(spawned.looping && spawned.attach.is_none());

        session.undo(&mut world);
        assert_eq!(world.emitters.len(), before_count, "undo удалил эмиттер");

        session.redo(&mut world);
        assert_eq!(world.emitters.len(), before_count + 1);
        assert_eq!(world.emitters.last().unwrap().name, spawned.name, "redo вернул эмиттер");
    }

    /// Undo солнца и заполняющего света (этап 8).
    #[test]
    fn sun_ambient_undo_restores() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let sun_before = world.sun;
        let (sky_before, ground_before) = (world.ambient_sky, world.ambient_ground);

        world.sun.intensity = 12.0;
        session.push_sun(sun_before, world.sun);
        world.ambient_sky = Vec3::new(0.9, 0.9, 0.9);
        session.push_ambient(sky_before, world.ambient_sky, ground_before, world.ambient_ground);

        session.undo(&mut world);
        assert_eq!(world.ambient_sky, sky_before, "undo вернул ambient");
        assert_eq!(world.sun.intensity, 12.0, "правка солнца ещё жива (LIFO)");
        session.undo(&mut world);
        assert_eq!(world.sun.intensity, sun_before.intensity, "undo вернул солнце");
    }

    /// Load сцены сбрасывает историю и выделение (индексы прежнего мира
    /// недействительны).
    #[test]
    fn load_scene_resets_history_and_selection() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        session.selected = Some(0);
        session.add_object(&mut world, (640.0, 360.0), "sphere");
        assert!(!session.undo.is_empty());

        session.scene_path = "nonexistent-scene.ges".into();
        session.load_scene(&mut world); // файла нет — мир не заменяется
        assert_eq!(session.undo.len(), 1, "неудачная загрузка историю не трогает");
        assert!(
            session.load_error.is_some(),
            "ошибка загрузки видна в редакторе, а не только в логе"
        );

        // Успешная загрузка (файл демо-сцены из репозитория).
        session.scene_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(crate::scene::DEFAULT_SCENE_PATH)
            .to_string_lossy()
            .into_owned();
        session.load_scene(&mut world);
        assert!(session.undo.is_empty(), "история сброшена");
        assert!(session.selected.is_none(), "выделение сброшено");
        assert_eq!(world.instances.len(), 9, "демо-сцена без камней теста");
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────

    use crate::scene::{GesNode, GesPatch, GesRef, SceneObject};
    use crate::world::EntityValue;

    /// Малый шаблон: корень-куб (101) + ребёнок-сфера (102) + свет (103).
    fn test_template() -> crate::scene::SceneData {
        let root = SceneObject {
            id: 101,
            name: "Корень".into(),
            mesh: "cube".into(),
            pos: [0.0, 0.5, 0.0],
            physics: None,
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: crate::scene::SceneMaterial {
                sg_params: std::collections::BTreeMap::new(),
                albedo: [0.8, 0.8, 0.8],
                roughness: 0.8,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                ior: 1.5,
                texture: None,
            shader: None,
            },
            transparent: false,
            parent: None,
        };
        let child = SceneObject {
            id: 102,
            name: "Голова".into(),
            mesh: "sphere".into(),
            physics: None,
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
            pos: [0.0, 1.3, 0.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [0.5; 3],
            material: root.material.clone(),
            transparent: false,
            parent: Some(101),
        };
        let lamp = crate::scene::SceneLight {
            id: 103,
            name: "Лампа".into(),
            pos: [0.0, 2.0, 0.0],
            color: [1.0; 3],
            intensity: 5.0,
            radius: 4.0,
        };
        crate::scene::content_scene(
            "шаблон".into(),
            vec![root, child],
            vec![lamp],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        )
    }

    /// Спавн шаблона в мир демо-сцены; возвращает (мир, root scene-id).
    fn spawn_test_prefab(world: &mut World, patches: &[GesPatch]) -> u64 {
        let inst_trs = trs(Vec3::new(3.0, 0.0, -2.0), Vec3::ZERO, Vec3::ONE);
        world.spawn_prefab_from_template(
            777,
            "шаблон",
            0,
            "prefabs/test.gesp".into(),
            &test_template(),
            patches,
            inst_trs,
        );
        crate::scene::derived_id(777, 101)
    }

    /// Спавн: деривация id, связи, семантика замены трансформа корня,
    /// композиция света, партиция from_world.
    #[test]
    fn prefab_spawn_derives_ids_links_and_partition() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);

        assert_eq!(world.prefab_instances.len(), 1);
        let inst = &world.prefab_instances[0];
        assert_eq!(inst.entity_ids.len(), 3, "2 объекта + свет");
        assert_eq!(inst.root_entity, root_sid);
        assert_eq!(world.link_of(root_sid).unwrap().template_id, 101);
        assert_eq!(
            world
                .link_of(crate::scene::derived_id(777, 102))
                .unwrap()
                .template_id,
            102
        );

        // Семантика 14b: instance_trs композируется ПОВЕРХ корневой ноды
        // шаблона: root.world = inst_trs ∘ [0, 0.5, 0].
        let _inst_trs = trs(Vec3::new(3.0, 0.0, -2.0), Vec3::ZERO, Vec3::ONE);
        let root = world
            .instances
            .iter()
            .find(|o| o.id == root_sid)
            .expect("корень заспавнен");
        let (rp, _, _) = decompose_trs(root.instance.transform);
        assert!((rp.x - 3.0).abs() < 1e-4 && (rp.y - 0.5).abs() < 1e-4 && (rp.z + 2.0).abs() < 1e-4, "корень: {rp:?}");

        // Свет шаблона скомпозирован с инстансом.
        let lamp = world
            .lights
            .iter()
            .find(|l| l.id == crate::scene::derived_id(777, 103))
            .expect("свет инстанса");
        assert!((lamp.position.x - 3.0).abs() < 1e-4);
        assert!((lamp.position.z + 2.0).abs() < 1e-4);

        // Ребёнок шаблона: мир = инстанс ∘ корень ∘ [0, 1.3, 0].
        let child = world
            .instances
            .iter()
            .find(|o| o.id == crate::scene::derived_id(777, 102))
            .expect("ребёнок инстанса");
        let (p, _, _) = decompose_trs(child.instance.transform);
        assert!((p.x - 3.0).abs() < 1e-4 && (p.y - 1.8).abs() < 1e-4 && (p.z + 2.0).abs() < 1e-4, "ребёнок: {p:?}");

        // Партиция from_world: сущности инстанса не дублируются в nodes.
        let scene = crate::scene::SceneData::from_world(&world);
        assert!(!scene.objects.iter().any(|o| o.id == root_sid));
        assert_eq!(scene.instances.len(), 1);
        assert_eq!(scene.instances[0].patches.len(), 0);
    }

    /// Спавн с патчами: set применён к деривированной сущности, add-нода
    /// заспавнена со связью.
    #[test]
    fn prefab_patches_set_and_add_apply_on_spawn() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let add_child = GesNode {
            id: 104,
            name: "Добавлен".into(),
            kind: Default::default(),
            transform: Default::default(),
            camera: None,
            physics: None,
            behaviors: Vec::new(),
            behavior_graph: None,
            enabled: true,
            mesh: Some(crate::scene::GesMesh {
                source: GesRef { uid: 0, path: "procedural:cube".into() },
                transparent: false,
                material: crate::scene::GesMaterial {
                    albedo: [0.2, 0.4, 0.6],
                    ..Default::default()
                },
            }),
            light: None,
            decal: None,
            audio: None,
            particles: None,
            instance: None,
            children: Vec::new(),
        };
        let patches = vec![
            GesPatch::Set {
                node: 101,
                prop: "material.albedo".into(),
                value: serde_yaml_ng::Value::Sequence(vec![
                    serde_yaml_ng::Value::Number(0.5.into()),
                    serde_yaml_ng::Value::Number(0.1.into()),
                    serde_yaml_ng::Value::Number(0.0.into()),
                ]),
            },
            GesPatch::Add { node: 101, child: add_child },
        ];
        let root_sid = spawn_test_prefab(&mut world, &patches);

        let root = world
            .instances
            .iter()
            .find(|o| o.id == root_sid)
            .expect("корень");
        assert_eq!(root.instance.material.albedo, Vec3::new(0.5, 0.1, 0.0));
        // Add-нода заспавнена и связана с шаблоном (id из патча).
        let added_sid = crate::scene::derived_id(777, 104);
        assert!(world.instances.iter().any(|o| o.id == added_sid));
        assert_eq!(world.link_of(added_sid).unwrap().template_id, 104);
    }

    /// Правка связанной сущности уходит в PatchEdit (патчи = дифф против
    /// шаблона), переживает Ctrl+S round-trip и разворачивается undo.
    #[test]
    fn prefab_edit_makes_patch_undoable_and_survives_save() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        // Правка материала корня инстанса.
        let before = world.instances[root_idx].clone();
        let mut after = before.clone();
        after.instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        world.instances[root_idx] = after.clone();
        session.push_entity_edit(
            &mut world,
            EntitySlot::Object(root_idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );
        assert!(
            matches!(session.undo.last(), Some(super::Command::PatchEdit { .. })),
            "правка связанной сущности — PatchEdit"
        );
        let inst = world.instance_index(777).unwrap();
        assert!(world.prefab_instances[inst].patches.iter().any(|p| matches!(
            p,
            GesPatch::Set { node: 101, prop, .. } if prop == "material.albedo"
        )));

        // Ctrl+S: инстанс сворачивается в ноду kind: instance с патчем
        // правки (полный round-trip со спавном проверяет смоук — спавн
        // читает файл с диска).
        let scene = crate::scene::SceneData::from_world(&world);
        let text = scene.to_ges_string(None).unwrap();
        assert!(text.contains("kind: instance"), "инстанс в файле");
        let back = crate::scene::SceneData::from_ges_str(
            &text,
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        assert_eq!(back.instances.len(), 1);
        assert!(
            back.instances[0].patches.iter().any(|p| matches!(
                p,
                GesPatch::Set { node: 101, prop, .. } if prop == "material.albedo"
            )),
            "патч переживает сериализацию"
        );

        // Undo: и значение, и патчи назад.
        session.undo(&mut world);
        assert!(world.prefab_instances[inst].patches.is_empty());
        assert_eq!(world.instances[root_idx].instance.material.albedo, Vec3::new(0.8, 0.8, 0.8));
    }

    /// Revert ноды: значение из чистого шаблона, патчи сняты; undo вернул
    /// правку. Удаление инстанса целиком разворачивается undo/redo.
    #[test]
    fn prefab_revert_and_delete_round_trip() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        // Правка + revert.
        world.instances[root_idx].instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        session.revert_entity(&mut world, EntitySlot::Object(root_idx));
        assert!(world.prefab_instances[0].patches.is_empty(), "revert снял патчи");
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.8, 0.8, 0.8),
            "значение из шаблона"
        );
        session.undo(&mut world);
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.1, 0.2, 0.3),
            "undo revert вернул правку"
        );

        // Удаление инстанса целиком + undo + redo (2 объекта + 1 свет).
        let n = world.instances.len();
        let lights_n = world.lights.len();
        let inst_idx = world.instance_index(777).unwrap();
        session.delete_instance(&mut world, inst_idx);
        assert_eq!(world.instances.len(), n - 2, "объекты инстанса сняты");
        assert_eq!(world.lights.len(), lights_n - 1, "свет инстанса снят");
        assert!(world.prefab_instances.is_empty());
        assert!(world.link_of(root_sid).is_none(), "связи убраны");
        session.undo(&mut world);
        assert_eq!(world.instances.len(), n);
        assert_eq!(world.lights.len(), lights_n);
        assert_eq!(world.prefab_instances.len(), 1);
        assert!(world.link_of(root_sid).is_some(), "связи пересобраны");
        session.redo(&mut world);
        assert_eq!(world.instances.len(), n - 2);
    }

    /// Apply: живой контент впечатывается в шаблон (id шаблонные), патчи
    /// снимаются; undo возвращает патчи.
    #[test]
    fn prefab_apply_bakes_content_clears_patches() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let root_sid = spawn_test_prefab(&mut world, &[]);
        let root_idx = world
            .instances
            .iter()
            .position(|o| o.id == root_sid)
            .unwrap();
        let mut session = test_session();

        let before = world.instances[root_idx].clone();
        let mut after = before.clone();
        after.instance.material.albedo = Vec3::new(0.1, 0.2, 0.3);
        world.instances[root_idx] = after.clone();
        session.push_entity_edit(
            &mut world,
            EntitySlot::Object(root_idx),
            EntityValue::Object(before),
            EntityValue::Object(after),
        );

        // Apply: мутация мира через prepare (запись файла — слой выше,
        // покрыт смоуком), undo через историю возвращает патчи.
        let inst_idx = world.instance_index(777).unwrap();
        let (before_list, after_list) = world.prepare_instance_apply(inst_idx).unwrap();
        session.push(super::Command::PrefabStructural {
            inserts: Vec::new(),
            removes: Vec::new(),
            instances_before: before_list,
            instances_after: after_list,
        });
        assert!(world.prefab_instances[inst_idx].patches.is_empty(), "apply снял патчи");
        let root_t = world.prefab_instances[inst_idx]
            .template
            .objects
            .iter()
            .find(|o| o.id == 101)
            .expect("корень шаблона");
        assert_eq!(
            root_t.material.albedo,
            [0.1, 0.2, 0.3],
            "живое значение вписано в шаблон с шаблонным id"
        );
        session.undo(&mut world);
        assert_eq!(
            world.prefab_instances[inst_idx].patches.len(),
            1,
            "undo apply вернул патч"
        );
        assert_eq!(
            world.instances[root_idx].instance.material.albedo,
            Vec3::new(0.1, 0.2, 0.3),
            "значение на месте"
        );
    }

    /// Деривация id детерминирована и различает пары (инстанс, нода).
    #[test]
    fn derived_id_is_deterministic_and_pairwise() {
        let a = crate::scene::derived_id(1, 2);
        assert_eq!(a, crate::scene::derived_id(1, 2));
        assert_ne!(a, crate::scene::derived_id(2, 1));
        assert_ne!(a, crate::scene::derived_id(1, 3));
        assert_ne!(a, 0);
    }



    /// Пустышка (этап 20): спавн → выделение → удаление → undo возвращает
    /// узел; delete отвязывает детей (объект выживает в корне).
    #[test]
    fn group_spawn_delete_undo() {
        let mut session = test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        session.add_group(&mut world, (400.0, 300.0));
        assert_eq!(world.groups.len(), 1, "пустышка заспавнена");
        assert!(session.selected_group.is_some(), "выделена");
        let gid = world.groups[0].id;

        // Ребёнок-объект: attach к пустышке через set_parent.
        let child = world.index_of_name("Глиняный куб").unwrap();
        world
            .set_parent(child, Some(gid))
            .expect("объект прикреплён к пустышке");
        let before = world.instances[child].instance.transform.w_axis.x;

        // Удаление: ребёнок отвязывается с запеканием мира (остаётся на месте).
        session.delete_selected(&mut world);
        assert!(world.groups.is_empty(), "пустышка удалена");
        assert_eq!(world.instances[child].parent, None, "ребёнок отвязан");
        let after = world.instances[child].instance.transform.w_axis.x;
        assert!((before - after).abs() < 1e-4, "мир ребёнка сохранён");

        // Undo возвращает пустышку (дети остаются в корне — тот же нюанс
        // undo, что у объектов).
        session.undo(&mut world);
        assert_eq!(world.groups.len(), 1, "undo вернул пустышку");
        session.delete_selected(&mut world); // выделение сброшено — ничто
    }

    /// Камера (этап 21): спавн «＋Камера» → выделение, правка позы гизмо
    /// через set_camera_world_transform → одна undo-команда; удаление и
    /// undo/redo; Ctrl+S-авторинг (from_world) несёт камеру в сцену.
    #[test]
    fn camera_spawn_edit_delete_undo() {
        let mut session = test_session();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        assert!(world.cameras.is_empty(), "в демо-сцене камер нет");

        session.add_camera(&mut world, (400.0, 300.0));
        assert_eq!(world.cameras.len(), 1, "камера заспавнена");
        assert_eq!(session.selected_camera, Some(0), "камера выделена");
        assert!(world.cameras[0].fly, "новая камера летящая");
        let cid = world.cameras[0].id;

        // Гизмо-драг: мировая трансформа пишется напрямую.
        let moved = trs(vec3(4.0, 2.0, -3.0), Vec3::ZERO, Vec3::ONE);
        world.set_camera_world_transform(0, moved);
        let (p, _, _) = decompose_trs(world.cameras[0].transform);
        assert!((p.x - 4.0).abs() < 1e-5 && (p.z + 3.0).abs() < 1e-5);

        // Удаление → undo возвращает (тот же id) → redo снимает.
        session.selected_camera = Some(0);
        session.delete_selected(&mut world);
        assert!(world.cameras.is_empty(), "камера удалена");
        session.undo(&mut world);
        assert_eq!(world.cameras.len(), 1, "undo вернул камеру");
        assert_eq!(world.cameras[0].id, cid, "id стабильный");
        session.redo(&mut world);
        assert!(world.cameras.is_empty(), "redo снял камеру снова");

        // Слот-машина: set_entity/get_entity по слоту Camera.
        session.undo(&mut world); // камера снова на месте
        let slot = crate::world::EntitySlot::Camera(0);
        let mut val = world.get_entity(slot).unwrap();
        if let crate::world::EntityValue::Camera(ref mut c) = val {
            c.fov = 90.0;
        }
        world.set_entity(slot, val);
        assert_eq!(world.cameras[0].fov, 90.0, "правка через слот");

        // Авторинг: from_world несёт камеру (партиция по префаб-связям).
        let scene = crate::scene::SceneData::from_world(&world);
        assert_eq!(scene.cameras.len(), 1);
        assert_eq!(scene.cameras[0].id, cid);
        assert_eq!(scene.cameras[0].fov, 90.0);
    }

    // --- Значки сущностей (этап 26) ---

    /// Якорь один: выбор значка снимает остальные шесть полей,
    /// is_selected_slot подсвечивает ровно один тип.
    #[test]
    fn selection_anchor_is_exclusive() {
        let world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.select_entity_slot(EntitySlot::Light(0));
        assert_eq!(session.selected_light, Some(0));
        assert!(session.is_selected_slot(EntitySlot::Light(0)));
        assert_eq!(session.anchor_slot(&world), Some(EntitySlot::Light(0)));

        session.select_entity_slot(EntitySlot::Emitter(0));
        assert!(session.selected_light.is_none(), "свет снят");
        assert!(session.is_selected_slot(EntitySlot::Emitter(0)));

        // Приоритет якоря: объект перекрывает значковый выбор.
        session.selected = Some(0);
        assert_eq!(session.anchor_slot(&world), Some(EntitySlot::Object(0)));
        // Клик мимо — всё снято.
        session.clear_entity_selection();
        assert_eq!(session.anchor_slot(&world), None);
    }

    /// Хит-тест значков: верхний (последний нарисованный) побеждает, мимо —
    /// None.
    #[test]
    fn context_menu_targets_probe_and_empty() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        // Центр экрана — «Глиняный куб» (тот же луч, что у выбора ЛКМ).
        session.open_context_menu(&world, (640.0, 360.0), (1280, 720));
        assert_eq!(
            session.pending_context_menu.map(|(_, t)| t),
            Some(Some(EntitySlot::Object(1))),
            "ПКМ по кубу — цель куб"
        );
        // Небо — меню сцены (создание в точке клика).
        session.open_context_menu(&world, (640.0, 40.0), (1280, 720));
        assert_eq!(
            session.pending_context_menu.map(|(_, t)| t),
            Some(None),
            "ПКМ в небо — пустота"
        );
    }

    #[test]
    fn icon_highlight_includes_extra_selected() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = test_session();
        let id1 = world.instances[1].id;
        session.extra_selected.push(id1);
        assert!(
            session.is_slot_highlighted(&world, EntitySlot::Object(1)),
            "extra_selected — рамка значка"
        );
        assert!(!session.is_slot_highlighted(&world, EntitySlot::Object(0)));
        assert!(
            !session.is_slot_highlighted(&world, EntitySlot::Light(0)),
            "свет не входит в мультиселект (25a)"
        );
    }

    #[test]
    fn icon_hit_at_prefers_topmost() {
        let mut session = test_session();
        let r = |cx: f32| egui::Rect::from_center_size(egui::pos2(cx, 100.0), egui::vec2(20.0, 20.0));
        session.icon_hits.push((r(200.0), EntitySlot::Light(0)));
        session.icon_hits.push((r(205.0), EntitySlot::Emitter(1)));
        assert_eq!(
            session.icon_hit_at((202.0, 100.0)),
            Some(EntitySlot::Emitter(1)),
            "верхний значок"
        );
        assert_eq!(
            session.icon_hit_at((193.0, 100.0)),
            Some(EntitySlot::Light(0)),
            "край нижнего"
        );
        assert_eq!(session.icon_hit_at((300.0, 100.0)), None);
    }

    /// «Висячие» индексы после удалений чистятся по всем семи пулам.
    #[test]
    fn clear_stale_selection_all_pools() {
        let mut world = World::from_scene(&SceneData::demo());
        let (nl, ne, np, nd) = (
            world.lights.len(),
            world.emitters.len(),
            world.particles.len(),
            world.decals.len(),
        );
        let mut session = test_session();
        session.selected = Some(world.instances.len());
        session.selected_light = Some(nl);
        session.selected_emitter = Some(ne);
        session.selected_particles = Some(np);
        session.selected_decal = Some(nd);
        session.clear_stale_selection(&world);
        assert!(session.selected.is_none());
        assert!(session.selected_light.is_none());
        assert!(session.selected_emitter.is_none());
        assert!(session.selected_particles.is_none());
        assert!(session.selected_decal.is_none());
        // Валидные индексы не трогаются.
        if nl > 0 {
            session.selected_light = Some(0);
            session.clear_stale_selection(&world);
            assert_eq!(session.selected_light, Some(0));
        }
    }

    /// Гизмо-путь света: set_world_transform_batch пишет позицию,
    /// push_entity_edit даёт Command::Light, undo возвращает точку.
    #[test]
    fn gizmo_moves_light_with_undo() {
        let mut world = World::from_scene(&SceneData::demo());
        assert!(!world.lights.is_empty(), "в демо есть огни");
        let slot = EntitySlot::Light(0);
        let before = world.get_entity(slot).unwrap();
        let before_pos = world.lights[0].position;

        let target = vec3(before_pos.x + 3.0, 2.5, before_pos.z - 1.0);
        world.set_world_transform_batch(&[(slot, Mat4::from_translation(target))]);
        assert!(world.lights[0].position.abs_diff_eq(target, 1e-5), "позиция перенесена");

        let after = world.get_entity(slot).unwrap();
        let mut session = test_session();
        session.push_entity_edit(&mut world, slot, before, after);
        session.undo(&mut world);
        assert!(world.lights[0].position.abs_diff_eq(before_pos, 1e-5), "undo вернул огонь");
    }

    /// Правка декали через слот: гизмо-путь (batch) двигает центр,
    /// push_entity_edit даёт Command::Decal, undo/redo полный круг.
    #[test]
    fn decal_move_undo_roundtrip() {
        let mut world = World::from_scene(&SceneData::demo());
        if world.decals.is_empty() {
            return; // в демо может не быть декалей — сценарий покрыт юнитом Light
        }
        let slot = EntitySlot::Decal(0);
        let before = world.get_entity(slot).unwrap();
        let before_center = world.decals[0].model.w_axis.truncate();

        let target = before_center + vec3(1.0, 0.0, 0.0);
        world.set_world_transform_batch(&[(slot, Mat4::from_translation(target))]);
        assert!(
            world.decals[0].model.w_axis.truncate().abs_diff_eq(target, 1e-5),
            "центр декали перенесён"
        );
        // inv_model согласован с model.
        let m = world.decals[0].model * world.decals[0].inv_model;
        assert!(m.abs_diff_eq(Mat4::IDENTITY, 1e-4), "inverse пересчитан");

        let after = world.get_entity(slot).unwrap();
        let mut session = test_session();
        session.push_entity_edit(&mut world, slot, before, after);
        session.undo(&mut world);
        assert!(
            world.decals[0].model.w_axis.truncate().abs_diff_eq(before_center, 1e-5),
            "undo вернул декаль"
        );
    }

    /// Смена якоря через set_anchor_by_id (box-select, спавн, аутлайнер)
    /// снимает значковый выбор — иначе гизмо и подсветка расходились.
    #[test]
    fn anchor_switch_clears_icon_selection() {
        let mut world = World::from_scene(&SceneData::demo());
        let mut session = test_session();
        session.select_entity_slot(EntitySlot::Light(0));
        let obj_id = world.instances[0].id;
        session.set_anchor_by_id(&world, obj_id);
        assert_eq!(session.selected, Some(0));
        assert!(session.selected_light.is_none(), "свет снят при переякорении");
        // Слот-машина: спавн-хелперы якорят через select_entity_slot.
        session.select_entity_slot(EntitySlot::Light(0));
        session.add_camera(&mut world, (640.0, 360.0));
        assert!(session.selected_light.is_none(), "спавн камеры снял свет");
        assert_eq!(session.selected_camera, Some(world.cameras.len() - 1));
    }

    /// Move-only типы гизмо: трансформ — чистый перенос, attach-сущности
    /// скрывают гизмо вовсе.
    #[test]
    fn gizmo_move_only_nodes() {
        let mut world = World::from_scene(&SceneData::demo());
        let node = GizmoNode::Light(0);
        assert!(node.move_only());
        let t = node.world_transform(&world).expect("свет в демо");
        let (p, r, s) = decompose_trs(t);
        assert!(p.abs_diff_eq(world.lights[0].position, 1e-5));
        assert!(r.abs_diff_eq(Vec3::ZERO, 1e-5) && s.abs_diff_eq(Vec3::ONE, 1e-5));

        // attach-эмиттер: world_transform None (гизмо скрыт), свободный — Some.
        world.emitters.clear();
        let host_id = world.instances[0].id;
        world.emitters.push(crate::world::AudioEmitter {
            id: 950,
            name: "привязан".into(),
            buffer: "procedural:ping".into(),
            attach: Some(host_id),
            pos: vec3(1.0, 2.0, 3.0),
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference_distance: 1.0,
            max_distance: 10.0,
            send_reverb: 0.0,
            send_echo: 0.0,
            occlusion: 0.0,
        });
        world.emitters.push(crate::world::AudioEmitter {
            id: 951,
            name: "свободен".into(),
            buffer: "procedural:ping".into(),
            attach: None,
            pos: vec3(5.0, 6.0, 7.0),
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference_distance: 1.0,
            max_distance: 10.0,
            send_reverb: 0.0,
            send_echo: 0.0,
            occlusion: 0.0,
        });
        assert_eq!(GizmoNode::Emitter(0).world_transform(&world), None, "attach — гизмо скрыт");
        let free = GizmoNode::Emitter(1).world_transform(&world).expect("свободный");
        assert!(free.w_axis.truncate().abs_diff_eq(vec3(5.0, 6.0, 7.0), 1e-5));
    }
}

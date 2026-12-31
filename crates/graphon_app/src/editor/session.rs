//! Состояние редактора (EditorSession): выделение, undo-стеки,
//! настройки окон, кэши; акссессоры выделения и снапшоты UI.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::brush::{BrushDrag, BrushSettings, Tool};
use super::*;

/// Буфер трансформа (PM2, образец — Unigine copy/paste transformation):
/// снимок позиции, поворота (в градусах) и масштаба для копипаста между
/// сущностями через секцию «Трансформ». Масштаб None — источник без
/// масштаба (камера): вставка его не трогает.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TransformClipboard {
    pub pos: Vec3,
    pub rot_deg: Vec3,
    pub scale: Option<Vec3>,
}

impl TransformClipboard {
    /// Вставка в локальные значения трансформа; масштаб перезаписывается,
    /// только если он есть в клипе и передан получателем.
    pub fn paste_into(&self, pos: &mut Vec3, rot_deg: &mut Vec3, scale: Option<&mut Vec3>) {
        *pos = self.pos;
        *rot_deg = self.rot_deg;
        if let (Some(s), Some(out)) = (self.scale, scale) {
            *out = s;
        }
    }
}

/// Вспышка полигонов поверхности (клик в «Поверхностях» инспектора):
/// треугольники LOD0 поверхности в локальных координатах меша (собраны
/// один раз на клик) + якорь времени. Матрица объекта и затухание
/// подставляются в снапшот каждый кадр — вспышка едет за объектом.
pub struct SurfaceFlash {
    /// id объекта: переживает перестановки instances.
    pub object: u64,
    /// Локальные позиции (3 f32 на вершину, triangle soup).
    pub verts: std::sync::Arc<Vec<f32>>,
    pub started: std::time::Instant,
}

/// Полная длительность вспышки и хвост затухания (секунды).
pub const SURFACE_FLASH_TOTAL_S: f32 = 5.0;
pub const SURFACE_FLASH_FADE_S: f32 = 2.0;

/// Интенсивность вспышки по времени от клика: 3 с полная, затем линейно
/// гаснет до нуля к пятой секунде.
pub fn surface_flash_intensity(elapsed_s: f32) -> f32 {
    ((SURFACE_FLASH_TOTAL_S - elapsed_s) / SURFACE_FLASH_FADE_S).clamp(0.0, 1.0)
}

/// Треугольники поверхности `si` меша (LOD0, локальные координаты):
/// развёртка индексного диапазона SURF в triangle soup. None — пустой
/// диапазон или поверхность за пределами списка.
pub fn surface_flash_verts(
    asset: &graphon_render::mesh::MeshAsset,
    si: u32,
) -> Option<std::sync::Arc<Vec<f32>>> {
    let (first, count) = asset.surface_range(si as usize)?;
    let cpu = asset.lod_cpu(0)?;
    let idx: Vec<u32> = cpu.indices[first as usize..(first + count) as usize].to_vec();
    if idx.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(idx.len() * 3);
    for i in idx {
        let v = cpu.vertices.get(i as usize)?;
        out.extend_from_slice(&v[0..3]);
    }
    // shortcut: скин-меши во вспышке в бинд-позе, анимированная поза не
    // совпадает с ней — вспышка информационная, терпимо до скелетной подсветки.
    Some(std::sync::Arc::new(out))
}

/// Действие, отложенное модалкой стража несохранённых правок
/// (мультисценность): переход к другой сцене, новая сцена или выход
/// из приложения. Выполняется только после решения пользователя.
pub enum GuardAction {
    /// Открыть сцену по пути (переключатель сцен, недавние, браузер, Ctrl+O).
    Open(String),
    LeavePrefab,
    ReloadPrefab,
    /// Открыть сцену по пути и сразу войти в Play (ПР4: «Играть из
    /// стартовой») — после решения стража грязной сцены.
    OpenPlay(String),
    /// Новая пустая сцена (Ctrl+N).
    New,
    /// Закрытие окна/приложения.
    Quit,
    /// Закрытие загруженной сцены (МС-3): грязная откладывается в страж.
    CloseScene(super::scenes::SceneHandle),
}

/// Действие стража несохранённых `.gui`-документов.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UiCloseAction {
    /// Закрыть одну вкладку по rel (пустая строка — новый документ).
    Tab(String),
    /// Закрыть весь дизайнер со всеми вкладками.
    Editor,
    /// Выйти из приложения.
    Quit,
}

/// Отложенное действие, ждущее решения модалки стража: пока Some —
/// модалка показана, действие не выполнено.
pub struct PendingGuard {
    pub action: GuardAction,
}

/// Возвратный контекст «играть из стартовой» (ПР4): взятый ДО подмены
/// контента снимок пулов + идентичность открытой сцены. exit_play вернёт
/// редактор к исходной сцене целиком, а не только к пулам (без этого Stop
/// оставлял бы открытой стартовую сцену — путь/имя/сейв целили бы в неё).
#[derive(Clone)]
pub struct PlayReturn {
    /// Снимок пулов открытой сцены (как у toggle_play).
    pub snap: crate::world::WorldSnapshot,
    /// Путь файла открытой сцены (session и world держат копии).
    pub scene_path: String,
    /// Имя открытой сцены.
    pub scene_name: String,
    /// Реестр мультисцены на момент входа (dirty-флаги, активный хендл).
    pub scenes: Vec<super::scenes::LoadedScene>,
    pub active_scene: super::scenes::SceneHandle,
    /// Выделение редактора (загрузка стартовой его снимает).
    pub selected: Option<usize>,
}

/// Состояние сессии редактирования (этап 5): выделение, история, файл.
/// Статистика последнего запекания навмеша (окно «Навмеш»).
#[derive(Clone, Copy, Debug)]
pub struct NavmeshBakeStats {
    /// Проходимых ячеек сетки.
    pub cells: usize,
    /// Полигонов полимеша (этап B; у v1-загрузок — число треугольников).
    pub polys: usize,
    /// Сколько треугольников дала бы сирая триангуляция ячеек (2/ячейку).
    pub tris_equiv: usize,
    /// Связных островов.
    pub islands: u32,
    /// Площадь проходимой поверхности, м².
    pub area_m2: f32,
    /// Время запекания, мс.
    pub millis: u128,
}

/// Ключ кэша particle-диагностики: обычные transform/curve-правки не входят,
/// поэтому drag параметров не пересобирает WGSL.
#[derive(Debug, PartialEq)]
pub struct ParticleGraphDiagnosticKey {
    pub entity_id: u64,
    pub material: Option<String>,
    pub material_uid: u64,
    pub shader: u64,
    pub graph_revision: u64,
    pub statics_key: u64,
    pub blend: crate::particles::ParticleBlend,
}

#[derive(Debug)]
pub struct ParticleGraphDiagnostic {
    pub key: ParticleGraphDiagnosticKey,
    pub error: Option<String>,
}

pub struct EditorSession {
    pub(super) prefab_stage: Option<Box<super::prefab_mode::PrefabStage>>,
    pub(super) pending_prefab_open: Option<String>,
    pub(crate) wire_routing: crate::editor_settings::WireRoutingStyle,
    pub(crate) wire_typed: bool,
    pub(crate) wire_arrows: bool,
    pub(crate) workspace_dock: super::dock_layout::DockLayout,
    /// Loaded project .gcs descriptors; explicitly reloaded from Inspector.
    pub gameplay_schemas: Option<Result<crate::scene::GameplaySchemaRegistry, String>>,
    /// Панель показана (F1 или крестик окна скрывают; Context жив всегда).
    pub visible: bool,
    /// Выделенный объект (индекс в World::instances) — выбор кликом по
    /// вьюпорту или строкой аутлайнера; пишет его и в snapshot.selected.
    pub selected: Option<usize>,
    /// Выделенная поверхность меша (41d): индекс в списке поверхностей
    /// ассета. Выбор никогда не пуст: инспектор нормализует в первую
    /// поверхность. DnD .gsm/.gsg и секция «Материал» пишут ей.
    pub selected_surface: Option<u32>,
    /// Вспышка полигонов выбранной поверхности (клик по строке):
    /// None — не активна; живёт 5 с, гаснет последние 2 с.
    pub surface_flash: Option<SurfaceFlash>,
    /// Выделенная пустышка (индекс в World::groups, этап 20). Пустышки не
    /// рендерятся — выбираются только строкой «Иерархии»; гизмо и
    /// «Параметры» работают с ней как с объектом.
    pub selected_group: Option<usize>,
    /// Выделенная камера (индекс в World::cameras, этап 21). Камеры не
    /// рендерятся — выбор строкой «Иерархии»; гизмо двигает позу.
    pub selected_camera: Option<usize>,
    /// Выделенный точечный свет (индекс в World::lights, этап 26): значок
    /// кликом по вьюпорту, гизмо переносит позицию, «Параметры» правят.
    pub selected_light: Option<usize>,
    /// Выделенный эмиттер звука (индекс в World::emitters, этап 26).
    pub selected_emitter: Option<usize>,
    /// Выделенная партикл-система (индекс в World::particles, этап 26).
    pub selected_particles: Option<usize>,
    /// Выделенная декаль (индекс в World::decals, этап 26).
    pub selected_decal: Option<usize>,
    /// Выделенный пост-вольюм (индекс в World::post_volumes).
    pub selected_post_volume: Option<usize>,
    /// Выбран узел «Мир» (этап 39): якорь на глобальные настройки сцены
    /// (солнце/ambient/аудио) — «Параметры» показывают inspect_world.
    pub selected_world: bool,
    /// Значки сущностей во вьюпорте (этап 26): показ и подписи имён.
    /// GRAPHON_ICONS=0 выключает показ (A/B-смоуки).
    pub show_icons: bool,
    pub show_icon_labels: bool,
    /// Фрустумы камер в вьюпорте (35d): проволочные пирамиды как в Unity
    /// Scene view; тумблер в футере «Иерархии».
    pub show_camera_frustums: bool,
    /// Скелет выделенного скин-объекта (54a): кости — линии «сустав →
    /// родитель», суставы — точки, корень — крест. Только Edit.
    pub show_skeleton: bool,
    /// Формы коллайдеров всех объектов с физикой (массовый оверлей):
    /// цвет по виду тела, сенсоры — жёлтым. Только Edit; выделенный объект
    /// рисует collider_overlay_ui с ручками размера.
    pub show_colliders: bool,
    /// Запечённый навмеш сцены (.genav): заливка островов + границы
    /// треугольников. Только Edit; тумблер в ленте «Вид» → «Оверлеи».
    pub show_navmesh: bool,
    /// Базовый цвет островов навмеша и непрозрачность заливки.
    pub navmesh_color: [u8; 4],
    /// Живые пути, цели, состояния и очередь A* агентов в Play.
    pub show_ai_debug: bool,
    /// Объём световых проб (APV): каркас бокса сетки + точки проб
    /// (валидные зелёные/невалидные красные). Только Edit; тумблер в
    /// ленте «Вид» → «Оверлеи».
    pub show_probes: bool,
    /// Хит-прямоугольники значков прошлого кадра (физ. px → слот):
    /// заполняет icons_ui, читает finish_click ДО пробы по мешам.
    pub icon_hits: Vec<(egui::Rect, EntitySlot)>,
    /// Мультиселект (этап 24e): id сущностей СВЕРХ якоря — объекты,
    /// пустышки и камеры (этап 25a: любые типы). На id, не на индексах —
    /// переживает перестановки и undo; исчезнувшие подрезает
    /// sync_selection. Гизмо и «Параметры» остаются на якоре.
    pub extra_selected: Vec<u64>,
    /// Замок сущностей (как в Unity): выделять/двигать/удалять нельзя.
    /// Runtime-only (в настройки не пишется), снятие — тем же тогглом.
    pub locked: std::collections::HashSet<u64>,
    /// Сущность, которую «Иерархия» должна проскроллить в видимую зону
    /// (ставится сменой якоря через select_entity_slot; панель читает и
    /// гасит). Однократно — не драться со скроллом пользователя.
    pub reveal_entity: Option<u64>,
    /// Буфер копипаста (этап 24e): авторские записи выделенных сущностей
    /// (объекты/пустышки/камеры — этап 25a); id при вставке новые, parent
    /// сбрасывается в корень.
    pub(crate) copied: Vec<CopiedEntity>,
    /// Буфер трансформа (PM2): копия секции «Трансформ» (позиция/поворот/
    /// масштаб); вставляется тем же инспектором в любую сущность.
    pub transform_clipboard: Option<TransformClipboard>,
    /// Рамка box-select (этап 25b): углы прямоугольника в физических
    /// пикселях окна. Заполняет App в жесте ЛКМ, рисует editor,
    /// завершает finish_box_select на отпускании кнопки.
    pub box_select: Option<((f32, f32), (f32, f32))>,
    /// Запрос контекст-меню вьюпорта (этап 30): точка клика в физических
    /// пикселях и сущность под ней (None — пустота, меню создания).
    /// Ставит App на release ПКМ без движения, рисует и снимает editor.
    pub pending_context_menu: Option<((f32, f32), Option<EntitySlot>)>,
    /// Прямоугольники Panel-поверхностей прошлого кадра (лента, доки) —
    /// egui 0.36 панели не Area, гейт мыши над ними делает App
    /// (этап 30b). Пойнты egui; наполняется в build, читает on_window_event.
    pub ui_rects: Vec<egui::Rect>,
    /// Рект свободного места между док-панелями ([x, y, w, h] физических
    /// px, y вниз) прошлого кадра — раскладка игрового UI в Play: сцена
    /// блитится в полный свопчейн, панели поверх; центр UI обязан
    /// совпадать с центром видимой области, а не окна (регресс «кнопки
    /// меню не по центру вьюпорта»). None — UI редактора не виден
    /// (раскладка на весь таргет). Лаг в кадр — стандартный для egui.
    pub ui_hole_px: Option<[f32; 4]>,
    /// Редактор шейдер-графов (SG6): открыт ли и какой ассет (.gsg rel).
    pub shader_editor_open: bool,
    pub shader_editing: Option<String>,
    /// Отложенное закрытие панели шейдер-графа (страж): открыта модалка
    /// «Сохранить / Не сохранять / Отмена» — окно держится открытым.
    /// Транзиент (в настройки раскладки не пишется).
    pub shader_close_pending: bool,
    /// Редактор визуальных скриптов (23b): открыт ли и какой ассет (.geb rel).
    pub behavior_editor_open: bool,
    pub behavior_editing: Option<String>,
    /// Дизайнер игрового UI (Этап 2, docs/ui.md): открыт ли и какой
    /// ассет (.gui rel; пустая строка — новый несохранённый документ).
    pub ui_editor_open: bool,
    pub ui_editing: Option<String>,
    /// Стейт дизайнера UI (канвас, выделение, рантайм-документ).
    pub ui_panel: crate::ui_panel::PanelState,
    /// Мультидок дизайнера (2v волна 4): открытые вкладки (порядок =
    /// порядок открытия; активная — ui_editing). Состояния неактивных
    /// документов — в ui_stash (per rel); несохранённый новый — под "".
    pub ui_tabs: Vec<String>,
    pub ui_stash: std::collections::HashMap<String, crate::ui_panel::PanelState>,
    /// Отложенное закрытие грязной вкладки/дизайнера или выхода из приложения.
    pub ui_close_pending: Option<UiCloseAction>,
    /// Очередь запросов превью трим-региона из панели поведения
    /// (waveform-трим): (ключ буфера, start, end) секунд. App дренит её
    /// раз в кадр в AudioSystem::toggle_preview_region (рядом с браузерными).
    pub behavior_sound_preview: Vec<(String, f32, f32)>,
    /// Стейт панели snarl (между кадрами).
    pub shader_panel: crate::shader_graph_panel::PanelState,
    /// Стейт панели визуальных скриптов (23b, между кадрами).
    pub behavior_panel: crate::behavior_panel::PanelState,
    /// Отладчик behavior-графов: точки остановки/watch/стек (сессионно).
    pub behavior_debug: crate::behavior_debug::BgDebugState,
    /// Панель «Конвейер» (RG): открытость и стейт (раскладка, выбор, отчёт).
    pub render_graph_open: bool,
    pub render_graph_panel: crate::render_graph_panel::PanelState,
    /// Панель «Профайлер»: история кадров и графики CPU/GPU-таймингов.
    pub profiler_open: bool,
    pub profiler_docked: bool,
    pub profiler_panel: crate::profiler_panel::PanelState,
    /// Окно «Микшер»: шины/группы источников звука (аудио-микшер).
    /// Имена и громкости шин живут в project.gproj, мастер — в .ges.
    pub audio_mixer_open: bool,
    pub audio_mixer_docked: bool,
    /// Ribbon-лента верхней панели (редизайн, этап 1 — скелет): активный
    /// таб и свёрнутость. Состав табов — `crate::ribbon::RibbonTab`.
    pub ribbon: crate::ribbon::RibbonState,
    /// Режим выбора цели привязки (ленты ribbon, этап 3): следующий клик
    /// во вьюпорте — цель; Esc/клик мимо отменяют. Состояние живёт сессию.
    pub attach_pick: bool,
    /// Снапшот подписей закладок ракурса для попапа ленты (таб «Вид»):
    /// App заполняет из EditorSettings.scene_bookmarks перед постройкой
    /// кадра — лента App-агностична, применение идёт через
    /// pending_bookmark_jump обратно в App.
    pub bookmark_slots: [Option<String>; 9],
    /// Слот, выбранный в попапе закладок: App применяет ракурс
    /// (camera_bookmark_restore, как хоткей 1..9) после кадра UI и снимает
    /// флаг.
    pub pending_bookmark_jump: Option<usize>,
    /// Снимок мира на входе в Play (этап 21c): выход откатывает правки
    /// симуляции. None — вне Play.
    pub(crate) play_snapshot: Option<crate::world::WorldSnapshot>,
    /// Возвратный контекст «играть из стартовой»: снимок пулов и
    /// идентичность открытой сцены взяты ДО подмены контента стартовой —
    /// exit_play возвращает редактор не только к пулам, но и к сцене
    /// (путь/имя/реестр мультисцены/выделение/ракурс). None — обычный
    /// toggle_play (сцена на входе и выходе одна).
    pub(crate) play_return: Option<PlayReturn>,
    /// Путь файла сцены для Ctrl+S/Ctrl+O (инициализируется путём загрузки).
    pub scene_path: String,
    /// Реестр загруженных сцен (мультисцена, МС-1): активная + аддитивный
    /// набор. Провенанс сущностей — сетами id здесь, World не тронут.
    pub scenes: Vec<super::scenes::LoadedScene>,
    /// Хендл активной сцены (мир-настройки и новые сущности — ей).
    pub active_scene: super::scenes::SceneHandle,
    /// Счётчик хендлов (монотонен внутри сессии/реестра).
    pub(crate) next_scene_handle: super::scenes::SceneHandle,
    /// A complete scene replacement reuses handles; retained UI gestures must not.
    pub(crate) scene_registry_generation: u64,
    pub(crate) fog_bake_jobs: crate::fog_asset::FogBakeJobs,
    pub(crate) fog_tools: crate::editor::fog_editor::FogTools,
    /// Отложенное действие, ждущее решения модалки стража.
    pub pending_guard: Option<PendingGuard>,
    /// Страж Quit решён «Сохранить»/«Не сохранять» — главный цикл
    /// завершается по флагу (exit обоих путей живёт в main.rs).
    pub quit_confirmed: bool,
    /// Недавние сцены (свежая первой, без дублей, кап
    /// [`crate::editor_settings::RECENT_SCENES_CAP`]): меню в главном окне,
    /// список переживает перезапуск через UiPrefs.recent_scenes.
    pub recent_scenes: Vec<String>,
    /// Ракурсы камер открытых сцен (между сценами — внутри сессии):
    /// загрузка другой сцены снимает камеру уходящей сюда и сразу
    /// применяет ракурс входящей (scene_io.rs). Переживает перезапуск
    /// через EditorSettings.scene_cameras: сеется из настроек при старте
    /// редактора, сливается обратно при закрытии (main.rs sync_settings).
    pub scene_camera_views:
        std::collections::BTreeMap<String, crate::editor_settings::SceneCameraPrefs>,
    /// Ошибка последней загрузки сцены (старт/Ctrl+O/браузер) — окно
    /// «Загрузка сцены не удалась». ОК/крестик гасят.
    pub load_error: Option<String>,
    /// Предупреждения парсера последней загрузки (uid-подмены, дубли
    /// id, патчи по чужому id) — окно-сводка. ОК/крестик гасят.
    pub load_warnings: Vec<String>,
    /// Отчёт проверки/ошибки рукописного .wgsl (SG16): (заголовок, тело).
    /// Отдельное окно — модалка загрузки сцены говорит «мир заменён», что
    /// не про шейдер. ОК/крестик гасят.
    pub shader_report: Option<(String, String)>,
    /// Тосты ([`crate::toast`]): краткие подтверждения сохранений, спавна
    /// и импорта поверх UI. Наполнение через [`EditorSession::add_toast`],
    /// отрисовка — `draw_toasts` в конце кадра (frame.rs).
    pub toasts: Vec<crate::toast::Toast>,
    /// Счётчик заспавненных объектов — для имён «Куб N».
    pub(crate) spawned: u32,
    /// Активный драг гизмо переноса (None — жеста нет).
    pub(crate) gizmo_drag: Option<GizmoDrag>,
    /// Активный драг ручки размера коллайдера (визуальное редактирование
    /// физики; None — жеста нет).
    pub(crate) collider_drag: Option<crate::editor::collider_gizmo::ColliderDrag>,
    /// Активный drag контрольной точки scene-level spline.
    pub(crate) spline_drag: Option<crate::editor::spline_overlay::SplineDrag>,
    /// История правок (undo) и отменённое (redo).
    pub(crate) undo: Vec<Command>,
    pub(crate) redo: Vec<Command>,
    /// FPS главного цикла (экспоненциальное среднее — для панели).
    pub(crate) fps_ema: f32,
    /// Content Browser (этап 9): нижняя док-панель ассетов.
    pub browser: Browser,
    /// Панель «Иерархия» (этап 10): правый док с деревом объектов.
    pub outliner: Outliner,
    /// Панель «Параметры» (этап 11): левый док со свойствами выделенного.
    pub details: crate::details::Details,
    /// Плавающее окно «GraphonEngine» показано (иконка справа).
    pub main_open: bool,
    /// Плавающее окно «История» показано (иконка справа).
    pub history_open: bool,
    /// Окно «Консоль» показано (тоггл правой рельсы, Ctrl+`, как в Unity).
    pub console_open: bool,
    /// Плавающее окно «Анимация» показано (иконка справа).
    pub anim_open: bool,
    /// Окно «Настройки» редактора показано (лента «Файл» → «настройки»):
    /// рамка окна ОС, вьюпорт, открытость панелей, каскады теней.
    pub settings_open: bool,
    pub(crate) runtime_settings: super::runtime_settings_ui::State,
    pub(crate) blender: super::settings_window::BlenderSettings,
    pub dithering_open: bool,
    pub blue_noise_generator: Option<crate::blue_noise::ui::WindowState>,
    pub(crate) texture_picker_prefs: crate::texture_picker::SavedPreferences,
    /// Окно «Проект» показано (лента «Игра» → «проект▾» → «Параметры
    /// проекта…»): имя, сцены билда, слои, матрица коллизий, теги (ПР5).
    pub project_open: bool,
    /// «Проект» прикреплён правым доком; false — плавающее окно.
    pub project_docked: bool,
    /// Индекс поверхности каталога, для которой запрошено подтверждение удаления.
    pub surface_delete_pending: Option<usize>,
    /// Рабочая копия секции окна настроек (`EditorSettings.window`) —
    /// единственная секция, живущая в App, а не в сессии. Сеется копией
    /// из настроек при старте (main.rs), правится окном «Настройки»
    /// (`native_frame` применяется при пересоздании окна), забирается
    /// sync_settings на выходе.
    pub window_prefs: crate::editor_settings::WindowPrefs,
    /// Предпочтительный выход звука (применяется при следующем запуске).
    pub audio_output_device: Option<String>,
    /// Список выходов, обновляемый App вне отрисовки UI.
    pub audio_output_devices: Option<Result<Vec<String>, String>>,
    pub audio_output_active: Option<String>,
    pub audio_output_refresh: bool,
    /// Живое окно приложения (сеется в resumed после create_window):
    /// рантайм-переключение режима окна из секции «Окно» окна «Настройки»
    /// (window_mode::apply_window_mode мутирует окно; мутации — только с
    /// главного потока, панели egui живут на нём). None — headless-тесты.
    pub window: Option<std::sync::Arc<winit::window::Window>>,
    /// Рабочая копия `EditorSettings.editor_cam` (скорость/сенса свободной
    /// камеры): сеется из настроек при старте редактора (app.rs), правится
    /// окном «Настройки», забирается sync_settings на выходе.
    pub editor_cam: crate::editor_settings::EditorCamPrefs,
    /// Прямоугольники плавающих окон по заголовку (этап 39e): захват из
    /// FloatOutcome.shown каждый кадр; применение — default_pos/default_size
    /// при первом открытии за сессию (egui-состояние приоритетнее).
    pub float_rects: std::collections::BTreeMap<String, [f32; 4]>,
    /// Прикрепление окон к сторонам экрана (этап 29): true — док-панель
    /// своей стороны, false — плавающее окно. Пары к `*_open` выше.
    pub main_docked: bool,
    pub history_docked: bool,
    pub anim_docked: bool,
    /// «Консоль» прикреплена правым доком; false — плавающее окно
    /// (дефолт, как у истории/частиц).
    pub console_docked: bool,
    /// Состояние вида консоли (фильтры по уровням, поиск, автопрокрутка):
    /// session-only, в настройки не пишется.
    pub console: crate::console::ConsoleViewState,
    /// Прикрепление плавающих окон, у которых флаг открытости живёт здесь
    /// (панели/редакторы графов держат его в своих структурах).
    pub shader_editor_docked: bool,
    pub behavior_editor_docked: bool,
    pub ui_editor_docked: bool,
    /// Сетка земли (этап 24a): показ в редакторе и шаг — он же шаг снапа
    /// переноса (Ctrl). В Play сетка не рисуется.
    pub show_grid: bool,
    pub grid_step: f32,
    /// Режим Ctrl-привязки переноса: по сетке (шаг) или по точкам — вершина
    /// перетаскиваемого к ближайшей вершине чужого инстанса (Unity V-drag).
    /// Пишется в настройки вьюпорта.
    pub snap_mode: super::gizmo::SnapMode,
    /// Режим осей гизмо (40b): false — мировые, true — локальные (хоткей X,
    /// как в Unity/Blender). Runtime-состояние, в настройки не пишется.
    pub gizmo_local: bool,
    /// Режим гизмо (Q/W/E/R как в Godot): какие группы ручек показаны.
    /// Runtime-состояние, в настройки не пишется.
    pub gizmo_mode: super::gizmo::GizmoMode,
    /// Активный инструмент вьюпорта (П5b): Select — прежние жесты выбора
    /// (P переключает), Brush — кисть vertex paint, Grass — кисть
    /// расселения травы (Э1, G).
    pub tool: Tool,
    /// Настройки кисти (П5b): цвет/радиус/жёсткость/интенсивность/режим.
    /// Session-only (в настройки редактора не пишется).
    pub brush: BrushSettings,
    /// Активный мазок кисти (П5b): None — жеста нет. Живёт с ЛКМ-пресса
    /// до отпускания; снепшот «было» копится внутри.
    pub(crate) brush_drag: Option<BrushDrag>,
    /// Счётчик жестов кисти (П5b): у каждого ЛКМ-пресса свой id — undo
    /// сливает мазки одного жеста в одну команду.
    pub brush_gesture: u64,
    /// Настройки кисти расселения (Э1+Э7): радиус/режим/плотности кисти.
    /// Session-only. Числа типа (плотность/спейсинг/наклон) — на слое.
    pub grass: super::grass_brush::GrassSettings,
    /// Выделенные слои расселения (Э7): индексы в виртуальном списке окна
    /// [«Трава» если есть grass:] ++ слои scatter-хоста. Кисть красит ВСЕ
    /// выделенные (мультивыбор, паритет UE Foliage); первый — primary
    /// (per-mesh секции окна правят его). Пусто — fallback на слой 0.
    /// Клампится по выделенному объекту.
    pub scatter_selected: Vec<usize>,
    /// Поисковая строка сетки слоёв окна «Расселение». Session-only.
    pub scatter_search: String,
    pub selected_scatter_field: Option<u64>,
    pub scatter_staged_meshes: std::collections::HashSet<(String, u64, u32)>,
    /// Мировой радиус кисти рассеивания последнего кадра прицела, м
    /// (0 — прицел не рисовался): живой readout «≈ N м» в окне.
    pub grass_world_radius_m: f32,
    /// Активные мазки рассеивания (Э1): по одному на выделенный слой
    /// (мультивыбор — см. `scatter_selected`); пусто — жеста нет. Точки
    /// жеста копятся внутри (undo-команда — на отпускании).
    pub(crate) grass_drags: Vec<super::grass_brush::GrassDrag>,
    /// Счётчик жестов рассеивания (Э1): свой id у каждого ЛКМ-пресса.
    pub grass_gesture: u64,
    /// Кэш масок шума расселения (порт textureForScaling): путь → маска.
    /// Ошибка декода кэшируется как None — предупреждение один раз, дабы
    /// идут с множителем 1. Session-only, перезапуск редактора перечитывает.
    pub scatter_noise_cache:
        std::collections::HashMap<String, Option<std::sync::Arc<crate::scatter_noise::NoiseMask>>>,
    /// Панель «Анимация» (этап 13d): выбранный скин-объект (индекс) и
    /// длительность фейдов кнопок.
    pub anim_object: Option<usize>,
    /// Source actor index for animation retarget baking.
    pub anim_retarget_source: Option<usize>,
    /// Manual (target bone -> source bone) retarget overrides.
    pub anim_retarget_overrides: BTreeMap<String, String>,
    pub anim_fade: f32,
    /// Панель «Анимация» (этап 31d): клип, чьи события редактируются.
    pub anim_events_clip: Option<usize>,
    /// Состояние редактора анимации (этап 53): выбор треков/кривых/ключа,
    /// окно таймлайна, жест drag'а для merge_push.
    pub anim_editor: crate::anim_editor::AnimEditorState,
    /// Редактор кривой/градиента .gecv: открыт ли и какой ассет (rel).
    /// Открывается двойным кликом по тайлу или кнопкой «✎» пикера частиц.
    pub curve_editor_open: bool,
    pub curve_editing: Option<String>,
    /// Прикрепление редактора кривой (правый док; false — плавающее окно).
    pub curve_docked: bool,
    /// .gecv, чья ленивая загрузка провалилась (файл отсутствует/битый) —
    /// чтобы инспектор частиц не дёргал диск и не спамил warn каждый кадр.
    /// Сессионный; появление файла до перезапуска не отслеживается.
    pub curve_load_failed: std::collections::HashSet<String>,
    /// Ошибка particle `.gmat → .gsg` для инспектора; session-only.
    pub particle_graph_diagnostic: Option<ParticleGraphDiagnostic>,
    /// Черновик редактора кривой: рабочая копия ассета (правки идут сюда,
    /// «Сохранить» пишет на диск). `curve_draft_rel` — ассет черновика;
    /// смена `curve_editing` перечитывает черновик с диска.
    pub curve_draft: Option<crate::curve::CurveAsset>,
    pub curve_draft_rel: Option<String>,
    /// Текст последнего сохранённого состояния (для «● не сохранено»).
    pub curve_saved_text: Option<String>,
    /// Окно «Ввод» (карта ввода .geim): открыт ли и прикреплён ли.
    pub input_window_open: bool,
    pub input_window_docked: bool,
    /// Окно «Навмеш» (.genav): параметры агента, запекание, статистика.
    pub navmesh_window_open: bool,
    pub navmesh_window_docked: bool,
    /// Окно «Расселение» (Э1+Э7): настройки кисти и слоёв scatter-хоста.
    /// Инструмент-окно: гейтится Tool::Scatter, крестик уводит в Select.
    /// Открытость и активный Tool переживают перезапуск через UiPrefs.
    pub scatter_window_open: bool,
    pub scatter_window_docked: bool,
    /// Окно «НЛА» (.genla): открыт ли, прикреплён ли и какой ассет (rel).
    /// Открывается двойным кликом по тайлу .genla, переживает перезапуск.
    pub nla_window_open: bool,
    pub nla_window_docked: bool,
    pub nla_editing: Option<String>,
    /// Черновик окна «НЛА»: рабочая копия ассета (правки идут сюда,
    /// «Сохранить» пишет на диск и перечитывает в мир). `nla_draft_rel` —
    /// ассет черновика; смена `nla_editing` перечитывает черновик с диска.
    pub nla_draft: Option<graphon_render::nla::NlaAsset>,
    pub nla_draft_rel: Option<String>,
    /// Текст последнего сохранённого состояния (для «● не сохранено»).
    pub nla_saved_text: Option<String>,
    /// Состояние редактора: выбор (дорожка/стрип), плейхед, проигрывание.
    pub nla_editor: crate::nla_editor::NlaEditorState,
    /// Окно «Анимационная машина» (.geam): открыт ли, прикреплён ли и какой
    /// ассет (rel). Открывается двойным кликом по тайлу .geam и переживает
    /// перезапуск через UiPrefs.
    pub machine_window_open: bool,
    pub machine_window_docked: bool,
    pub machine_editing: Option<String>,
    /// Черновик окна «Анимационная машина»: рабочая копия ассета (правки
    /// идут сюда, «Сохранить» пишет на диск и перечитывает в мир).
    /// `machine_draft_rel` — ассет черновика; смена `machine_editing`
    /// перечитывает черновик с диска.
    pub machine_draft: Option<crate::anim_machine::MachineAsset>,
    pub machine_draft_rel: Option<String>,
    /// Текст последнего сохранённого состояния (для «● не сохранено»).
    pub machine_saved_text: Option<String>,
    /// Окно «Последовательность» (.geseq): таймлайн сцены. Черновик/сейв —
    /// как у «Анимационной машины»; превью-снимок живёт в `sequence_preview`.
    pub sequence_open: bool,
    pub sequence_docked: bool,
    pub sequence_editing: Option<String>,
    pub sequence_draft: Option<crate::sequence::SequenceAsset>,
    pub sequence_draft_rel: Option<String>,
    pub sequence_saved_text: Option<String>,
    pub sequence_editor: crate::sequence_editor::SequenceEditorState,
    /// Снимок мира до превью-скраббинга (восстанавливается на ■/закрытии).
    pub sequence_preview: Option<crate::sequence_editor::SequencePreview>,
    /// Этап I: режим визуального графа и session-only раскладка/выбор.
    pub machine_graph_mode: bool,
    pub machine_graph_positions: std::collections::HashMap<String, egui::Pos2>,
    pub machine_graph_selected: Option<usize>,
    pub machine_graph_selected_state: Option<usize>,
    /// Черновик параметров запекания (не персистится; дефолт — конфиг).
    pub navmesh_config: crate::nav::NavBakeConfig,
    /// Результат последнего запекания (окно показывает под кнопкой):
    /// статистика или ошибка.
    pub navmesh_last_bake: Option<Result<NavmeshBakeStats, String>>,
    /// Статус авторской правки off-mesh связей (окно «Навмеш»): сообщение
    /// об успехе или ошибке записи `.genav`.
    pub navmesh_link_status: Option<Result<String, String>>,
    /// Результат последнего запекания объёма проб (секция «Объём проб»
    /// узла «Мир» показывает под кнопкой): статистика или ошибка — по имени
    /// вольюма (мультивольюмы, этап 2). Параметры бейка — в записи вольюма
    /// (world.probe_volumes[i].bake, .ges settings.probe_volumes).
    pub probe_last_bake:
        std::collections::HashMap<String, Result<crate::probes::ProbeBakeStats, String>>,
    /// Идущее запекание в потоке (этап 4): секция «Объём проб» рисует
    /// прогресс и забирает результат на кадре (пишет .gepv, привязывает
    /// к вольюму). Пока Some — кнопка «Запечь» выключена.
    pub probe_bake: Option<crate::probes::ProbeBakeJob>,
    /// Выбранный в секции «Объём проб» вольюм (индекс в world.probe_volumes;
    /// панель клампит на длину списка каждый кадр).
    pub probe_selected: usize,
    /// Идущий бейк кубмапы reflection-пробы (этап В плана «отражения
    /// объектами сцены»): инспектор ноды шлёт запрос рендер-потоку
    /// (Job::Frame.probe_bake) и забирает пиксели из канала на кадре.
    /// Как и бейк APV, сам бейк не undoable (пишет файл); undoable —
    /// только привязка rel к ноде.
    pub probe_cube_bake: Option<ProbeCubeBake>,
    /// Якорь выделения: туманный объём (нода kind: fog_volume, как
    /// пост-вольюм — лист иерархии).
    pub selected_fog_volume: Option<usize>,
    /// Якорь выделения: reflection-проба (нода kind: reflection_probe,
    /// лист иерархии).
    pub selected_reflection_probe: Option<usize>,
    /// Режим окна: false — «Ребиндинг» (per-user оверрайды), true —
    /// «Правка карты» (ассет через черновик).
    pub input_edit_mode: bool,
    /// Цель живого захвата привязки (клавиша/кнопка/колесо → сюда).
    /// Живёт в сессии: app.rs перехватывает ввод, пока Some.
    pub input_capture: Option<crate::input_window::CaptureTarget>,
    /// Ребинды редакторских хоткеев (editor_hotkeys): рабочая копия
    /// секции `hotkeys:` настроек — сюда сидится при старте редактора,
    /// сливается обратно в sync_settings. Пустой Vec у действия = отвязано.
    pub hotkey_rebinds: crate::editor_hotkeys::Rebinds,
    /// Цель живого захвата аккорда хоткея (окно «Настройки» → «Горячие
    /// клавиши»): следующий аккорд уйдёт в hotkey_rebinds. Как input_capture,
    /// но пишет не .geim-оверрайды, а эту карту.
    pub hotkey_capture: Option<crate::editor_hotkeys::HotkeyCaptureTarget>,
    /// Поисковый фильтр секции «Горячие клавиши».
    pub hotkey_filter: String,
    /// Черновик «Правки карты» (как curve_draft для .gecv).
    pub input_draft: Option<crate::input_map::InputMapAsset>,
    pub input_draft_rel: Option<String>,
    /// Поля добавления действия/оси в черновик.
    pub input_new_action: String,
    pub input_new_axis: String,
    /// Индекс ссылок ассетов (этап 15f) — «Используется в…» браузера.
    /// Rebuildable: пересобирается лениво при refs_dirty.
    pub refs: crate::refs_index::RefsIndex,
    /// Индекс ссылок устарел (импорт, вотчер, старт) — пересобрать лениво.
    pub refs_dirty: bool,
    /// Фоновая сборка игры (Б4): монитор читает панель «Сборка» окна
    /// «Проект» каждый кадр; ручка отмены — внутри монитора (поток сам
    /// её освобождает на терминальном статусе).
    pub build: std::sync::Arc<std::sync::Mutex<crate::build::job::BuildMonitor>>,
}

/// Бейк кубмапы reflection-пробы (этап В): нода + слот снапшота кадра
/// заказа + канал ответа рендер-потока. `tx` Some — запрос ещё не ушёл
/// (app.rs приложит к ближайшему Job::Frame).
pub(crate) struct ProbeCubeBake {
    /// Нода пробы (стабильный id) — запись ассета привяжется к ней.
    pub node: u64,
    /// Слот куб-кэша = индекс ноды в активном списке снапшота кадра.
    pub slot: usize,
    pub tx: Option<std::sync::mpsc::Sender<Result<Vec<u8>, String>>>,
    pub rx: std::sync::mpsc::Receiver<Result<Vec<u8>, String>>,
}

/// Запись буфера копипаста (этап 25a): выделение бывает смешанным —
/// буфер хранит авторские формы всех пулов. id при вставке новые,
/// parent — в корень.
pub(crate) enum CopiedEntity {
    Object(crate::scene::SceneObject),
    Audio(crate::world::AudioEmitter),
    Group(crate::scene::SceneGroup),
    Camera(crate::scene::SceneCameraNode),
    PostVolume(crate::scene::ScenePostVolume),
    FogVolume(crate::scene::SceneFogVolume),
    ReflectionProbe(crate::scene::SceneReflectionProbeNode),
}

impl EditorSession {
    /// Краткий тост (successfully spawned / saved / imported): кап и TTL
    /// внутри [`crate::toast::Toast::push`]. Логи остаются для отчётности.
    pub fn add_toast(&mut self, kind: crate::toast::Kind, text: impl Into<String>) {
        crate::toast::Toast::push(&mut self.toasts, kind, text);
    }

    /// Забрать очередь превью трим-региона (панель поведения → app).
    pub fn take_behavior_sound_preview(&mut self) -> Vec<(String, f32, f32)> {
        std::mem::take(&mut self.behavior_sound_preview)
    }

    /// Выделение могло указывать за пределы после структурных команд.
    pub(crate) fn sync_selection(&mut self, world: &World) {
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
        if self
            .selected_camera
            .is_some_and(|i| i >= world.cameras.len())
        {
            self.selected_camera = None;
        }
        if self.selected_light.is_some_and(|i| i >= world.lights.len()) {
            self.selected_light = None;
        }
        if self
            .selected_emitter
            .is_some_and(|i| i >= world.emitters.len())
        {
            self.selected_emitter = None;
        }
        if self
            .selected_particles
            .is_some_and(|i| i >= world.particles.len())
        {
            self.selected_particles = None;
        }
        if self.selected_decal.is_some_and(|i| i >= world.decals.len()) {
            self.selected_decal = None;
        }
        if self
            .selected_post_volume
            .is_some_and(|i| i >= world.post_volumes.len())
        {
            self.selected_post_volume = None;
        }
        if self
            .selected_fog_volume
            .is_some_and(|i| i >= world.fog_volume_nodes.len())
        {
            self.selected_fog_volume = None;
        }
        if self
            .selected_reflection_probe
            .is_some_and(|i| i >= world.reflection_probe_nodes.len())
        {
            self.selected_reflection_probe = None;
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
            EntitySlot::PostVolume(i) => self.selected_post_volume == Some(i),
            EntitySlot::FogVolume(i) => self.selected_fog_volume == Some(i),
            EntitySlot::ReflectionProbe(i) => self.selected_reflection_probe == Some(i),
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
    /// клика по мешу). Замкнутые сущности отказывают (как в Unity);
    /// удачный выбор просит «Иерархию» проскроллить строку в видимость.
    pub fn select_entity_slot(&mut self, world: &World, slot: EntitySlot) {
        if let Some(id) = world.get_entity(slot).map(|v| v.id()) {
            if self.locked.contains(&id) {
                return;
            }
            self.reveal_entity = Some(id);
        }
        self.clear_entity_selection();
        match slot {
            EntitySlot::Object(i) => self.selected = Some(i),
            EntitySlot::Group(i) => self.selected_group = Some(i),
            EntitySlot::Camera(i) => self.selected_camera = Some(i),
            EntitySlot::Light(i) => self.selected_light = Some(i),
            EntitySlot::Emitter(i) => self.selected_emitter = Some(i),
            EntitySlot::Particles(i) => self.selected_particles = Some(i),
            EntitySlot::Decal(i) => self.selected_decal = Some(i),
            EntitySlot::PostVolume(i) => self.selected_post_volume = Some(i),
            EntitySlot::FogVolume(i) => self.selected_fog_volume = Some(i),
            EntitySlot::ReflectionProbe(i) => self.selected_reflection_probe = Some(i),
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
        self.selected_post_volume = None;
        self.selected_fog_volume = None;
        self.selected_reflection_probe = None;
        self.selected_world = false;
        self.spline_drag = None;
    }

    /// Сохранённый прямоугольник плавающего окна [x, y, w, h] (39e).
    pub fn float_rect_of(&self, title: &str) -> Option<[f32; 4]> {
        self.float_rects.get(title).copied()
    }

    /// Захват прямоугольника показанного плавающего окна (39e).
    pub(crate) fn capture_float_rect(&mut self, title: &str, rect: egui::Rect) {
        self.float_rects.insert(
            title.to_string(),
            [rect.left(), rect.top(), rect.width(), rect.height()],
        );
    }

    /// Тумблер окна шейдер-графа (рельса окон / Ctrl+G): включение без
    /// ассета — новый граф; выключение при несохранённых правках — в
    /// страж закрытия ([`Self::request_shader_panel_close`]).
    pub fn toggle_shader_panel(&mut self) {
        if self.shader_editor_open {
            self.request_shader_panel_close();
        } else {
            self.shader_editor_open = true;
            if self.shader_editing.is_none() {
                // Без ассета — новый граф (как Ctrl+G).
                self.shader_editing = Some(String::new());
            }
        }
    }

    /// Запрос закрытия панели шейдер-графа: при несохранённых правках
    /// окно держится открытым до решения модалки-стража
    /// (windows.rs `shader_guard_ui`), иначе закрывается сразу.
    pub fn request_shader_panel_close(&mut self) {
        if self.shader_panel.dirty {
            self.shader_close_pending = true;
        } else {
            self.shader_editor_open = false;
        }
    }

    /// Выбор узла «Мир» (этап 39): якорь на глобальные настройки сцены.
    pub fn select_world(&mut self) {
        self.clear_entity_selection();
        self.selected_world = true;
    }

    /// Выбран ли узел «Мир» (диспетчер «Параметров», подсветка строки).
    pub fn world_selected(&self) -> bool {
        self.selected_world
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
            .or_else(|| {
                self.selected_post_volume
                    .filter(|i| *i < world.post_volumes.len())
                    .map(EntitySlot::PostVolume)
            })
            .or_else(|| {
                self.selected_fog_volume
                    .filter(|i| *i < world.fog_volume_nodes.len())
                    .map(EntitySlot::FogVolume)
            })
            .or_else(|| {
                self.selected_reflection_probe
                    .filter(|i| *i < world.reflection_probe_nodes.len())
                    .map(EntitySlot::ReflectionProbe)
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
    pub fn open_context_menu(&mut self, world: &World, pos: (f32, f32), win_px: (u32, u32)) {
        let target = self.icon_hit_at(pos).or_else(|| {
            let probe = world.probe(pos, win_px, FOV_DEG, NEAR, FAR);
            probe.hit.then_some(EntitySlot::Object(probe.object_index))
        });
        self.pending_context_menu = Some((pos, target));
    }

    /// Слот сущности по стабильному id: поиск по всем пулам. id глобально
    /// уникальны (этап 14a) — тегирование не нужно.
    /// Слот сущности по стабильному id — все семь пулов (40e: листья 39c
    /// стали полноценными сущностями выбора: shift-клик, рамка, якорь).
    pub(crate) fn entity_slot_of_id(world: &World, id: u64) -> Option<EntitySlot> {
        if let Some(i) = world.instances.iter().position(|o| o.id == id) {
            return Some(EntitySlot::Object(i));
        }
        if let Some(i) = world.groups.iter().position(|g| g.id == id) {
            return Some(EntitySlot::Group(i));
        }
        if let Some(i) = world.cameras.iter().position(|c| c.id == id) {
            return Some(EntitySlot::Camera(i));
        }
        if let Some(i) = world.lights.iter().position(|l| l.id == id) {
            return Some(EntitySlot::Light(i));
        }
        if let Some(i) = world.emitters.iter().position(|e| e.id == id) {
            return Some(EntitySlot::Emitter(i));
        }
        if let Some(i) = world.particles.iter().position(|p| p.id == id) {
            return Some(EntitySlot::Particles(i));
        }
        world
            .decals
            .iter()
            .position(|d| d.id == id)
            .map(EntitySlot::Decal)
            .or_else(|| {
                world
                    .post_volumes
                    .iter()
                    .position(|v| v.id == id)
                    .map(EntitySlot::PostVolume)
            })
            .or_else(|| {
                world
                    .fog_volume_nodes
                    .iter()
                    .position(|v| v.id == id)
                    .map(EntitySlot::FogVolume)
            })
            .or_else(|| {
                world
                    .reflection_probe_nodes
                    .iter()
                    .position(|v| v.id == id)
                    .map(EntitySlot::ReflectionProbe)
            })
    }

    /// Замкнута ли сущность по слоту (замок «Иерархии»).
    pub fn is_locked_slot(&self, world: &World, slot: EntitySlot) -> bool {
        world
            .get_entity(slot)
            .map_or(false, |v| self.locked.contains(&v.id()))
    }

    /// Замкнут ли якорь выделения (любое из девяти полей).
    pub(crate) fn anchor_locked(&self, world: &World) -> bool {
        self.anchor_slot(world)
            .map_or(false, |slot| self.is_locked_slot(world, slot))
    }

    /// id якоря любого из семи типов — для toggle и box-select.
    pub(crate) fn anchor_id(&self, world: &World) -> Option<u64> {
        self.anchor_slot(world)
            .and_then(|slot| world.get_entity(slot).map(|v| v.id()))
    }

    /// Слоты всех выделенных сущностей (этап 25a): якорь любого типа +
    /// мультиселект, валидные, без дублей. Порядок: якорь, затем мультиселект.
    pub(crate) fn selected_entity_slots(&self, world: &World) -> Vec<EntitySlot> {
        let mut out: Vec<EntitySlot> = Vec::new();
        let mut seen: Vec<u64> = Vec::new();
        fn add(out: &mut Vec<EntitySlot>, seen: &mut Vec<u64>, slot: EntitySlot, id: u64) {
            if !seen.contains(&id) {
                seen.push(id);
                out.push(slot);
            }
        }
        if let Some(i) = self.selected.filter(|i| *i < world.instances.len()) {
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
        if let Some(i) = self
            .selected_post_volume
            .filter(|i| *i < world.post_volumes.len())
        {
            let id = world.post_volumes[i].id;
            add(&mut out, &mut seen, EntitySlot::PostVolume(i), id);
        }
        if let Some(i) = self
            .selected_fog_volume
            .filter(|i| *i < world.fog_volume_nodes.len())
        {
            let id = world.fog_volume_nodes[i].id;
            add(&mut out, &mut seen, EntitySlot::FogVolume(i), id);
        }
        if let Some(i) = self
            .selected_reflection_probe
            .filter(|i| *i < world.reflection_probe_nodes.len())
        {
            let id = world.reflection_probe_nodes[i].id;
            add(&mut out, &mut seen, EntitySlot::ReflectionProbe(i), id);
        }
        // Листья (39): свет/эмиттер/частицы/декаль в общих операциях
        // (удаление/дубль мультиселектом).
        if let Some(i) = self.selected_light.filter(|i| *i < world.lights.len()) {
            let id = world.lights[i].id;
            add(&mut out, &mut seen, EntitySlot::Light(i), id);
        }
        if let Some(i) = self.selected_emitter.filter(|i| *i < world.emitters.len()) {
            let id = world.emitters[i].id;
            add(&mut out, &mut seen, EntitySlot::Emitter(i), id);
        }
        if let Some(i) = self
            .selected_particles
            .filter(|i| *i < world.particles.len())
        {
            let id = world.particles[i].id;
            add(&mut out, &mut seen, EntitySlot::Particles(i), id);
        }
        if let Some(i) = self.selected_decal.filter(|i| *i < world.decals.len()) {
            let id = world.decals[i].id;
            add(&mut out, &mut seen, EntitySlot::Decal(i), id);
        }
        for id in &self.extra_selected {
            if let Some(slot) = Self::entity_slot_of_id(world, *id) {
                add(&mut out, &mut seen, slot, *id);
            }
        }
        out
    }

    /// Объединённые bounds выделения для фокуса камеры (F): сферы всех
    /// выделенных сущностей (якорь + мультиселект). Пустое выделение —
    /// None; один элемент — его собственная сфера; несколько — центроид
    /// и радиус, покрывающий все сферы.
    pub(crate) fn selection_focus_bounds(&self, world: &World) -> Option<(Vec3, f32)> {
        let spheres: Vec<(Vec3, f32)> = self
            .selected_entity_slots(world)
            .iter()
            .filter_map(|slot| world.slot_focus_bounds(*slot))
            .collect();
        match spheres.len() {
            0 => None,
            1 => Some(spheres[0]),
            _ => {
                let center =
                    spheres.iter().fold(Vec3::ZERO, |acc, (c, _)| acc + *c) / spheres.len() as f32;
                let radius = spheres
                    .iter()
                    .map(|(c, r)| (*c - center).length() + *r)
                    .fold(0.0f32, f32::max);
                Some((center, radius))
            }
        }
    }

    /// Shift-клик по объекту: добавить/убрать из мультиселекта. Якорь
    /// (гизмо, «Параметры») не трогается; мультиселект собирается вокруг
    /// якоря любого типа (этап 25a).
    pub fn toggle_extra(&mut self, world: &World, idx: usize) {
        let Some(id) = world.instances.get(idx).map(|o| o.id) else {
            return;
        };
        self.toggle_extra_id(world, id);
    }

    /// Shift-клик по сущности любого типа (этап 25a): добавить/убрать id
    /// в мультиселекте. Якорь и его id не трогаются. Замок — отказ.
    pub fn toggle_extra_id(&mut self, world: &World, id: u64) {
        if Self::entity_slot_of_id(world, id).is_none()
            || self.anchor_id(world) == Some(id)
            || self.locked.contains(&id)
        {
            return;
        }
        if let Some(p) = self.extra_selected.iter().position(|x| *x == id) {
            self.extra_selected.remove(p);
        } else {
            self.extra_selected.push(id);
        }
    }

    /// Переякорить выделение на сущность по id (любой тип).
    pub(crate) fn set_anchor_by_id(&mut self, world: &World, id: u64) {
        if let Some(slot) = Self::entity_slot_of_id(world, id) {
            self.select_entity_slot(world, slot);
        }
    }

    /// Shift-клик по строке иерархии: диапазон от якоря до target по порядку
    /// видимых строк (DFS иерархии). Якорь не трогаем; мультиселект ЗАМЕНЯЕТСЯ
    /// видимыми строками между якорем и target включительно (минус сам якорь).
    /// Якоря нет или он вне видимого списка (фильтр/сворачивание) — target
    /// становится новым якорем, мультиселект сбрасывается.
    pub fn select_range_to(&mut self, world: &World, order: &[u64], target: u64) {
        let Some(anchor) = self.anchor_id(world) else {
            self.set_anchor_by_id(world, target);
            self.extra_selected.clear();
            return;
        };
        if anchor == target {
            return;
        }
        let (Some(ai), Some(ti)) = (
            order.iter().position(|id| *id == anchor),
            order.iter().position(|id| *id == target),
        ) else {
            self.set_anchor_by_id(world, target);
            self.extra_selected.clear();
            return;
        };
        let (lo, hi) = if ai < ti { (ai, ti) } else { (ti, ai) };
        self.extra_selected = order[lo..=hi]
            .iter()
            .copied()
            .filter(|id| *id != anchor && !self.locked.contains(id))
            .collect();
    }
}

impl EditorSession {
    pub(crate) fn wire_presentation(&self) -> crate::editor_settings::WirePresentation {
        crate::editor_settings::WirePresentation {
            routing: self.wire_routing,
            typed: self.wire_typed,
            arrows: self.wire_arrows,
        }
    }

    /// Снапшот состояния панелей/окон в UiPrefs для сохранения при выходе.
    pub fn ui_snapshot(&self) -> crate::editor_settings::UiPrefs {
        let picker = self.texture_picker_prefs.snapshot();
        crate::editor_settings::UiPrefs {
            wire_routing: self.wire_routing,
            wire_typed: self.wire_typed,
            wire_arrows: self.wire_arrows,
            workspace_dock: self.workspace_dock.snapshot(),
            texture_picker_bounds: picker.bounds,
            texture_picker_icon_size: picker.icon_size,
            blue_noise: self
                .blue_noise_generator
                .as_ref()
                .map(|w| w.snapshot(true))
                .or_else(|| self.browser.settings.ui.blue_noise.clone()),
            visible: self.visible,
            main_open: self.main_open,
            history_open: self.history_open,
            console_open: self.console_open,
            anim_open: self.anim_open,
            browser_open: self.browser.open,
            details_open: self.details.open,
            outliner_open: self.outliner.open,
            shader_editor_open: self.shader_editor_open,
            shader_editing: self.shader_editing.clone(),
            behavior_editor_open: self.behavior_editor_open,
            behavior_editing: self.behavior_editing.clone(),
            ui_editor_open: self.ui_editor_open,
            ui_editor_docked: self.ui_editor_docked,
            ui_tabs: self.ui_tabs.clone(),
            ui_editing: self.ui_editing.clone(),
            render_graph_open: self.render_graph_open,
            profiler_open: self.profiler_open,
            profiler_docked: self.profiler_docked,
            audio_mixer_open: self.audio_mixer_open,
            audio_mixer_docked: self.audio_mixer_docked,
            curve_editor_open: self.curve_editor_open,
            curve_editing: self.curve_editing.clone(),
            curve_docked: self.curve_docked,
            input_window_open: self.input_window_open,
            input_window_docked: self.input_window_docked,
            navmesh_window_open: self.navmesh_window_open,
            navmesh_window_docked: self.navmesh_window_docked,
            nla_window_open: self.nla_window_open,
            nla_window_docked: self.nla_window_docked,
            nla_editing: self.nla_editing.clone(),
            machine_window_open: self.machine_window_open,
            machine_window_docked: self.machine_window_docked,
            machine_editing: self.machine_editing.clone(),
            sequence_open: self.sequence_open,
            sequence_docked: self.sequence_docked,
            sequence_editing: self.sequence_editing.clone(),
            tool: self.tool.key().to_string(),
            scatter_window_open: self.scatter_window_open,
            scatter_window_docked: self.scatter_window_docked,
            settings_open: self.settings_open,
            project_open: self.project_open,
            project_docked: self.project_docked,
            details_docked: self.details.docked,
            outliner_docked: self.outliner.docked,
            browser_docked: self.browser.docked,
            browser_dock_height: self.browser.dock_height,
            main_docked: self.main_docked,
            history_docked: self.history_docked,
            console_docked: self.console_docked,
            anim_docked: self.anim_docked,
            shader_editor_docked: self.shader_editor_docked,
            behavior_editor_docked: self.behavior_editor_docked,
            outliner_search: self.outliner.search_str().to_string(),
            outliner_expanded: self.outliner.expanded_vec(),
            details_tab: self.details.tab.key().to_string(),
            details_category: (self.details.category != crate::details::InspectorCategory::All)
                .then(|| self.details.category.key().to_string()),
            browser_cwd: self.browser.cwd_rel().to_string(),
            browser_search: self.browser.search_str().to_string(),
            browser_expanded: self.browser.expanded_vec(),
            browser_filters: self.browser.filters,
            browser_view: self.browser.view.key().to_string(),
            recent_scenes: self.recent_scenes.clone(),
            float_rects: self.float_rects.clone(),
            ribbon_collapsed: self.ribbon.collapsed,
            ribbon_tab: self.ribbon.tab.key().to_string(),
        }
    }

    /// Снапшот вьюпорта (сетка, значки, фрустумы, оси гизмо, HUD).
    pub fn viewport_snapshot(&self) -> crate::editor_settings::ViewportPrefs {
        crate::editor_settings::ViewportPrefs {
            show_grid: self.show_grid,
            grid_step: self.grid_step,
            snap_mode: self.snap_mode,
            show_icons: self.show_icons,
            show_icon_labels: self.show_icon_labels,
            show_camera_frustums: self.show_camera_frustums,
            show_skeleton: self.show_skeleton,
            show_colliders: self.show_colliders,
            show_navmesh: self.show_navmesh,
            navmesh_color: self.navmesh_color,
            show_ai_debug: self.show_ai_debug,
            show_probes: self.show_probes,
            gizmo_local: self.gizmo_local,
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
        self.texture_picker_prefs
            .restore(ui.texture_picker_bounds, ui.texture_picker_icon_size);
        self.wire_routing = ui.wire_routing;
        self.wire_typed = ui.wire_typed;
        self.wire_arrows = ui.wire_arrows;
        self.workspace_dock = super::dock_layout::DockLayout::restore(ui.workspace_dock.as_ref());
        self.browser.settings.ui.blue_noise = ui.blue_noise.clone();
        self.blue_noise_generator = ui
            .blue_noise
            .as_ref()
            .filter(|p| p.open)
            .map(crate::blue_noise::ui::WindowState::restore);
        self.visible = ui.visible;
        self.main_open = ui.main_open;
        self.history_open = ui.history_open;
        self.anim_open = ui.anim_open;
        self.settings_open = ui.settings_open;
        self.project_open = ui.project_open;
        self.project_docked = ui.project_docked;
        self.details.open = ui.details_open;
        self.outliner.open = ui.outliner_open;
        self.outliner.set_search_str(ui.outliner_search.clone());
        self.outliner.set_expanded_vec(ui.outliner_expanded.clone());
        // Вкладка «Параметров» (PM3): неизвестный ключ — «Нода».
        self.details.tab = crate::details::PanelTab::from_key(&ui.details_tab);
        self.details.category = crate::details::InspectorCategory::from_key(
            ui.details_category.as_deref().unwrap_or_default(),
        );
        // Режим браузера (значки/список/таблица…) — не «открытость», env-гейт
        // GRAPHON_PANEL его не перекрывает.
        self.browser.view = crate::content_browser::ViewMode::from_key(&ui.browser_view);
        // Прикрепление окон (этап 29) — без env-гейта: GRAPHON_PANEL
        // управляет только открытостью панелей.
        self.details.docked = ui.details_docked;
        self.outliner.docked = ui.outliner_docked;
        self.main_docked = ui.main_docked;
        self.history_docked = ui.history_docked;
        self.anim_docked = ui.anim_docked;
        // Раскладка плавающих окон (39e): как док-флаги — без env-гейта.
        self.float_rects = ui.float_rects.clone();
        // Недавние сцены: порядок осознанный (свежесть), без env-гейта.
        self.recent_scenes = ui.recent_scenes.clone();
        // Ribbon-лента (редизайн панели): свёрнутость и таб — без env-гейта.
        self.ribbon.collapsed = ui.ribbon_collapsed;
        self.ribbon.tab = crate::ribbon::RibbonTab::from_key(&ui.ribbon_tab);
        if !panel_env {
            self.browser.open = ui.browser_open;
            self.browser.docked = ui.browser_docked;
            self.browser.dock_height = ui.browser_dock_height;
            if self.browser.cwd_rel() != ui.browser_cwd {
                self.browser.restore_location(&ui.browser_cwd);
            }
            self.browser.set_search_str(ui.browser_search.clone());
            self.browser.set_expanded_vec(ui.browser_expanded.clone());
            self.browser.filters = ui.browser_filters;
            // Консоль — панельный гейт (смоук-хук GRAPHON_PANEL=console).
            self.console_open = ui.console_open;
            self.console_docked = ui.console_docked;
            self.shader_editor_open = ui.shader_editor_open;
            // В старых настройках open уже мог быть сохранён без документа:
            // восстанавливаем новый граф, иначе show_core сразу закроет окно.
            self.shader_editing = ui
                .shader_editing
                .clone()
                .or_else(|| ui.shader_editor_open.then(String::new));
            self.behavior_editor_open = ui.behavior_editor_open;
            self.behavior_editing = ui
                .behavior_editing
                .clone()
                .or_else(|| ui.behavior_editor_open.then(String::new));
            self.render_graph_open = ui.render_graph_open;
            self.profiler_open = ui.profiler_open;
            self.profiler_docked = ui.profiler_docked;
            self.audio_mixer_open = ui.audio_mixer_open;
            self.audio_mixer_docked = ui.audio_mixer_docked;
            self.curve_editor_open = ui.curve_editor_open;
            self.curve_editing = ui.curve_editing.clone();
            self.curve_docked = ui.curve_docked;
            self.input_window_open = ui.input_window_open;
            self.input_window_docked = ui.input_window_docked;
            self.navmesh_window_open = ui.navmesh_window_open;
            self.navmesh_window_docked = ui.navmesh_window_docked;
            self.nla_window_open = ui.nla_window_open;
            self.nla_window_docked = ui.nla_window_docked;
            self.nla_editing = ui.nla_editing.clone();
            self.machine_window_open = ui.machine_window_open;
            self.machine_window_docked = ui.machine_window_docked;
            self.machine_editing = ui.machine_editing.clone();
            self.sequence_open = ui.sequence_open;
            self.sequence_docked = ui.sequence_docked;
            self.sequence_editing = ui.sequence_editing.clone();
            self.tool = crate::editor::brush::Tool::from_key(&ui.tool);
            self.scatter_window_open = ui.scatter_window_open;
            self.scatter_window_docked = ui.scatter_window_docked;
            self.shader_editor_docked = ui.shader_editor_docked;
            self.behavior_editor_docked = ui.behavior_editor_docked;
            self.ui_editor_open = ui.ui_editor_open;
            self.ui_editor_docked = ui.ui_editor_docked;
            self.ui_tabs = ui.ui_tabs.clone();
            self.ui_editing = ui.ui_editing.clone();
        }
        self.show_grid = vp.show_grid;
        self.grid_step = vp.grid_step;
        self.snap_mode = vp.snap_mode;
        if !icons_env {
            self.show_icons = vp.show_icons;
        }
        self.show_icon_labels = vp.show_icon_labels;
        // Фрустумы (35d) и оси гизмо (40) — без env-гейта.
        self.show_camera_frustums = vp.show_camera_frustums;
        self.show_skeleton = vp.show_skeleton;
        self.show_colliders = vp.show_colliders;
        self.show_navmesh = vp.show_navmesh;
        self.navmesh_color = vp.navmesh_color;
        self.show_ai_debug = vp.show_ai_debug;
        self.show_probes = vp.show_probes;
        self.gizmo_local = vp.gizmo_local;
    }

    /// Запомнить сцену в недавних: свежая первой, без дублей, не более
    /// [`crate::editor_settings::RECENT_SCENES_CAP`]. Пустой путь (сцена не
    /// сохранена) — игнор.
    pub fn push_recent_scene(&mut self, path: &str) {
        if path.is_empty() {
            return;
        }
        self.recent_scenes.retain(|s| s != path);
        self.recent_scenes.insert(0, path.to_string());
        self.recent_scenes
            .truncate(crate::editor_settings::RECENT_SCENES_CAP);
    }

    /// Привязать якорь выделения к цели (ленты ribbon, этап 3 — режим
    /// выбора цели). v2: якорь и цель — сущности ЛЮБОГО типа.
    /// Ошибки и успех — тосты (фидбег вместо молчаливого не-действия);
    /// структурные правки parent в историю не пишутся — как в контекст-меню.
    pub fn attach_anchor_to(&mut self, world: &mut World, target: EntitySlot) {
        let Some(anchor) = self.anchor_slot(world) else {
            self.add_toast(crate::toast::Kind::Error, "Привязка: нет выделения");
            return;
        };
        if anchor == target {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Привязка отменена: цель — сам выделенный объект",
            );
            return;
        }
        let Some(target_id) = world.get_entity(target).map(|v| v.id()) else {
            self.add_toast(crate::toast::Kind::Error, "Привязка: цель не найдена");
            return;
        };
        let res = match anchor {
            EntitySlot::Object(i) => world.set_parent(i, Some(target_id)),
            EntitySlot::Group(i) => world.set_parent_group(i, Some(target_id)),
            EntitySlot::Camera(i) => world.set_parent_camera(i, Some(target_id)),
            EntitySlot::Light(i) => world.set_parent_light(i, Some(target_id)),
            EntitySlot::Emitter(i) => world.set_parent_emitter(i, Some(target_id)),
            EntitySlot::Particles(i) => world.set_parent_particles(i, Some(target_id)),
            EntitySlot::Decal(i) => world.set_parent_decal(i, Some(target_id)),
            EntitySlot::PostVolume(i) => world.set_parent_post_volume(i, Some(target_id)),
            EntitySlot::FogVolume(i) => world.set_parent_fog_volume(i, Some(target_id)),
            EntitySlot::ReflectionProbe(i) => world.set_parent_reflection_probe(i, Some(target_id)),
        };
        match res {
            Ok(()) => {
                // В историю не пишется (осознанно) — но сцена изменилась,
                // страж мультисценности должен спросить «Сохранить?».
                self.mark_dirty();
                let name = world.entity_name(target);
                self.add_toast(crate::toast::Kind::Success, format!("Привязано к «{name}»"));
            }
            Err(e) => {
                log::warn!("{e}");
                self.add_toast(
                    crate::toast::Kind::Error,
                    format!("Привязка не удалась: {e}"),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кривая вспышки: 3 с полная яркость, линейное затухание до нуля
    /// к пятой секунде, дальше — ноль.
    #[test]
    fn surface_flash_intensity_curve() {
        assert_eq!(surface_flash_intensity(0.0), 1.0);
        assert_eq!(surface_flash_intensity(3.0), 1.0);
        assert!((surface_flash_intensity(4.0) - 0.5).abs() < 1e-6);
        assert_eq!(surface_flash_intensity(5.0), 0.0);
        assert_eq!(surface_flash_intensity(12.0), 0.0);
        // Отрицательное (чин monotonic clock) — клампится в полную.
        assert_eq!(surface_flash_intensity(-1.0), 1.0);
    }

    /// Сборка triangle soup: поверхность 0 — первые 3 индекса, вторая —
    /// свой диапазон, за пределами списка / пустой диапазон — None.
    #[test]
    fn surface_flash_verts_follow_surface_range() {
        use graphon_render::mesh::{CpuMesh, MeshLibrary, MeshSurface};
        let mut lib = MeshLibrary::default();
        let v = |x: f32| {
            [
                x,
                x * 2.0,
                x * 3.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.5,
                1.0,
                0.0,
                1.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ]
        };
        let cpu = CpuMesh {
            vertices: vec![v(1.0), v(2.0), v(3.0), v(4.0)],
            indices: vec![0, 2, 1, 1, 2, 3],
        };
        let id = lib.push("two_tris".into(), cpu);
        assert!(lib.replace_full(
            id,
            lib.asset(id).cpu.clone(),
            None,
            None,
            None,
            vec![
                MeshSurface {
                    name: "a".into(),
                    first_index: 0,
                    index_count: 3,
                },
                MeshSurface {
                    name: "b".into(),
                    first_index: 3,
                    index_count: 3,
                },
            ],
            Vec::new(),
            Vec::new(),
        ));
        let asset = lib.asset(id);
        let a = surface_flash_verts(asset, 0).expect("surface 0");
        assert_eq!(a.len(), 9);
        assert_eq!(a.as_slice(), &[1.0, 2.0, 3.0, 3.0, 6.0, 9.0, 2.0, 4.0, 6.0]);
        let b = surface_flash_verts(asset, 1).expect("surface 1");
        assert_eq!(
            b.as_slice(),
            &[2.0, 4.0, 6.0, 3.0, 6.0, 9.0, 4.0, 8.0, 12.0]
        );
        assert!(surface_flash_verts(asset, 2).is_none());
    }
}

//! Настройки редактора вне контента проекта (этапы 15e и 27) — избранное и
//! сохранённые поиски Content Browser, состояние панелей/окон, вьюпорт,
//! геометрия окна ОС и последняя сцена. Аналог Saved Searches Unity (папка
//! Preferences) и favorites Unigine: это пользовательские данные, а не
//! ассеты, поэтому живут вне assets/ — `%APPDATA%\graphon\editor_settings.yaml`
//! (Windows; фолбэк — файл в домашнем каталоге).
//!
//! Загрузка — при старте редактора, сохранение — один раз при штатном выходе
//! (файл крошечный; конкурентной записи нет — UI-поток один).
//! `GRAPHON_SETTINGS=off` выключает чтение и запись (детерминизм смоуков),
//! `GRAPHON_SETTINGS=<путь>` подменяет файл (тесты).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::content_browser::KindFilters;
use crate::editor::SnapMode;

/// Ленивое чтение списка id: исторический формат `outliner_expanded` был
/// списком имён (строки) — отбрасываем их без ошибки, числа берём.
fn de_id_list<'de, D>(d: D) -> Result<Vec<u64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = Vec::<serde_yaml_ng::Value>::deserialize(d)?;
    Ok(raw.iter().filter_map(|v| v.as_u64()).collect())
}

/// Сохранённый поисковый запрос: имя, строка поиска и включённые типы
/// (пустой вектор = все типы).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub struct SavedSearch {
    pub name: String,
    pub query: String,
    #[serde(default)]
    pub kinds: Vec<String>,
}

/// Геометрия окна ОС (этап 27): физический размер и позиция. При
/// развёрнутом окне размер/позиция не обновляются — хранится нормальное
/// (восстановленное) состояние, чтобы «Свернуть в окно» вернуло разумное.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug)]
pub struct WindowPrefs {
    /// Физический размер окна, px.
    #[serde(default = "default_window_size")]
    pub size: [u32; 2],
    /// Физическая позиция левого верхнего угла внешнего окна (None — пускать ОС само).
    #[serde(default)]
    pub pos: Option<[i32; 2]>,
    /// Окно развёрнуто на весь экран.
    #[serde(default)]
    pub maximized: bool,
    /// Нативная рамка ОС вместо кастомного кэпшена (рамлесс + своя
    /// строка заголовка в ленте). Аварийный откат: меняется только
    /// руками в YAML настроек, перезапуск обязателен.
    #[serde(default)]
    pub native_frame: bool,
    /// Режим окна (окно/без рамки/полный экран/эксклюзивный). Меняется
    /// из «Настройки → Окно» и Alt+Enter — применяется мгновенно.
    #[serde(default)]
    pub mode: crate::window_mode::WindowMode,
    /// Выбор видеорежима для эксклюзивного полного экрана
    /// (None — нативное разрешение максимальной частоты).
    #[serde(default)]
    pub video_mode: Option<crate::window_mode::VideoModeSel>,
}

fn default_window_size() -> [u32; 2] {
    // Дублирует INITIAL_SIZE из main.rs (crate::main недоступен из либы).
    [1280, 720]
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self {
            size: default_window_size(),
            pos: None,
            maximized: false,
            native_frame: false,
            mode: Default::default(),
            video_mode: None,
        }
    }
}

/// Presentation only: one preference for all node canvases, never graph data.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireRoutingStyle {
    Manhattan,
    Subway,
    Organic,
    Bus,
    #[default]
    #[serde(other)]
    Spline,
}

/// Copy once per canvas; none of these options belong to a graph asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WirePresentation {
    pub(crate) routing: WireRoutingStyle,
    pub(crate) typed: bool,
    pub(crate) arrows: bool,
}

impl Default for WirePresentation {
    fn default() -> Self {
        Self { routing: WireRoutingStyle::Spline, typed: true, arrows: true }
    }
}

impl WireRoutingStyle {
    pub(crate) const ALL: [Self; 5] = [Self::Spline, Self::Manhattan, Self::Subway, Self::Organic, Self::Bus];

    // Measured in canvas points. egui-snarl applies the canvas zoom.
    pub(crate) fn snarl_style(self) -> egui_snarl::ui::WireStyle {
        use egui_snarl::ui::WireStyle;
        const CORNER_RADIUS: f32 = 6.0;
        match self {
            Self::Spline => WireStyle::Bezier5,
            Self::Organic => WireStyle::Organic,
            Self::Bus => WireStyle::Bus { corner_radius: CORNER_RADIUS },
            Self::Manhattan => WireStyle::AxisAligned { corner_radius: CORNER_RADIUS },
            Self::Subway => WireStyle::Subway { corner_radius: CORNER_RADIUS },
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Spline => "Spline",
            Self::Organic => "Organic",
            Self::Bus => "Bus",
            Self::Manhattan => "Manhattan 90°",
            Self::Subway => "Subway 45°",
        }
    }
}

/// Состояние панелей и окон UI (этапы 27 и 29): флаги открытости,
/// прикрепление окон к сторонам экрана, открытые документы, поиски,
/// раскрытые деревья, фильтры типов. Позиции/размеры плавающих окон egui
/// хранятся в `float_rects` ниже.
// Без Eq: float_rects (39e) несёт f32 — PartialEq достаточно.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct UiPrefs {
    #[serde(default)]
    pub wire_routing: WireRoutingStyle,
    #[serde(default = "default_true")]
    pub wire_typed: bool,
    #[serde(default = "default_true")]
    pub wire_arrows: bool,
    /// Workspace topology; flags and floating geometry below remain authoritative.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::editor::dock_layout::deserialize_workspace"
    )]
    pub(crate) workspace_dock: Option<crate::editor::dock_layout::SavedDockLayout>,
    #[serde(default)]
    pub blue_noise: Option<crate::blue_noise::ui::WindowPrefs>,
    /// Texture picker [left, top, width, height] in viewport-local egui points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_picker_bounds: Option<[f32; 4]>,
    /// Preferred list thumbnail size in egui points, independent of window bounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture_picker_icon_size: Option<f32>,
    /// Весь UI редактора показан (F1).
    #[serde(default = "default_true")]
    pub visible: bool,
    /// Плавающие окна: «GraphonEngine», «История», «Анимация»
    /// («Освещение»/«Звук» удалены в 39d — узел «Мир» в «Иерархии»).
    #[serde(default = "default_true")]
    pub main_open: bool,
    #[serde(default = "default_true")]
    pub history_open: bool,
    #[serde(default = "default_true")]
    pub anim_open: bool,
    /// Окно «Консоль» (Ctrl+`): захват логов — см. crate::console.
    #[serde(default)]
    pub console_open: bool,
    /// Док-панели: Content Browser (Ctrl+B), «Параметры» (Ctrl+I),
    /// «Иерархия» (Ctrl+H).
    #[serde(default)]
    pub browser_open: bool,
    #[serde(default = "default_true")]
    pub details_open: bool,
    #[serde(default = "default_true")]
    pub outliner_open: bool,
    /// Редакторы графов открыты (без загруженного ассета — новый документ).
    #[serde(default)]
    pub shader_editor_open: bool,
    #[serde(default)]
    pub shader_editing: Option<String>,
    #[serde(default)]
    pub behavior_editor_open: bool,
    #[serde(default)]
    pub behavior_editing: Option<String>,
    /// Дизайнер игрового UI (.gui, Этап 2): открытость и прикрепление.
    #[serde(default)]
    pub ui_editor_open: bool,
    #[serde(default)]
    pub ui_editor_docked: bool,
    /// Вкладки дизайнера (2v волна 4): открытые .gui и активная — переживают
    /// рестарт (состояния неактивных не храним, грузятся с диска).
    #[serde(default)]
    pub ui_tabs: Vec<String>,
    #[serde(default)]
    pub ui_editing: Option<String>,
    /// Окно «Конвейер» (render graph).
    #[serde(default)]
    pub render_graph_open: bool,
    /// Окно «Профайлер» (история кадров, CPU/GPU-тайминги): открытость и
    /// прикрепление (смоук-хук GRAPHON_PANEL=profiler сильше настроек).
    #[serde(default)]
    pub profiler_open: bool,
    #[serde(default)]
    pub profiler_docked: bool,
    /// Окно «Микшер» (шины/группы источников звука): открытость и
    /// прикрепление (под гейтом GRAPHON_PANEL, как у профайлера).
    #[serde(default)]
    pub audio_mixer_open: bool,
    #[serde(default)]
    pub audio_mixer_docked: bool,
    /// Редактор кривой .gecv: открытость и прикрепление (под гейтом
    /// GRAPHON_PANEL=curveeditor, как у микшера).
    #[serde(default)]
    pub curve_editor_open: bool,
    #[serde(default)]
    pub curve_editing: Option<String>,
    #[serde(default)]
    pub curve_docked: bool,
    /// Окно «Ввод» (карта ввода .geim, ребиндинг): открытость и
    /// прикрепление (под гейтом GRAPHON_PANEL=input, как у кривой).
    #[serde(default)]
    pub input_window_open: bool,
    #[serde(default)]
    pub input_window_docked: bool,
    /// Окно «Навмеш» (.genav): параметры агента и запекание сетки.
    /// Гейт GRAPHON_PANEL=navmesh (как у «Ввода»).
    #[serde(default)]
    pub navmesh_window_open: bool,
    #[serde(default)]
    pub navmesh_window_docked: bool,
    /// Окна редакторов .genla и .geam: открытость, прикрепление и документ.
    #[serde(default)]
    pub nla_window_open: bool,
    #[serde(default)]
    pub nla_window_docked: bool,
    #[serde(default)]
    pub nla_editing: Option<String>,
    #[serde(default)]
    pub machine_window_open: bool,
    #[serde(default = "default_true")]
    pub machine_window_docked: bool,
    #[serde(default)]
    pub machine_editing: Option<String>,
    #[serde(default)]
    pub sequence_open: bool,
    #[serde(default)]
    pub sequence_docked: bool,
    #[serde(default)]
    pub sequence_editing: Option<String>,
    /// Активный инструмент вьюпорта и состояние окна «Расселение».
    #[serde(default)]
    pub tool: String,
    #[serde(default = "default_true")]
    pub scatter_window_open: bool,
    #[serde(default)]
    pub scatter_window_docked: bool,
    /// Окно «Настройки» редактора (лента «Файл»): рамка окна ОС, вьюпорт,
    /// открытость панелей, каскады теней.
    #[serde(default)]
    pub settings_open: bool,
    /// Окно «Проект»: открытость и прикрепление.
    #[serde(default)]
    pub project_open: bool,
    #[serde(default)]
    pub project_docked: bool,
    /// Прикрепление к стороне экрана (этап 29): true — док-панель, false —
    /// плавающее окно. Три классических дока прикреплены по умолчанию,
    /// бывшие плавающие окна — нет.
    #[serde(default = "default_true")]
    pub details_docked: bool,
    #[serde(default = "default_true")]
    pub outliner_docked: bool,
    #[serde(default = "default_true")]
    pub browser_docked: bool,
    /// Высота закреплённого нижнего Content Browser в points. None у старых
    /// настроек — используется штатный размер DockSpec.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_dock_height: Option<f32>,
    #[serde(default)]
    pub main_docked: bool,
    #[serde(default)]
    pub history_docked: bool,
    #[serde(default)]
    pub anim_docked: bool,
    /// «Консоль» прикреплена правым доком (дефолт — плавающее окно).
    #[serde(default)]
    pub console_docked: bool,
    #[serde(default)]
    pub shader_editor_docked: bool,
    #[serde(default)]
    pub behavior_editor_docked: bool,
    /// Прямоугольники [x, y, w, h] плавающих окон по заголовку (этап 39e):
    /// раскладка панелей переживает перезапуск, как в Unity/UE.
    #[serde(default)]
    pub float_rects: BTreeMap<String, [f32; 4]>,
    /// Поиск и раскрытые узлы дерева «Иерархии» (сортированный список id
    /// сущностей; исторический формат — списком имён, при чтении строки
    /// отбрасываются).
    #[serde(default)]
    pub outliner_search: String,
    #[serde(default, deserialize_with = "de_id_list")]
    pub outliner_expanded: Vec<u64>,
    /// Активная вкладка «Параметров» (PM3): ключ PanelTab — «node»/«physics».
    #[serde(default)]
    pub details_tab: String,
    /// Фильтр вкладки «Нода» для одиночного меша. Старые настройки — без фильтра.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details_category: Option<String>,
    /// Content Browser: папка (rel), поиск, раскрытые узлы, фильтры типов,
    /// режим отображения (ключ content_browser::ViewMode).
    #[serde(default)]
    pub browser_cwd: String,
    #[serde(default)]
    pub browser_search: String,
    #[serde(default)]
    pub browser_expanded: Vec<String>,
    #[serde(default)]
    pub browser_filters: KindFilters,
    #[serde(default)]
    pub browser_view: String,
    /// Недавние сцены (порядок = свежесть, свежая первая, без дублей,
    /// не более [`RECENT_SCENES_CAP`]). Пополняет успешная загрузка и
    /// «Сохранить как»; порядок осознанно не сортируется.
    #[serde(default)]
    pub recent_scenes: Vec<String>,
    /// Ribbon-лента (редизайн панели): свёрнутость и активный таб (ключ
    /// ribbon::RibbonTab). Дефолт — развёрнута, таб «Создать».
    #[serde(default)]
    pub ribbon_collapsed: bool,
    #[serde(default)]
    pub ribbon_tab: String,
}

/// Максимальный размер списка недавних сцен.
pub const RECENT_SCENES_CAP: usize = 10;

fn default_true() -> bool {
    true
}

/// Дефолт доли кадра под таргет planar-зеркала (экспорт из рендера —
/// один источник константы).
fn default_planar_reflection_scale() -> f32 {
    graphon_render::resources::PLANAR_REFLECTION_DEFAULT_SCALE
}

/// Дефолт нормали planar-плоскости: вверх (горизонтальная вода).
fn default_planar_plane_normal() -> [f32; 3] {
    [0.0, 1.0, 0.0]
}

impl Default for UiPrefs {
    /// Дефолты совпадают с первым запуском редактора: все окна и доки
    /// открыты, кроме браузера и графов (они закрыты).
    fn default() -> Self {
        Self {
            wire_routing: Default::default(),
            wire_typed: true,
            wire_arrows: true,
            workspace_dock: None,
            blue_noise: None,
            texture_picker_bounds: None,
            texture_picker_icon_size: None,
            visible: true,
            main_open: true,
            history_open: true,
            anim_open: true,
            console_open: false,
            browser_open: false,
            details_open: true,
            outliner_open: true,
            shader_editor_open: false,
            shader_editing: None,
            behavior_editor_open: false,
            behavior_editing: None,
            ui_editor_open: false,
            ui_editor_docked: false,
            ui_tabs: Vec::new(),
            ui_editing: None,
            render_graph_open: false,
            profiler_open: false,
            profiler_docked: false,
            audio_mixer_open: false,
            audio_mixer_docked: false,
            curve_editor_open: false,
            curve_editing: None,
            curve_docked: false,
            input_window_open: false,
            input_window_docked: false,
            navmesh_window_open: false,
            navmesh_window_docked: false,
            nla_window_open: false,
            nla_window_docked: false,
            nla_editing: None,
            machine_window_open: false,
            machine_window_docked: true,
            machine_editing: None,
            sequence_open: false,
            sequence_docked: false,
            sequence_editing: None,
            tool: String::new(),
            scatter_window_open: true,
            scatter_window_docked: false,
            settings_open: false,
            project_open: false,
            project_docked: false,
            details_docked: true,
            outliner_docked: true,
            browser_docked: true,
            browser_dock_height: None,
            main_docked: false,
            history_docked: false,
            anim_docked: false,
            console_docked: false,
            shader_editor_docked: false,
            behavior_editor_docked: false,
            outliner_search: String::new(),
            outliner_expanded: Vec::new(),
            details_tab: "node".to_string(),
            details_category: None,
            browser_cwd: String::new(),
            browser_search: String::new(),
            browser_expanded: Vec::new(),
            browser_filters: KindFilters::default(),
            browser_view: String::new(),
            recent_scenes: Vec::new(),
            ribbon_collapsed: false,
            ribbon_tab: String::new(),
            float_rects: BTreeMap::new(),
        }
    }
}

/// Вьюпорт (этап 27): сетка (шаг = он же шаг Ctrl-привязки), значки
/// сущностей, фрустумы камер и оси гизмо (Local/World).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ViewportPrefs {
    #[serde(default = "default_true")]
    pub show_grid: bool,
    #[serde(default = "default_grid_step")]
    pub grid_step: f32,
    /// Режим Ctrl-привязки переноса: сетка (шаг выше) или ближайшая
    /// вершина чужого инстанса (точки). Старые настройки читаются
    /// с дефолтом «сетка».
    #[serde(default)]
    pub snap_mode: SnapMode,
    #[serde(default = "default_true")]
    pub show_icons: bool,
    #[serde(default)]
    pub show_icon_labels: bool,
    /// Фрустумы камер в вьюпорте (35d), тумблер в «Виде» ленты.
    #[serde(default = "default_true")]
    pub show_camera_frustums: bool,
    /// Скелет выделенного скин-объекта (54a): кости — линии к родителю,
    /// суставы — точки. Тумблер в ленте «Вид» → «Оверлеи».
    #[serde(default = "default_true")]
    pub show_skeleton: bool,
    /// Формы коллайдеров всех объектов с физикой (массовый оверлей).
    /// Тумблер в ленте «Вид» → «Оверлеи».
    #[serde(default = "default_true")]
    pub show_colliders: bool,
    /// Запечённый навмеш сцены (.genav): заливка островов + границы.
    /// Тумблер в ленте «Вид» → «Оверлеи».
    #[serde(default = "default_true")]
    pub show_navmesh: bool,
    /// Базовый sRGB-цвет и прозрачность заливки навмеша.
    #[serde(default = "default_navmesh_color")]
    pub navmesh_color: [u8; 4],
    /// Живые пути, цели и состояния агентов в Play. По умолчанию выключены,
    /// чтобы новый оверлей не менял привычный кадр до явного включения.
    #[serde(default)]
    pub show_ai_debug: bool,
    /// Объём световых проб (APV): каркас бокса сетки + точки проб.
    /// Тумблер в ленте «Вид» → «Оверлеи». Старые настройки без поля
    /// читаются с дефолтом «включён».
    #[serde(default = "default_true")]
    pub show_probes: bool,
    /// Оси гизмо в локальном пространстве (этап 40); false — мировые.
    #[serde(default)]
    pub gizmo_local: bool,
}

fn default_grid_step() -> f32 {
    1.0
}

pub(crate) fn default_navmesh_color() -> [u8; 4] {
    [217, 97, 97, 255]
}

impl Default for ViewportPrefs {
    fn default() -> Self {
        Self {
            show_grid: true,
            grid_step: default_grid_step(),
            snap_mode: SnapMode::Grid,
            show_icons: true,
            show_icon_labels: false,
            show_camera_frustums: true,
            show_skeleton: true,
            show_colliders: true,
            show_navmesh: true,
            navmesh_color: default_navmesh_color(),
            show_ai_debug: false,
            show_probes: true,
            gizmo_local: false,
        }
    }
}

/// Рендер-переключатели главного окна (между сессиями): тени, стекло,
/// SSR/CAS, TAA, денойз и накопление трассировщика, частицы, GI и
/// debug-режим кадра. Загрузка сцены каждый раз ставит константы
/// (world/load.rs) — редактор возвращает сохранённые значения на старте и
/// при смене сцены. Настройки сцены (туман-плотность, экспозиция, небо)
/// сюда не входят — это контент .ges. LOD-тоглы придут вместе с темой LOD
/// (их поля в мире ещё не закоммичены).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct RenderPrefs {
    #[serde(default = "default_true")]
    pub shadows_enabled: bool,
    #[serde(default = "default_true")]
    pub glass_enabled: bool,
    /// Global transparent compositor; defaults to the previous automatic behavior.
    #[serde(default)]
    pub transparency_mode: graphon_render::snapshot::TransparencyMode,
    #[serde(default = "default_true")]
    pub glass_depth_enabled: bool,
    #[serde(default = "default_true")]
    pub ssr_enabled: bool,
    #[serde(default = "default_true")]
    pub ssr_temporal_enabled: bool,
    /// Порог roughness SSR/BVH-трассировки (0..1; выше — только env/probes).
    #[serde(default = "default_ssr_roughness_threshold")]
    pub ssr_roughness_threshold: f32,
    /// Reflection-пробы (Этап 4 плана «аналог HDRP»; дефолт ВЫКЛ —
    /// сцены без проб бит-в-бит прежние).
    #[serde(default)]
    pub reflection_probes_enabled: bool,
    #[serde(default = "default_true")]
    pub env_spec_enabled: bool,
    #[serde(default)]
    pub planar_reflections_enabled: bool,
    #[serde(default)]
    pub planar_plane_y: f32,
    /// Нормаль плоскости зеркала (Э3 плана снятия ограничений); дефолт
    /// вверх — старые yaml без поля = горизонтальная вода на высоте
    /// planar_plane_y. Не обязана быть единичной — нормируется в рендере.
    #[serde(default = "default_planar_plane_normal")]
    pub planar_plane_normal: [f32; 3],
    /// Доля кадра под таргет зеркала (дефолт 0.5; кламп 0.25–1.0).
    #[serde(default = "default_planar_reflection_scale")]
    pub planar_reflection_scale: f32,
    /// Тени солнца внутри отражения (Э4; дефолт выкл — второй теневой проход).
    #[serde(default)]
    pub planar_shadows_enabled: bool,
    #[serde(default = "default_true")]
    pub cas_enabled: bool,
    #[serde(default = "default_true")]
    pub shadow_taa_enabled: bool,
    #[serde(default = "default_true")]
    pub bloom_enabled: bool,
    #[serde(default = "default_true")]
    pub dof_enabled: bool,
    /// DLAA — по умолчанию вкл: третья нога связки «hashed scaled + TAA +
    /// DLAA» (A2C-замена для листвы; подробнее world.dlaa_enabled).
    #[serde(default = "default_true")]
    pub dlaa_enabled: bool,
    /// SMAA 1x — по умолчанию выкл: морфологический AA поверх/вместо DLAA
    /// (порт SMAA.h v2.8; подробнее world.smaa_enabled).
    #[serde(default)]
    pub smaa_enabled: bool,
    #[serde(default = "default_true")]
    pub flares_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_exposure_enabled: bool,
    #[serde(default = "default_true")]
    pub fog_enabled: bool,
    #[serde(default = "default_true")]
    pub taa_enabled: bool,
    // Именованный дефолт, НЕ bare `default()`: 0.0 здесь = вес нового кадра
    // ноль → TAA замирает на истории (mix(hist, cur, 0)). Файл без ключа —
    // не повод ломать картинку.
    #[serde(default = "default_taa_history_alpha")]
    pub taa_history_alpha: f32,
    // Тот же класс бага: bare default дал бы 0.0 (внутренний кадр нулевого
    // размера). 1.0 — натив; > 1 — brute-force SSAA (даунсэмпл в blit,
    // вариант связки hashed+TAA против зерна вблизи), < 1 — апскейл FSR1.
    #[serde(default = "default_render_scale")]
    pub render_scale: f32,
    #[serde(default = "default_true")]
    pub pt_denoise_enabled: bool,
    #[serde(default = "default_true")]
    pub pt_accum_enabled: bool,
    /// Дефолт = load.rs: сброс при смене GI включён, свет/камера — нет.
    #[serde(default = "default_true")]
    pub pt_reset_gi_switch: bool,
    #[serde(default)]
    pub pt_reset_lights: bool,
    #[serde(default)]
    pub pt_reset_camera: bool,
    #[serde(default = "default_true")]
    pub pt_temporal_enabled: bool,
    // Тот же класс бага, что у taa_history_alpha: bare default дал бы 0.0.
    #[serde(default = "default_pt_temporal_max_frames")]
    pub pt_temporal_max_frames: f32,
    // Тот же класс бага: bare default дал бы 0.0 вместо сигма-константы.
    #[serde(default = "default_pt_outlier_sigmas")]
    pub pt_outlier_sigmas: f32,
    #[serde(default = "default_true")]
    pub particles_enabled: bool,
    /// Вертикальная синхронизация — ключ graphon_gfx::VSync::key
    /// ("every_vblank"/"half_vblank"/"off"); неизвестная строка оставляет
    /// текущее значение.
    #[serde(default = "default_vsync")]
    pub vsync: String,
    /// Глубина цвета вывода — ключ graphon_gfx::OutputDepth::key
    /// ("auto"/"10bit"/"srgb8"); неизвестная строка оставляет текущее
    /// значение. Смена пересобирает таргеты/пост-пайплайны рендера.
    #[serde(default = "default_output_depth")]
    pub output_depth: String,
    /// Лимитер FPS рендер-потока, кадров/с; 0 — без лимита (нужен при
    /// vsync «Выкл» — иначе цикл рендер-потока уходит в разгон).
    #[serde(default)]
    pub max_fps: f32,
    /// Режим GI — ключ GiMode::as_key: webray/ssrtgi/off; неизвестная
    /// строка оставляет текущее значение.
    #[serde(default = "default_gi_mode")]
    pub gi_mode: String,
    /// Временнóе накопление SSRTGI (сведéние статики ¼-буфера).
    #[serde(default = "default_true")]
    pub gi_accum_enabled: bool,
    #[serde(default)]
    pub directional_gi: graphon_render::snapshot::DirectionalGiSettings,
    #[serde(default)]
    pub ssrtgi: graphon_render::snapshot::SsrtgiSettings,
    #[serde(default)]
    pub ray_backend: graphon_render::raytracing::RayTracingBackend,
    /// Debug-режим кадра — ключ DebugView::as_str ("final", "unlit", …);
    /// восстанавливается поиском по DebugView::ALL, неизвестная строка
    /// оставляет текущий режим.
    #[serde(default = "default_debug_view")]
    pub debug_view: String,
    /// Кодирование нормалей GBuffer1 — ключ NormalsMode::as_key
    /// ("rgba8_oct"/"rg16_oct"/"rgb10a2_xyz"); неизвестная строка оставляет
    /// текущий режим. Редакторская настройка: смена пересобирает таргеты/
    /// пайплайны рендера (в игре значение константно на сессию).
    #[serde(default = "default_gbuffer_normals")]
    pub gbuffer_normals: String,
}

fn default_gbuffer_normals() -> String {
    graphon_render::passes::gbuffer::NormalsMode::default()
        .as_key()
        .to_string()
}

fn default_gi_mode() -> String {
    "webray".to_string()
}

fn default_taa_history_alpha() -> f32 {
    graphon_render::stage::TAA_HISTORY_ALPHA
}

fn default_ssr_roughness_threshold() -> f32 {
    graphon_render::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD
}

fn default_render_scale() -> f32 {
    1.0
}

fn default_pt_temporal_max_frames() -> f32 {
    graphon_render::stage::PT_TEMPORAL_MAX_FRAMES
}

fn default_pt_outlier_sigmas() -> f32 {
    graphon_render::stage::PT_TEMPORAL_OUTLIER_K
}

fn default_vsync() -> String {
    "every_vblank".to_string()
}

fn default_output_depth() -> String {
    graphon_gfx::OutputDepth::Auto.key().to_string()
}

fn default_debug_view() -> String {
    "final".to_string()
}

impl Default for RenderPrefs {
    /// Дефолты = константы загрузки мира (load.rs + graphon_render::stage),
    /// поэтому пустая секция поведение не меняет.
    fn default() -> Self {
        Self {
            shadows_enabled: true,
            glass_enabled: true,
            transparency_mode: Default::default(),
            glass_depth_enabled: true,
            ssr_enabled: true,
            ssr_temporal_enabled: true,
            ssr_roughness_threshold: default_ssr_roughness_threshold(),
            reflection_probes_enabled: false,
            env_spec_enabled: true,
            planar_reflections_enabled: false,
            planar_plane_y: 0.0,
            planar_plane_normal: default_planar_plane_normal(),
            planar_reflection_scale: default_planar_reflection_scale(),
            planar_shadows_enabled: false,
            cas_enabled: true,
            shadow_taa_enabled: true,
            bloom_enabled: true,
            dof_enabled: true,
            dlaa_enabled: true,
            smaa_enabled: false,
            flares_enabled: true,
            auto_exposure_enabled: true,
            fog_enabled: true,
            taa_enabled: true,
            taa_history_alpha: graphon_render::stage::TAA_HISTORY_ALPHA,
            render_scale: 1.0,
            pt_denoise_enabled: true,
            pt_accum_enabled: true,
            pt_reset_gi_switch: true,
            pt_reset_lights: false,
            pt_reset_camera: false,
            pt_temporal_enabled: true,
            pt_temporal_max_frames: graphon_render::stage::PT_TEMPORAL_MAX_FRAMES,
            pt_outlier_sigmas: graphon_render::stage::PT_TEMPORAL_OUTLIER_K,
            particles_enabled: true,
            vsync: default_vsync(),
            output_depth: default_output_depth(),
            max_fps: 0.0,
            gi_mode: default_gi_mode(),
            gi_accum_enabled: true,
            directional_gi: Default::default(),
            ssrtgi: Default::default(),
            ray_backend: Default::default(),
            debug_view: default_debug_view(),
            gbuffer_normals: default_gbuffer_normals(),
        }
    }
}

/// Скорость полёта камеры редактора по умолчанию, м/с (значение бывшей
/// константы CAMERA_SPEED из world/camera.rs).
pub const DEFAULT_EDITOR_CAM_SPEED: f32 = 6.0;
/// Чувствительность мыши редактора по умолчанию, rad/px (значение бывшей
/// константы MOUSE_SENS из app.rs).
pub const DEFAULT_EDITOR_MOUSE_SENS: f32 = 0.0022;
/// Клип-плоскости камеры редактора по умолчанию, м (значения бывших
/// констант NEAR/FAR из world/camera.rs — точка правды теперь здесь).
pub const DEFAULT_EDITOR_CAM_NEAR: f32 = 0.1;
pub const DEFAULT_EDITOR_CAM_FAR: f32 = 80.0;

/// Управление камерой редактора (свободный полёт): скорость WASD и
/// чувствительность мыши. Глобальные — в отличие от SceneCameraPrefs
/// (ракурсов по сценам): настройка «под руку» пользователя, а не сцены.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(default)]
pub struct EditorCamPrefs {
    /// Скорость полёта, м/с.
    pub speed: f32,
    /// Чувствительность мыши, rad/px.
    pub mouse_sens: f32,
    pub fly_easing: bool,
    /// Response time in seconds; smaller values track the requested velocity faster.
    pub acceleration_time: f32,
    pub braking_time: f32,
    pub speed_presets: [f32; 3],
    pub boost: f32,
    /// Ближняя клип-плоскость редакторской камеры, м (лента, таб «Вид»).
    pub near: f32,
    /// Дальняя клип-плоскость редакторской камеры, м.
    pub far: f32,
}

impl Default for EditorCamPrefs {
    /// Дефолты = прежние константы движка: поведение «из коробки» не
    /// меняется, настройка — только для пользователя.
    fn default() -> Self {
        Self {
            speed: DEFAULT_EDITOR_CAM_SPEED,
            mouse_sens: DEFAULT_EDITOR_MOUSE_SENS,
            fly_easing: false,
            acceleration_time: 0.18,
            braking_time: 0.09,
            speed_presets: [1.0, DEFAULT_EDITOR_CAM_SPEED, 20.0],
            boost: 4.0,
            near: DEFAULT_EDITOR_CAM_NEAR,
            far: DEFAULT_EDITOR_CAM_FAR,
        }
    }
}

/// Optional extension for new bookmarks. Old files have no navigation block.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(default)]
pub struct EditorNavigationPrefs {
    pub distance: f32,
    pub ortho_half_height: f32,
    /// Taken from a viewed CameraNode; absence keeps the editor defaults.
    pub inherited_fov: Option<f32>,
    pub inherited_clip: Option<[f32; 2]>,
    pub roll: f32,
}

/// Снимок камеры редактора для одной сцены: орбита (радиус, высота, цель,
/// азимут) и свободная камера (включена ли, позиция, yaw/pitch). Пишется
/// при дифф-сохранении настроек под ключом-путём сцены — ракурс переживает
/// переключение между сценами и перезапуск редактора (как last-view
/// Unigine: per-scene view в .application).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub struct SceneCameraPrefs {
    /// Свободная камера активна (иначе — орбитальный ракурс).
    #[serde(default)]
    pub free_cam: bool,
    /// Позиция глаза свободной камеры.
    #[serde(default)]
    pub pos: [f32; 3],
    /// Курс свободной камеры (yaw/pitch, радианы; camera_dir-конвенция).
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
    /// Орбита: радиус и высота глаза.
    #[serde(default)]
    pub orbit_radius: f32,
    #[serde(default)]
    pub orbit_height: f32,
    /// Орбита: точка взгляда.
    #[serde(default)]
    pub orbit_target: [f32; 3],
    /// Орбита: азимут (радианы).
    #[serde(default)]
    pub orbit_yaw: f32,
    /// Editor-only orbit, lens and roll; never changes the authored scene camera.
    /// Old bookmarks have no extension and keep the original perspective pose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation: Option<EditorNavigationPrefs>,
}

/// Existing Behavior Runtime controls persist without a second advanced value.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(default)]
pub struct BehaviorRuntimePrefs {
    pub multithreading: bool,
    /// 0 = automatic CPU budget.
    pub worker_threads: usize,
}

impl Default for BehaviorRuntimePrefs {
    fn default() -> Self {
        Self {
            multithreading: true,
            worker_threads: 0,
        }
    }
}

impl BehaviorRuntimePrefs {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Пользовательские настройки редактора.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct EditorSettings {
    /// Isolated editor contexts may inspect preferences, never publish their temporary profile.
    #[serde(skip)]
    pub(crate) transient:bool,
    /// Избранные папки (rel от корня ассетов).
    #[serde(default)]
    pub favorite_folders: Vec<String>,
    /// Избранные ассеты (rel от корня ассетов).
    #[serde(default)]
    pub favorite_assets: Vec<String>,
    /// Избранные ноды палитры шейдер-графа (виды; закрепление — ПКМ по
    /// строке колонки «Ноды»). Динамические виды сериализуются с полями,
    /// сталый (удалённая функция) при рендере отфильтруется.
    #[serde(default)]
    pub favorite_nodes: Vec<graphon_render::shader_graph::SgNodeKind>,
    /// Сохранённые поиски (в порядке добавления).
    #[serde(default)]
    pub saved_searches: Vec<SavedSearch>,
    /// Recently inspected assets, newest first (independent of scene history).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent_assets: Vec<String>,
    /// Legacy path-based collections. Kept only for backwards-compatible
    /// deserialization/migration; production Content Browser writes UIDs to
    /// `asset_collections_uid` instead.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset_collections: BTreeMap<String, Vec<String>>,
    /// Canonical collections: stable asset UIDs survive rename/move.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset_collections_uid: BTreeMap<String, Vec<u64>>,
    /// Explicit sidebar order. Missing names are appended deterministically.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_collection_order: Vec<String>,
    /// User-defined tags for the asset browser; keys are relative asset paths.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub asset_tags: BTreeMap<String, Vec<String>>,
    /// Геометрия окна ОС (этап 27).
    #[serde(default)]
    pub window: WindowPrefs,
    /// Выход OpenAL для редактора; None — системный по умолчанию.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_output_device: Option<String>,
    /// Полный путь к Blender для импорта .blend. Пустая строка включает автопоиск.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub blender_path: String,
    /// Панели и окна UI (этап 27).
    #[serde(default)]
    pub ui: UiPrefs,
    /// Вьюпорт: сетка и значки (этап 27).
    #[serde(default)]
    pub viewport: ViewportPrefs,
    /// Последняя сцена (этап 27): открывается при старте, если не задан
    /// GRAPHON_SCENE и файл существует. При мультисцене — АКТИВНАЯ сцена
    /// набора (остальные — в `additive_scenes`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_scene: Option<String>,
    /// Аддитивный набор мультисцены (МС-5): неактивные сцены, открытые
    /// рядом с активной. Восстанавливаются после `last_scene` в том же
    /// порядке. Пусто — одиночная сцена.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additive_scenes: Vec<String>,
    /// Ракурсы камеры редактора по сценам (ключ — путь сцены, как в
    /// `last_scene`/`world.scene_path`). BTreeMap — детерминированный
    /// порядок строк в YAML.
    #[serde(default)]
    pub scene_cameras: BTreeMap<String, SceneCameraPrefs>,
    /// Управление камерой редактора (скорость полёта/чувствительность
    /// мыши свободной камеры). Рабочая копия живёт в сессии, сеется из
    /// настроек при старте редактора, сливается обратно в sync_settings.
    #[serde(default)]
    pub editor_cam: EditorCamPrefs,
    /// Закладки камеры по сценам (UE-стиль): Ctrl+1..9 сохраняет текущий
    /// ракурс редакторской камеры, 1..9 возвращает. Слоты None — закладка
    /// не ставилась; снимок — тот же [`SceneCameraPrefs`] (орбита или
    /// свободная, вместе с режимом).
    #[serde(default)]
    pub scene_bookmarks: BTreeMap<String, [Option<SceneCameraPrefs>; 9]>,
    /// Рендер-переключатели главного окна и debug-режим кадра.
    #[serde(default)]
    pub render: RenderPrefs,
    #[serde(
        default,
        skip_serializing_if = "graphon_runtime_config::Overrides::is_empty"
    )]
    pub runtime: graphon_runtime_config::Overrides,
    #[serde(default, skip_serializing_if = "BehaviorRuntimePrefs::is_default")]
    pub behavior_runtime: BehaviorRuntimePrefs,
    /// Ребинды редакторских хоткеев (см. editor_hotkeys): имя действия →
    /// аккорды. Хранятся только отличия от дефолтной карты; пустой список
    /// = действие отвязано. Рабочая копия — в сессии (как editor_cam),
    /// сюда сливает App::sync_settings при выходе.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub hotkeys: std::collections::BTreeMap<String, Vec<crate::editor_hotkeys::Chord>>,
}

impl EditorSettings {
    /// Загрузка с диска; файла/папки нет или он битый — настройки по
    /// умолчанию (не ошибка).
    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path).unwrap_or_default(),
            None => Self::default(),
        }
    }

    /// Сохранение на диск (тихо: недоступный диск не должен ронять UI).
    /// GRAPHON_SETTINGS=off — no-op.
    pub fn save(&self) {
        if self.transient{return;}
        if let Some(path) = Self::config_path() {
            if let Err(e) = self.save_to(&path) {
                log::warn!("настройки редактора не сохранены: {e}");
            }
        }
    }

    pub fn load_from(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_yaml_ng::from_str(&text).ok()
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let body = serde_yaml_ng::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(path, body).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Путь настроек: `%APPDATA%\graphon\editor_settings.yaml`, фолбэк —
    /// `~/.graphon/editor_settings.yaml`. `GRAPHON_SETTINGS=off` — None
    /// (чтение и запись выключены), `GRAPHON_SETTINGS=<путь>` — этот путь.
    /// None — нет ни одного каталога.
    fn config_path() -> Option<PathBuf> {
        resolve_config_path(
            std::env::var_os("GRAPHON_SETTINGS").as_deref(),
            std::env::var_os("APPDATA").as_deref(),
            std::env::var_os("USERPROFILE")
                .or_else(|| std::env::var_os("HOME"))
                .as_deref(),
        )
    }

    /// Переключить папку в избранном. true — теперь в избранном.
    pub fn toggle_folder(&mut self, rel: &str) -> bool {
        toggle_string(&mut self.favorite_folders, rel)
    }

    /// Переключить ассет в избранном. true — теперь в избранном.
    pub fn toggle_asset(&mut self, rel: &str) -> bool {
        toggle_string(&mut self.favorite_assets, rel)
    }

    pub fn is_folder_favorite(&self, rel: &str) -> bool {
        self.favorite_folders.iter().any(|s| s == rel)
    }

    pub fn is_asset_favorite(&self, rel: &str) -> bool {
        self.favorite_assets.iter().any(|s| s == rel)
    }

    /// Remember a viewed asset, without duplicate entries or unbounded growth.
    pub fn add_asset_tag(&mut self, rel: &str, tag: &str) -> bool {
        let tag = tag.trim();
        if tag.is_empty() || tag.len() > 48 || tag.chars().any(|c| c.is_control() || c == ':') {
            return false;
        }
        let tags = self.asset_tags.entry(rel.to_string()).or_default();
        if tags.iter().any(|value| value.eq_ignore_ascii_case(tag)) {
            return false;
        }
        tags.push(tag.to_string());
        tags.sort_by_key(|value| value.to_lowercase());
        true
    }

    pub fn remove_asset_tag(&mut self, rel: &str, tag: &str) -> bool {
        let Some(tags) = self.asset_tags.get_mut(rel) else {
            return false;
        };
        let count = tags.len();
        tags.retain(|value| !value.eq_ignore_ascii_case(tag));
        let changed = tags.len() != count;
        if tags.is_empty() {
            self.asset_tags.remove(rel);
        }
        changed
    }

    pub fn record_recent_asset(&mut self, rel: &str) {
        self.recent_assets.retain(|p| p != rel);
        self.recent_assets.insert(0, rel.to_string());
        self.recent_assets.truncate(32);
    }

    fn has_asset_collection_name(&self, name: &str) -> bool {
        self.asset_collections_uid
            .keys()
            .chain(self.asset_collections.keys())
            .any(|key| key.eq_ignore_ascii_case(name))
    }

    pub fn create_asset_collection(&mut self, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty()
            || name.len() > 64
            || name.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\n'))
            || self.has_asset_collection_name(name)
        {
            return false;
        }
        self.asset_collections_uid
            .insert(name.to_string(), Vec::new());
        self.asset_collection_order.push(name.to_string());
        true
    }

    /// Convert legacy path members to stable UIDs. Paths that cannot be
    /// resolved are intentionally retained in the legacy field so a
    /// temporarily missing asset can migrate on a later editor run.
    pub fn migrate_asset_collections_to_uids(
        &mut self,
        db: &crate::asset_db::AssetDatabase,
    ) -> bool {
        let mut changed = false;
        let names: Vec<String> = self.asset_collections.keys().cloned().collect();
        for name in names {
            let legacy = self
                .asset_collections
                .get(&name)
                .cloned()
                .unwrap_or_default();
            let canonical = self.asset_collections_uid.entry(name.clone()).or_default();
            let mut unresolved = Vec::new();
            for rel in legacy {
                match db.entry_of_rel(&rel) {
                    Some(entry) => {
                        if !canonical.contains(&entry.uid) {
                            canonical.push(entry.uid);
                            changed = true;
                        }
                    }
                    None => unresolved.push(rel),
                }
            }
            canonical.sort_unstable();
            canonical.dedup();
            if unresolved.is_empty() {
                if self.asset_collections.remove(&name).is_some() {
                    changed = true;
                }
            } else if self.asset_collections.get(&name) != Some(&unresolved) {
                self.asset_collections.insert(name.clone(), unresolved);
                changed = true;
            }
        }

        let mut order_seen = std::collections::BTreeSet::new();
        let previous_len = self.asset_collection_order.len();
        self.asset_collection_order.retain(|name| {
            let exists = self.asset_collections_uid.contains_key(name)
                || self.asset_collections.contains_key(name);
            exists && order_seen.insert(name.clone())
        });
        changed |= previous_len != self.asset_collection_order.len();
        let mut missing: Vec<String> = self
            .asset_collections_uid
            .keys()
            .chain(self.asset_collections.keys())
            .filter(|name| order_seen.insert((*name).clone()))
            .cloned()
            .collect();
        missing.sort_by_key(|name| name.to_lowercase());
        if !missing.is_empty() {
            self.asset_collection_order.extend(missing);
            changed = true;
        }
        changed
    }

    pub fn asset_collection_names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .asset_collection_order
            .iter()
            .filter(|name| {
                self.asset_collections_uid.contains_key(*name)
                    || self.asset_collections.contains_key(*name)
            })
            .cloned()
            .collect();
        for name in self
            .asset_collections_uid
            .keys()
            .chain(self.asset_collections.keys())
        {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    }

    pub fn collection_uids(&self, collection: &str) -> &[u64] {
        self.asset_collections_uid
            .get(collection)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn toggle_asset_uid_in_collection(&mut self, collection: &str, uid: u64) -> Option<bool> {
        let entries = self.asset_collections_uid.get_mut(collection)?;
        if let Some(index) = entries.iter().position(|value| *value == uid) {
            entries.remove(index);
            Some(false)
        } else {
            entries.push(uid);
            entries.sort_unstable();
            Some(true)
        }
    }

    pub fn add_asset_uids_to_collection(&mut self, collection: &str, uids: &[u64]) -> usize {
        let Some(entries) = self.asset_collections_uid.get_mut(collection) else {
            return 0;
        };
        let before = entries.len();
        entries.extend(uids.iter().copied());
        entries.sort_unstable();
        entries.dedup();
        entries.len().saturating_sub(before)
    }

    pub fn remove_asset_uids_from_collection(&mut self, collection: &str, uids: &[u64]) -> usize {
        let Some(entries) = self.asset_collections_uid.get_mut(collection) else {
            return 0;
        };
        let before = entries.len();
        entries.retain(|uid| !uids.contains(uid));
        before.saturating_sub(entries.len())
    }

    pub fn rename_asset_collection(&mut self, old: &str, new: &str) -> bool {
        let new = new.trim();
        if old == new
            || new.is_empty()
            || new.len() > 64
            || new.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\n'))
            || self.has_asset_collection_name(new)
        {
            return false;
        }
        let Some(uids) = self.asset_collections_uid.remove(old) else {
            return false;
        };
        self.asset_collections_uid.insert(new.to_string(), uids);
        if let Some(paths) = self.asset_collections.remove(old) {
            self.asset_collections.insert(new.to_string(), paths);
        }
        for item in &mut self.asset_collection_order {
            if item == old {
                *item = new.to_string();
            }
        }
        true
    }

    pub fn duplicate_asset_collection(&mut self, source: &str, new: &str) -> bool {
        let new = new.trim();
        if new.is_empty()
            || new.len() > 64
            || new.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\n'))
            || self.has_asset_collection_name(new)
        {
            return false;
        }
        let Some(uids) = self.asset_collections_uid.get(source).cloned() else {
            return false;
        };
        self.asset_collections_uid.insert(new.to_string(), uids);
        if let Some(paths) = self.asset_collections.get(source).cloned() {
            self.asset_collections.insert(new.to_string(), paths);
        }
        self.asset_collection_order.push(new.to_string());
        true
    }

    pub fn remove_asset_collection(&mut self, name: &str) -> bool {
        let a = self.asset_collections_uid.remove(name).is_some();
        let b = self.asset_collections.remove(name).is_some();
        self.asset_collection_order.retain(|item| item != name);
        a || b
    }

    pub fn sort_asset_collections(&mut self) {
        self.asset_collection_order = self.asset_collection_names();
        self.asset_collection_order
            .sort_by_key(|name| name.to_lowercase());
    }

    /// Legacy helper retained for old tests/settings tools. New browser code
    /// resolves the selected asset through AssetDatabase and stores its UID.
    pub fn toggle_asset_in_collection(&mut self, collection: &str, rel: &str) -> Option<bool> {
        if !self.asset_collections_uid.contains_key(collection)
            && !self.asset_collections.contains_key(collection)
        {
            return None;
        }
        let entries = self
            .asset_collections
            .entry(collection.to_string())
            .or_default();
        if let Some(index) = entries.iter().position(|p| p == rel) {
            entries.remove(index);
            Some(false)
        } else {
            entries.push(rel.to_string());
            Some(true)
        }
    }

    /// Переключить ноду в избранных палитры шейдер-графа. true — теперь в
    /// избранном.
    pub fn toggle_node_favorite(
        &mut self,
        kind: &graphon_render::shader_graph::SgNodeKind,
    ) -> bool {
        match self.favorite_nodes.iter().position(|k| k == kind) {
            Some(i) => {
                self.favorite_nodes.remove(i);
                false
            }
            None => {
                self.favorite_nodes.push(kind.clone());
                true
            }
        }
    }

    pub fn is_node_favorite(&self, kind: &graphon_render::shader_graph::SgNodeKind) -> bool {
        self.favorite_nodes.iter().any(|k| k == kind)
    }

    /// Сохранённый поиск с таким именем — заменяется, иначе добавляется.
    pub fn upsert_search(&mut self, search: SavedSearch) {
        match self
            .saved_searches
            .iter_mut()
            .find(|s| s.name == search.name)
        {
            Some(slot) => *slot = search,
            None => self.saved_searches.push(search),
        }
    }

    pub fn remove_search(&mut self, name: &str) {
        self.saved_searches.retain(|s| s.name != name);
    }

    /// Точное обновление избранных ассетов после переименования (DB1).
    pub fn replace_asset_rel(&mut self, old: &str, new: &str) {
        for s in &mut self.favorite_assets {
            if s == old {
                *s = new.to_string();
            }
        }
        for item in &mut self.recent_assets {
            if item == old {
                *item = new.to_string();
            }
        }
        for collection in self.asset_collections.values_mut() {
            for item in collection {
                if item == old {
                    *item = new.to_string();
                }
            }
        }
        if let Some(tags) = self.asset_tags.remove(old) {
            self.asset_tags.insert(new.to_string(), tags);
        }
    }

    /// Префикс-замена после переименования папки (DB1): её строка в
    /// избранных папках и все избранные ассеты внутри неё.
    pub fn replace_folder_rel(&mut self, old: &str, new: &str) {
        for s in &mut self.favorite_folders {
            if s == old {
                *s = new.to_string();
            } else if let Some(tail) = s.strip_prefix(&format!("{old}/")) {
                *s = format!("{new}/{tail}");
            }
        }
        let prefix = format!("{old}/");
        for s in &mut self.favorite_assets {
            if let Some(tail) = s.strip_prefix(prefix.as_str()) {
                *s = format!("{new}/{tail}");
            }
        }
        for item in self
            .recent_assets
            .iter_mut()
            .chain(self.asset_collections.values_mut().flatten())
        {
            if let Some(tail) = item.strip_prefix(prefix.as_str()) {
                *item = format!("{new}/{tail}");
            }
        }
        let renames: Vec<(String, String)> = self
            .asset_tags
            .keys()
            .filter_map(|key| {
                key.strip_prefix(prefix.as_str())
                    .map(|tail| (key.clone(), format!("{new}/{tail}")))
            })
            .collect();
        for (old_key, new_key) in renames {
            if let Some(tags) = self.asset_tags.remove(&old_key) {
                self.asset_tags.insert(new_key, tags);
            }
        }
    }
}

/// Чистая резолюция пути настроек (тестируемо без env): приоритет —
/// GRAPHON_SETTINGS (off | путь), затем APPDATA, затем домашний каталог.
fn resolve_config_path(
    graphon_settings: Option<&std::ffi::OsStr>,
    appdata: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(v) = graphon_settings {
        if v == "off" {
            return None;
        }
        return Some(PathBuf::from(v));
    }
    if let Some(appdata) = appdata {
        return Some(
            PathBuf::from(appdata)
                .join("graphon")
                .join("editor_settings.yaml"),
        );
    }
    home.map(|home| PathBuf::from(home).join(".graphon_editor_settings.yaml"))
}

/// Переключение строки в списке с сохранением порядка. true — добавлена.
fn toggle_string(list: &mut Vec<String>, value: &str) -> bool {
    match list.iter().position(|s| s == value) {
        Some(i) => {
            list.remove(i);
            false
        }
        None => {
            list.push(value.to_string());
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_routing_preferences_survive_file_and_session_restart() {
        let out = TempDir::new("wire_routing");
        let path = out.0.join("settings.yaml");
        for (i, key) in ["spline", "manhattan", "subway", "organic", "bus"].into_iter().enumerate() {
            let mut profile = EditorSettings::default();
            let mut yaml = serde_yaml_ng::to_value(&profile.ui).unwrap();
            yaml["wire_routing"] = key.into();
            let (typed, arrows) = (i % 2 == 0, i % 3 != 0);
            yaml["wire_typed"] = typed.into();
            yaml["wire_arrows"] = arrows.into();
            profile.ui = serde_yaml_ng::from_value(yaml).unwrap();
            profile.save_to(&path).unwrap();
            let recovered = EditorSettings::load_from(&path).unwrap();
            let mut session = crate::editor::test_session();
            session.apply_ui_settings(&recovered.ui, &Default::default(), false, false);
            let restored = serde_yaml_ng::to_value(session.ui_snapshot()).unwrap();
            assert_eq!(restored["wire_routing"].as_str(), Some(key));
            assert_eq!(restored["wire_typed"].as_bool(), Some(typed));
            assert_eq!(restored["wire_arrows"].as_bool(), Some(arrows));
            let paint = crate::theme::snarl_style(session.wire_presentation());
            assert_eq!(paint.wire_typed, Some(typed));
            assert_eq!(paint.wire_arrows, Some(arrows));
            assert_eq!(paint.wire_style, Some(session.wire_routing.snarl_style()));
        }
        let mut old = serde_yaml_ng::to_value(UiPrefs::default()).unwrap();
        for key in ["wire_routing", "wire_arrows", "wire_typed"] {
            old.as_mapping_mut().unwrap().remove(key);
        }
        let migrated: UiPrefs = serde_yaml_ng::from_value(old).unwrap();
        assert!(migrated.wire_arrows && migrated.wire_typed);
        assert_eq!(serde_yaml_ng::to_value(migrated).unwrap()["wire_routing"].as_str(), Some("spline"));
    }

    #[test]
    fn wire_routing_unknown_value_preserves_saved_camera() {
        let dir = TempDir::new("wire_routing_future");
        let file = dir.0.join("settings.yaml");
        let mut expected = EditorSettings::default();
        let scene = "scenes/camera_fixture.ges".to_string();
        expected.ui.wire_arrows = false;
        expected.favorite_folders.push("meshes".into());
        expected.last_scene = Some(scene.clone());
        expected.scene_cameras.insert(scene, SceneCameraPrefs {
            free_cam: true, pos: [1.0, 3.0, 7.0], yaw: 0.3, pitch: -0.5,
            orbit_radius: 9.0, orbit_height: 2.0, orbit_target: [0.0; 3], orbit_yaw: 0.1, navigation: None,
        });
        let mut yaml = serde_yaml_ng::to_value(&expected).unwrap();
        yaml["ui"]["wire_routing"] = "future-routing".into();
        std::fs::write(&file, serde_yaml_ng::to_string(&yaml).unwrap()).unwrap();
        assert_eq!(EditorSettings::load_from(&file), Some(expected));
    }

    #[test]
    fn blender_path_defaults_to_auto_and_round_trips() {
        let mut settings: EditorSettings = serde_yaml_ng::from_str("{}").unwrap();
        assert!(settings.blender_path.is_empty());
        assert!(!serde_yaml_ng::to_string(&settings)
            .unwrap()
            .contains("blender_path:"));
        settings.blender_path = r"D:\Мои программы\Blender 5.2\blender.exe".into();
        let dir = TempDir::new("blender_path");
        let file = dir.0.join("settings.yaml");
        settings.save_to(&file).unwrap();
        assert_eq!(
            EditorSettings::load_from(&file).unwrap().blender_path,
            settings.blender_path
        );
    }

    #[test]
    fn audio_output_device_settings_round_trip() {
        let mut settings: EditorSettings = serde_yaml_ng::from_str("{}").unwrap();
        assert!(settings.audio_output_device.is_none());
        assert!(!serde_yaml_ng::to_string(&settings)
            .unwrap()
            .contains("audio_output_device:"));
        settings.audio_output_device = Some("Наушники (USB)".into());
        let serialized = serde_yaml_ng::to_string(&settings).unwrap();
        let restored: EditorSettings = serde_yaml_ng::from_str(&serialized).unwrap();
        assert_eq!(restored.audio_output_device, settings.audio_output_device);
    }

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_cfg_{}_{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Ribbon-лента (этап 3): старые файлы настроек без её полей грузятся
    /// дефолтами — развёрнута, таб «Создать».
    #[test]
    fn ribbon_fields_default_on_old_settings() {
        let ui: UiPrefs = serde_yaml_ng::from_str("{}").expect("пустой UiPrefs");
        assert!(!ui.ribbon_collapsed, "дефолт ленты — развёрнута");
        assert!(ui.ribbon_tab.is_empty(), "дефолт таба — пустой ключ");
        // Ключи табов round-trip через UiPrefs.
        let mut s = ui;
        s.ribbon_tab = "quality".to_string();
        s.ribbon_collapsed = true;
        let text = serde_yaml_ng::to_string(&s).unwrap();
        let back: UiPrefs = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back.ribbon_tab, "quality");
        assert!(back.ribbon_collapsed);
    }

    /// Камера редактора (скорость полёта/сенса мыши/клип-плоскости): старые
    /// файлы без секции грузятся дефолтами бывших констант (CAMERA_SPEED/
    /// MOUSE_SENS/NEAR/FAR); частичная секция добирает недостающий ключ
    /// дефолтом.
    #[test]
    fn editor_cam_prefs_default_and_partial() {
        let s: EditorSettings = serde_yaml_ng::from_str("{}").expect("пустые настройки");
        assert_eq!(s.editor_cam.speed, DEFAULT_EDITOR_CAM_SPEED);
        assert_eq!(s.editor_cam.mouse_sens, DEFAULT_EDITOR_MOUSE_SENS);
        assert_eq!(s.editor_cam.near, DEFAULT_EDITOR_CAM_NEAR);
        assert_eq!(s.editor_cam.far, DEFAULT_EDITOR_CAM_FAR);
        // Default::default — то же самое (load() падает на него при битом файле).
        assert_eq!(EditorSettings::default().editor_cam, s.editor_cam);

        let s: EditorSettings = serde_yaml_ng::from_str("{ editor_cam: { speed: 12.0 } }")
            .expect("частичная секция камеры");
        assert_eq!(s.editor_cam.speed, 12.0);
        assert_eq!(
            s.editor_cam.mouse_sens, DEFAULT_EDITOR_MOUSE_SENS,
            "недостающий ключ добирается дефолтом"
        );
        assert_eq!(s.editor_cam.near, DEFAULT_EDITOR_CAM_NEAR);
        assert_eq!(s.editor_cam.far, DEFAULT_EDITOR_CAM_FAR);
        let text = serde_yaml_ng::to_string(&s).unwrap();
        let back: EditorSettings = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back.editor_cam, s.editor_cam, "round-trip");

        // Клип-плоскости из файла — round-trip держит их бит-в-бит.
        let s: EditorSettings =
            serde_yaml_ng::from_str("{ editor_cam: { near: 0.5, far: 1200.0 } }")
                .expect("клип-плоскости камеры");
        assert_eq!((s.editor_cam.near, s.editor_cam.far), (0.5, 1200.0));
        let text = serde_yaml_ng::to_string(&s).unwrap();
        let back: EditorSettings = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(back.editor_cam, s.editor_cam, "round-trip клип-плоскостей");
    }

    /// Режимы окна: файл без свежих ключей (старый editor_settings.yaml)
    /// грузится оконным режимом и пустым выбором видеорежима — bare
    /// default() тут безопасен (WindowMode::default = Windowed).
    #[test]
    fn window_prefs_missing_keys_default_windowed() {
        let prefs: WindowPrefs = serde_yaml_ng::from_str("{}").expect("пустой WindowPrefs");
        assert_eq!(prefs.mode, crate::window_mode::WindowMode::Windowed);
        assert_eq!(prefs.video_mode, None);
        assert_eq!(WindowPrefs::default(), prefs);
    }

    /// Рендер-пресеты: файл старой версии без свежих ключей грузится
    /// константами мира, а bare `serde(default)` тут — баг (0.0 для
    /// taa_history_alpha замораживал TAA на истории, 0.0 для
    /// pt_temporal_max_frames ломал накопление PT; 0.0 для render_scale
    /// давал бы внутренний кадр нулевого размера; DLAA — третья нога связки
    /// hashed+TAA+DLAA, по умолчанию вкл).
    #[test]
    fn ssrtgi_old_yaml_defaults_and_render_pref_roundtrip() {
        use graphon_render::snapshot::SsrtgiSettings;

        let old: RenderPrefs = serde_yaml_ng::from_str("gi_mode: ssrtgi").unwrap();
        assert_eq!(old.ssrtgi, SsrtgiSettings::default());
        let d = old.ssrtgi;
        assert_eq!(
            (
                d.resolution_divisor,
                d.rays_per_texel,
                d.march_steps,
                d.refinement_steps
            ),
            (4, 1, 14, 4)
        );
        assert_eq!(d.screen_distance.to_bits(), (0.08_f32 * 196.0).to_bits());
        assert_eq!(d.proxy_trace_distance, None);

        let prefs: RenderPrefs = serde_yaml_ng::from_str(
            "gi_mode: ssrtgi\nssrtgi:\n  resolution_divisor: 2\n  rays_per_texel: 4\n  proxy_trace_distance: 8.5\n  intensity: 1.75\n",
        ).unwrap();
        let mut world = crate::world::World::new();
        world.apply_render_prefs(&prefs);
        let s = world.extract(16.0 / 9.0, 50.0, 0.1, 500.0);
        assert!(s.gi_enabled && !s.directional_gi_enabled && !s.probe_gi);
        assert_eq!(s.ssrtgi, prefs.ssrtgi);
        let saved = serde_yaml_ng::to_string(&world.render_prefs()).unwrap();
        let reopened: RenderPrefs = serde_yaml_ng::from_str(&saved).unwrap();
        assert_eq!(reopened.ssrtgi, prefs.ssrtgi);
        assert_eq!(reopened.directional_gi, old.directional_gi);
    }

    #[test]
    fn glass_depth_preference_preserves_transparency_mode_and_legacy_default() {
        let mut world = crate::world::World::new();
        let old: RenderPrefs = serde_yaml_ng::from_str("{}").unwrap();
        assert!(old.glass_depth_enabled);
        let mut prefs = old;
        prefs.glass_depth_enabled = false;
        prefs.transparency_mode = graphon_render::snapshot::TransparencyMode::Sorted;
        world.apply_render_prefs(&prefs);
        let restored: RenderPrefs =
            serde_yaml_ng::from_str(&serde_yaml_ng::to_string(&world.render_prefs()).unwrap())
                .unwrap();
        assert!(!restored.glass_depth_enabled);
        assert_eq!(restored.transparency_mode, prefs.transparency_mode);
        assert!(
            !world
                .extract(16.0 / 9.0, 50.0, 0.1, 500.0)
                .glass_depth_enabled
        );
    }

    #[test]
    fn render_prefs_missing_keys_use_world_constants() {
        let prefs: RenderPrefs = serde_yaml_ng::from_str("{}").expect("пустой RenderPrefs");
        assert_eq!(
            prefs.taa_history_alpha,
            graphon_render::stage::TAA_HISTORY_ALPHA,
            "вес нового кадра TAA — константа, не 0.0"
        );
        assert_eq!(
            prefs.pt_temporal_max_frames,
            graphon_render::stage::PT_TEMPORAL_MAX_FRAMES,
            "лимит кадров PT — константа, не 0.0"
        );
        assert_eq!(prefs.render_scale, 1.0, "масштаб кадра — натив, не 0.0");
        assert_eq!(
            prefs.ssr_roughness_threshold,
            graphon_render::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD,
            "старый YAML получает порог SSR 0.5"
        );
        assert_eq!(
            prefs.gbuffer_normals, "rg16_oct",
            "режим нормалей GBuffer1 — дефолт RG16 float oct (переключён 11-18)"
        );
        assert!(prefs.dlaa_enabled, "DLAA — нога связки по умолчанию вкл");
        assert!(
            !prefs.smaa_enabled,
            "SMAA — отдельный морфологический AA, по умолчанию выкл"
        );
        assert!(prefs.taa_enabled, "TAA — нога связки по умолчанию вкл");
        // Default::default — то же самое (load() падает на него при битом файле).
        assert_eq!(RenderPrefs::default(), prefs);
    }

    /// Тумблеры избранного: добавить/убрать с сохранением порядка.
    #[test]
    fn toggles_add_and_remove() {
        let mut s = EditorSettings::default();
        assert!(s.toggle_folder("meshes"), "добавлена");
        assert!(s.toggle_asset("textures/grid.png"), "добавлен");
        assert!(s.toggle_asset("meshes/crate.glb"), "второй добавлен");
        assert_eq!(s.favorite_assets, ["textures/grid.png", "meshes/crate.glb"]);
        assert!(s.is_folder_favorite("meshes"));
        assert!(!s.toggle_folder("meshes"), "убрана");
        assert_eq!(
            s.favorite_assets,
            ["textures/grid.png", "meshes/crate.glb"],
            "папки не задели ассеты"
        );
        assert!(s.favorite_folders.is_empty());
    }

    /// Переименование ассета/папки (DB1): точная замена у ассета и
    /// префиксная у папки (вместе с ассетами внутри неё).
    #[test]
    fn replace_rel_updates_favorites() {
        let mut s = EditorSettings::default();
        s.favorite_folders = vec!["scenes".into()];
        s.favorite_assets = vec!["scenes/a.png".into(), "meshes/b.glb".into()];
        s.replace_asset_rel("meshes/b.glb", "packs/b.glb");
        assert_eq!(s.favorite_assets, ["scenes/a.png", "packs/b.glb"]);
        s.replace_folder_rel("scenes", "cinematic");
        assert_eq!(s.favorite_folders, ["cinematic"]);
        assert_eq!(
            s.favorite_assets,
            ["cinematic/a.png", "packs/b.glb"],
            "ассет внутри папки уехал с ней"
        );
    }

    /// Сохранённые поиски: upsert по имени заменяет, remove удаляет.
    #[test]
    fn saved_searches_upsert_and_remove() {
        let mut s = EditorSettings::default();
        s.upsert_search(SavedSearch {
            name: "Кубы".into(),
            query: "куб".into(),
            kinds: vec!["Mesh".into()],
        });
        s.upsert_search(SavedSearch {
            name: "Кубы".into(),
            query: "кубик".into(),
            kinds: Vec::new(),
        });
        assert_eq!(s.saved_searches.len(), 1, "замена, не дублирование");
        assert_eq!(s.saved_searches[0].query, "кубик");
        s.remove_search("Кубы");
        assert!(s.saved_searches.is_empty());
    }

    /// YAML туда-обратно: пустые списки не пишутся, поля переживают раунд.
    #[test]
    fn yaml_round_trip() {
        let t = TempDir::new("yaml");
        let path = t.0.join("editor_settings.yaml");
        let mut s = EditorSettings::default();
        s.toggle_folder("scenes");
        s.toggle_asset("sounds/ping.wav");
        s.upsert_search(SavedSearch {
            name: "Текстуры".into(),
            query: "grid".into(),
            kinds: vec!["Texture".into()],
        });
        s.save_to(&path).expect("сохранение");
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, s);
        // Битый файл — настройки по умолчанию, не паника.
        std::fs::write(&path, "{").unwrap();
        assert_eq!(EditorSettings::load_from(&path), None);
    }

    /// Все секции этапа 27 переживают раунд: окно, UI, вьюпорт, сцена.
    #[test]
    fn sections_round_trip() {
        let t = TempDir::new("sections");
        let path = t.0.join("editor_settings.yaml");
        let mut s = EditorSettings::default();
        s.window = WindowPrefs {
            size: [1920, 1080],
            pos: Some([100, 50]),
            maximized: true,
            native_frame: false,
            mode: crate::window_mode::WindowMode::Borderless,
            video_mode: Some(crate::window_mode::VideoModeSel {
                width: 2560,
                height: 1440,
                refresh_mhz: 144_000,
            }),
        };
        s.ui.browser_open = true;
        s.ui.anim_open = false;
        s.ui.settings_open = true;
        s.ui.shader_editor_open = true;
        s.ui.shader_editing = Some("materials/test.gsg".into());
        s.ui.behavior_editor_open = true;
        s.ui.behavior_editing = Some("behaviors/test.geb".into());
        s.ui.render_graph_open = true;
        s.ui.project_open = true;
        s.ui.project_docked = true;
        s.ui.curve_editing = Some("curves/test.gecv".into());
        s.ui.nla_window_open = true;
        s.ui.nla_window_docked = true;
        s.ui.nla_editing = Some("nla/test.genla".into());
        s.ui.machine_window_open = true;
        s.ui.machine_window_docked = false;
        s.ui.machine_editing = Some("machines/test.geam".into());
        s.ui.tool = "scatter".into();
        s.ui.scatter_window_open = true;
        s.ui.scatter_window_docked = true;
        s.ui.outliner_search = "куб".into();
        s.ui.outliner_expanded = vec![7, 42];
        // Вкладка «Параметров» (PM3).
        s.ui.details_tab = "physics".into();
        s.ui.details_category = Some("geometry".into());
        s.ui.browser_cwd = "meshes".into();
        s.ui.browser_expanded = vec!["meshes".into()];
        s.ui.browser_filters.texture = false;
        s.ui.browser_filters.sound = false;
        // Прикрепление окон (этап 29): плавающее → док и обратно.
        s.ui.details_docked = false;
        s.ui.main_docked = true;
        s.ui.anim_docked = true;
        // Раскладка плавающих окон (39e): позиции переживают раунд.
        s.ui.float_rects
            .insert("Анимация".into(), [320.0, 140.0, 480.0, 360.0]);
        s.ui.behavior_editor_docked = true;
        s.viewport.show_grid = false;
        s.viewport.grid_step = 0.5;
        s.viewport.show_icons = false;
        s.viewport.show_icon_labels = true;
        s.viewport.show_ai_debug = true;
        s.viewport.navmesh_color = [12, 34, 56, 78];
        // Фрустумы и оси гизмо (вьюпорт): не-дефолты переживают раунд.
        s.viewport.show_camera_frustums = false;
        s.viewport.gizmo_local = true;
        // Недавние сцены: порядок = свежесть, не сортируется.
        s.ui.recent_scenes = vec!["assets/scenes/demo.ges".into(), "D:/maps/level.ges".into()];
        // Рендер-переключатели (между сессиями): тоглы и ручки переживают раунд.
        s.render.shadows_enabled = false;
        s.render.taa_enabled = false;
        s.render.taa_history_alpha = 0.42;
        s.render.pt_temporal_max_frames = 64.0;
        s.render.gi_mode = "ssrtgi".into();
        s.render.debug_view = "unlit".into();
        s.last_scene = Some("assets/scenes/my.ges".into());
        // Ракурсы камеры по сценам: ключ = путь сцены, поля переживают раунд.
        s.scene_cameras.insert(
            "assets/scenes/my.ges".into(),
            SceneCameraPrefs {
                free_cam: true,
                pos: [3.5, 2.0, -7.25],
                yaw: 1.25,
                pitch: -0.4,
                orbit_radius: 12.0,
                orbit_height: 5.0,
                orbit_target: [0.5, 1.0, 2.0],
                orbit_yaw: 0.75,
                navigation: None,
            },
        );
        // Закладки камеры: слот 1 занят, остальные пусты — раунд файлом.
        let bookmark = SceneCameraPrefs {
            free_cam: false,
            pos: [0.0; 3],
            yaw: 2.5,
            pitch: 0.3,
            orbit_radius: 9.0,
            orbit_height: 4.0,
            orbit_target: [1.0; 3],
            orbit_yaw: 1.0,
            navigation: None,
        };
        s.scene_bookmarks.insert(
            "assets/scenes/my.ges".into(),
            [
                Some(bookmark),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            ],
        );
        s.save_to(&path).expect("сохранение");
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, s);
    }

    /// Поля удалённого окна «Частицы» в старом YAML не мешают загрузке.
    #[test]
    fn legacy_particles_window_fields_are_ignored() {
        let t = TempDir::new("legacy_particles_window");
        let path = t.0.join("editor_settings.yaml");
        std::fs::write(
            &path,
            "ui:\n  particles_open: true\n  particles_docked: true\n",
        )
        .unwrap();
        let loaded = EditorSettings::load_from(&path).expect("старые настройки читаются");
        let mut expected = UiPrefs::default();
        // Существующий serde-default details_tab при явном `ui:` — пустой ключ;
        // apply_ui_settings трактует его как «Нода».
        expected.details_tab.clear();
        assert_eq!(loaded.ui, expected);
    }

    /// Пустой файл настроек = дефолты всех секций (forward-compat: новые
    /// секции появляются у старых файлов сами).
    #[test]
    fn empty_file_gives_defaults() {
        let t = TempDir::new("empty");
        let path = t.0.join("editor_settings.yaml");
        std::fs::write(&path, "{}\n").unwrap();
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded, EditorSettings::default());
        assert_eq!(loaded.window.size, [1280, 720]);
        assert!(loaded.ui.visible && loaded.ui.main_open && loaded.ui.details_open);
        assert!(!loaded.ui.browser_open, "браузер закрыт по умолчанию");
        assert!(
            !loaded.ui.settings_open,
            "окно «Настройки» закрыто по умолчанию"
        );
        // Этап 29: классические доки прикреплены, окна — плавают.
        assert!(loaded.ui.details_docked && loaded.ui.outliner_docked && loaded.ui.browser_docked);
        assert!(
            !loaded.ui.main_docked
                && !loaded.ui.history_docked
                && !loaded.ui.anim_docked
                && !loaded.ui.console_docked
                && !loaded.ui.shader_editor_docked
                && !loaded.ui.behavior_editor_docked,
            "плавающие окна по умолчанию не прикреплены"
        );
        assert!(!loaded.ui.console_open, "консоль закрыта по умолчанию");
        assert!(loaded.ui.machine_window_docked);
        assert!(loaded.ui.scatter_window_open);
        assert!(loaded.viewport.show_grid);
        assert!(!loaded.viewport.show_ai_debug);
        assert_eq!(loaded.viewport.navmesh_color, default_navmesh_color());
        assert!(
            loaded.viewport.show_camera_frustums,
            "фрустумы включены по умолчанию"
        );
        assert!(
            !loaded.viewport.gizmo_local,
            "оси гизмо — мировые по умолчанию"
        );
        assert!(
            loaded.ui.recent_scenes.is_empty(),
            "недавних нет в чистом файле"
        );
    }

    /// Старый файл (только избранное, 15e) читается: новые секции — дефолт.
    #[test]
    fn legacy_favorites_file_still_loads() {
        let t = TempDir::new("legacy");
        let path = t.0.join("editor_settings.yaml");
        // Такой YAML писал этап 15e: только секция избранного.
        std::fs::write(
            &path,
            "favorite_folders:\n- meshes\nfavorite_assets: []\nsaved_searches: []\n",
        )
        .unwrap();
        let loaded = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(loaded.favorite_folders, ["meshes"]);
        assert_eq!(loaded.window, WindowPrefs::default());
        assert_eq!(loaded.ui, UiPrefs::default());
        assert_eq!(loaded.viewport, ViewportPrefs::default());
        assert_eq!(loaded.last_scene, None);
    }

    /// Резолюция пути: GRAPHON_SETTINGS важнее APPDATA, off выключает всё,
    /// без env — APPDATA, затем домашний каталог.
    #[test]
    fn config_path_resolution() {
        use std::ffi::OsStr;
        let off = resolve_config_path(Some(OsStr::new("off")), Some(OsStr::new("A")), None);
        assert_eq!(off, None, "off — чтение и запись выключены");
        let custom = resolve_config_path(
            Some(OsStr::new("D:/tmp/s.yaml")),
            Some(OsStr::new("A")),
            None,
        );
        assert_eq!(custom, Some(PathBuf::from("D:/tmp/s.yaml")));
        let appdata = resolve_config_path(None, Some(OsStr::new("A")), Some(OsStr::new("H")));
        assert_eq!(
            appdata,
            Some(
                PathBuf::from("A")
                    .join("graphon")
                    .join("editor_settings.yaml")
            )
        );
        let home = resolve_config_path(None, None, Some(OsStr::new("H")));
        assert_eq!(
            home,
            Some(PathBuf::from("H").join(".graphon_editor_settings.yaml"))
        );
        assert_eq!(resolve_config_path(None, None, None), None);
    }

    /// Избранные ноды палитры шейдер-графа: toggle true→false и round-trip
    /// через файл (save_to/load_from) — динамические виды сериализуются
    /// с полями, статические тегом kebab-case.
    #[test]
    fn favorite_nodes_toggle_and_yaml_roundtrip() {
        use graphon_render::shader_graph::SgNodeKind;
        let mut s = EditorSettings::default();
        assert!(!s.is_node_favorite(&SgNodeKind::Multiply));
        assert!(
            s.toggle_node_favorite(&SgNodeKind::Multiply),
            "первый toggle — в избранном"
        );
        assert!(
            !s.toggle_node_favorite(&SgNodeKind::Multiply),
            "второй — сняли"
        );
        assert!(s.favorite_nodes.is_empty());

        s.toggle_node_favorite(&SgNodeKind::Multiply);
        s.toggle_node_favorite(&SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        });

        let dir = TempDir::new("fav_nodes");
        let path = dir.0.join("s.yaml");
        s.save_to(&path).expect("сохранение");
        let back = EditorSettings::load_from(&path).expect("загрузка");
        assert_eq!(back.favorite_nodes, s.favorite_nodes);
        assert!(back.is_node_favorite(&SgNodeKind::Multiply));
    }
}

#[cfg(test)]
mod runtime_settings_tests {
    use super::*;
    use graphon_runtime_config::{Key, Value};

    #[test]
    fn old_yaml_does_not_change_runtime_defaults() {
        let prefs: EditorSettings =
            serde_yaml_ng::from_str("render: {render_scale: 0.75}").unwrap();
        assert_eq!(prefs.render.render_scale, 0.75);
        assert!(prefs.runtime.is_empty());
        assert_eq!(prefs.behavior_runtime, BehaviorRuntimePrefs::default());
        let serialized = serde_yaml_ng::to_string(&prefs).unwrap();
        assert!(!serialized.lines().any(|line| line.starts_with("runtime:")));
    }

    #[test]
    fn runtime_round_trip_is_typed_and_does_not_replace_existing_scale() {
        let mut prefs = EditorSettings::default();
        prefs.render.render_scale = 0.75;
        prefs.behavior_runtime.worker_threads = 4;
        prefs
            .runtime
            .set(Key::EncodeThreads, Value::Integer(4))
            .unwrap();
        prefs
            .runtime
            .set(Key::ParallelEncode, Value::Bool(true))
            .unwrap();
        assert!(prefs
            .runtime
            .set(Key::RenderScale, Value::Float(1.0))
            .is_err());

        let serialized = serde_yaml_ng::to_string(&prefs).unwrap();
        assert!(serialized.contains("GRAPHON_ENCODE_THREADS: 4"));
        assert!(serialized.contains("GRAPHON_PARALLEL_ENCODE: true"));
        assert_eq!(
            serde_yaml_ng::from_str::<EditorSettings>(&serialized).unwrap(),
            prefs
        );
    }

    #[test]
    fn malformed_runtime_section_does_not_lose_unrelated_prefs() {
        let prefs: EditorSettings =
            serde_yaml_ng::from_str("render: {render_scale: 0.75}\nruntime: [bad, 42]").unwrap();
        assert_eq!(prefs.render.render_scale, 0.75);
        assert!(prefs.runtime.is_empty());
    }
}

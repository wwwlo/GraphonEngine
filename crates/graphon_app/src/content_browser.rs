//! Content Browser (этап 9): нижняя док-панель в стиле Unreal Engine —
//! слева дерево папок `assets/`, справа сетка ассетов с превью, тулбар с
//! поиском и импортом.
//!
//! Модуль владеет только состоянием панели и её отрисовкой; действия над
//! миром (спавн, назначение текстуры, загрузка сцены, импорт в библиотеки)
//! идут через [`crate::editor::EditorSession`] — там же история undo.
//!
//! Пути ассетов всюду — строки с прямыми слэшами относительно корня
//! `assets/` (как в ссылках сцены: "meshes/crystal.gltf") — сохранение и
//! загрузка сессий стабильны между ОС. Виртуальная папка [`BUILTIN_REL`]
//! («Встроенные») показывает процедурные меши библиотеки.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{
    vec2, Color32, FontId, Id, LayerId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2,
};
use serde::{Deserialize, Serialize};

use crate::editor::EditorSession;
use crate::world::World;

/// Груз для перетаскивания тайла ассета в вьюпорт. pub(crate): дроп
/// (нода ConstantTexture, см. `sg_canvas_surface` + shader_graph_panel).
#[derive(Clone)]
pub(crate) struct DragAsset {
    /// Ключ библиотеки («cube», «file:meshes/x.glb#Body», «assets/sounds/x.wav»).
    pub(crate) key: String,
    /// Отображаемое имя — подпись у курсора при перетаскивании.
    pub(crate) label: String,
    /// Тип — дроп ведёт себя по-разному: меш спавнит объект, звук — эмиттер.
    pub(crate) kind: AssetKind,
    /// Файл ассета (rel от корня) — дроп на строку дерева переносит его.
    /// Пусто у встроенных мешей: они процедурные, файла на диске нет.
    pub(crate) rel: String,
}

/// Конкретная цель asset-drag в текущем кадре. Исполняется общим
/// финализатором или, для Inspector-поля, самим контролом.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AssetDropTarget {
    Folder,
    Entity(u64),
    InspectorField,
    Viewport,
}

/// Транзитный preview: не сохраняется в сессию/настройки и пересоздаётся
/// каждый кадр панелями под указателем.
#[derive(Clone)]
pub(crate) struct AssetDropPreview {
    pub(crate) target: AssetDropTarget,
    pub(crate) rect: Rect,
    pub(crate) action: String,
    pub(crate) valid: bool,
    pub(crate) count: usize,
}

fn asset_drop_preview_id() -> Id {
    Id::new("cb_asset_drop_preview")
}

/// Новый UI-кадр = новый набор целей; протухший hover прошлого кадра не
/// должен сработать после исчезновения панели или строки.
pub fn begin_asset_drag_frame(ctx: &egui::Context, browser: &mut Browser) {
    browser.drop_folder = None;
    ctx.data_mut(|data| data.remove::<AssetDropPreview>(asset_drop_preview_id()));
}

pub(crate) fn asset_drop_preview(ctx: &egui::Context) -> Option<AssetDropPreview> {
    ctx.data(|data| data.get_temp::<AssetDropPreview>(asset_drop_preview_id()))
}

/// Зарегистрировать и подсветить цель под курсором. Более поздняя панель
/// заменяет предыдущую запись — это соответствует порядку верхних окон.
pub(crate) fn register_asset_drop_preview(ui: &egui::Ui, preview: AssetDropPreview) {
    let over = ui.ctx().rect_contains_pointer(ui.layer_id(), preview.rect);
    if !over {
        return;
    }
    let color = if preview.valid {
        ACCENT
    } else {
        crate::theme::STATUS_ERROR
    };
    ui.painter().rect_stroke(
        preview.rect,
        3.0,
        Stroke::new(2.0, color),
        StrokeKind::Inside,
    );
    ui.ctx().data_mut(|data| {
        data.insert_temp(asset_drop_preview_id(), preview);
    });
}

/// Корень ассетов на диске (относительно CWD — так же живут пути сцен).
pub const ROOT: &str = "assets";
/// Виртуальная папка дерева с процедурными мешами (не существует на диске).
pub const BUILTIN_REL: &str = ":builtin";
/// Виртуальная папка «Избранное» (этап 15e): избранные ассеты.
pub const FAVORITES_REL: &str = ":favorites";
/// Virtual folder of mesh assets in the active scene.
pub const ON_LEVEL_REL: &str = ":on_level";
pub const RECENT_REL: &str = ":recent";
/// Assets ordered by import/creation/first-discovery time, not usage history.
pub const RECENTLY_ADDED_REL: &str = ":recently_added";
pub const SPAWN_REL: &str = ":spawn";
pub const COLLECTION_PREFIX: &str = ":collection/";
/// Сторона 3D-превью меша — согласована с graphon_render::preview.
pub const PREVIEW_SIZE: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum RecentlyAddedRange {
    Today,
    #[default]
    Last24Hours,
    Last7Days,
    Last30Days,
}

impl RecentlyAddedRange {
    fn label(self) -> &'static str {
        match self {
            Self::Today => "Сегодня",
            Self::Last24Hours => "Последние 24 часа",
            Self::Last7Days => "Последние 7 дней",
            Self::Last30Days => "Последние 30 дней",
        }
    }

    fn accepts(self, timestamp: u64, now: u64) -> bool {
        if timestamp == 0 {
            return false;
        }
        let age = now.saturating_sub(timestamp);
        match self {
            // Calendar-local midnight would need a timezone dependency; the
            // editor intentionally uses a rolling UTC day for deterministic
            // project behaviour. "Last 24 Hours" is kept as a separate UX
            // preset and may span the previous date.
            Self::Today => age <= 86_400,
            Self::Last24Hours => age <= 86_400,
            Self::Last7Days => age <= 7 * 86_400,
            Self::Last30Days => age <= 30 * 86_400,
        }
    }
}

#[derive(Clone, Debug, Default)]
struct AdvancedFilters {
    kinds: Vec<String>,
    tags: Vec<String>,
    extensions: Vec<String>,
    min_size: Option<u64>,
    max_size: Option<u64>,
    modified_days: Option<u32>,
    created_days: Option<u32>,
    import_status: Option<String>,
    used: Option<bool>,
    missing: Option<bool>,
    duplicate: Option<bool>,
}

impl AdvancedFilters {
    fn is_empty(&self) -> bool {
        self.kinds.is_empty()
            && self.tags.is_empty()
            && self.extensions.is_empty()
            && self.min_size.is_none()
            && self.max_size.is_none()
            && self.modified_days.is_none()
            && self.created_days.is_none()
            && self.import_status.is_none()
            && self.used.is_none()
            && self.missing.is_none()
            && self.duplicate.is_none()
    }

    fn to_query_expr(&self) -> query::QueryExpr {
        use query::{CompareOp as Op, QueryExpr as Expr, QueryField as Field, QueryTerm as Term};
        let mut and = Vec::new();
        let ors = |field, values: &[String]| {
            Expr::Or(
                values
                    .iter()
                    .map(|value| {
                        Expr::Term(Term {
                            field,
                            op: Op::Contains,
                            value: value.clone(),
                        })
                    })
                    .collect(),
            )
        };
        if !self.kinds.is_empty() {
            and.push(ors(Field::Type, &self.kinds));
        }
        for tag in &self.tags {
            and.push(Expr::Term(Term {
                field: Field::Tag,
                op: Op::Contains,
                value: tag.clone(),
            }));
        }
        if !self.extensions.is_empty() {
            and.push(ors(Field::Ext, &self.extensions));
        }
        if let Some(size) = self.min_size {
            and.push(Expr::Term(Term {
                field: Field::Size,
                op: Op::Gt,
                value: size.to_string(),
            }));
        }
        if let Some(size) = self.max_size {
            and.push(Expr::Term(Term {
                field: Field::Size,
                op: Op::Lt,
                value: size.to_string(),
            }));
        }
        if let Some(days) = self.modified_days {
            and.push(Expr::Term(Term {
                field: Field::Modified,
                op: Op::Lt,
                value: format!("{days}d"),
            }));
        }
        if let Some(days) = self.created_days {
            and.push(Expr::Term(Term {
                field: Field::Created,
                op: Op::Lt,
                value: format!("{days}d"),
            }));
        }
        if let Some(status) = &self.import_status {
            and.push(Expr::Term(Term {
                field: Field::ImportStatus,
                op: Op::Eq,
                value: status.clone(),
            }));
        }
        for (field, value) in [
            (Field::Used, self.used),
            (Field::Missing, self.missing),
            (Field::Duplicate, self.duplicate),
        ] {
            if let Some(value) = value {
                and.push(Expr::Term(Term {
                    field,
                    op: Op::Eq,
                    value: value.to_string(),
                }));
            }
        }
        match and.len() {
            0 => Expr::True,
            1 => and.pop().unwrap(),
            _ => Expr::And(and),
        }
    }
}

/// Хранилище готовых 3D-превью (ключ — имя меша в библиотеке). Общее для
/// редактора (чтение → TextureHandle) и рендер-потока (запись результатов
/// оффскрин-рендера).
pub type PreviewStore = Arc<std::sync::Mutex<HashMap<String, egui::ColorImage>>>;

/// Запрос превью материал-шара (SG7d): uid графа, ключ хранилища
/// («sgpreview:{uid}») и запечённый клон графа (ConstantTexture уже
/// переписан в BakedTexture по библиотеке главного потока).
#[derive(Clone, Debug)]
pub struct SgPreviewRequest {
    pub uid: u64,
    pub key: String,
    pub graph: graphon_render::ShaderGraph,
    /// Меш превью (SG27e): сфера/плоскость/куб — выбор редактора.
    pub mesh: graphon_render::mesh::MeshId,
    /// Оверрайды страницы: у .gmat — значения ассета, у .gsg — пусто
    /// (дефолты). uid при этом — корневой граф.
    pub overrides: std::collections::BTreeMap<String, graphon_render::shader_graph::SgParamValue>,
}

/// Запрос превью compute-графа (П.2): dispatch в 256² и readback.
/// Оверрайдов нет — compute-граф параметров через uniform-страницу не
/// читает (собственные буферы несут значения в ресурсах).
#[derive(Clone, Debug)]
pub struct SgComputePreviewRequest {
    pub uid: u64,
    pub key: String,
    pub graph: graphon_render::ShaderGraph,
}

/// Захват превью-стора с восстановлением после poison: UI-поток не должен
/// паниковать на отравленном мьютексе (общий стор UI ↔ рендер-поток);
/// считаем содержимое живым и продолжаем.
pub fn previews_lock(
    previews: &std::sync::Mutex<HashMap<String, egui::ColorImage>>,
) -> std::sync::MutexGuard<'_, HashMap<String, egui::ColorImage>> {
    match previews.lock() {
        Ok(guard) => guard,
        Err(poisoned) => {
            log::warn!("превью: мьютекс отравлен — содержимое принято за живое");
            poisoned.into_inner()
        }
    }
}

/// Размер тайла сетки (иконка) и его ширина вместе с подписью.
const TILE: Vec2 = vec2(92.0, 92.0);
const TILE_W: f32 = 96.0;
const LABEL_H: f32 = 16.0;

// ─── Палитра (тёмная, в духе UE; общие цвета — в theme) ──────────────────

const TILE_BG: Color32 = Color32::from_rgb(0x2a, 0x2b, 0x2e);
const TILE_BG_HOVER: Color32 = crate::theme::HOVER_BG;
const ACCENT: Color32 = crate::theme::ACCENT;
const FOLDER_COLOR: Color32 = crate::theme::FOLDER;
const SCENE_COLOR: Color32 = crate::theme::NODE_COLOR;
const GHOST: Color32 = crate::theme::GHOST;
const TEXT: Color32 = Color32::from_rgb(0xd2, 0xd6, 0xdc);

// Компактные режимы отображения (список/плитка/таблица): высота строки
// и ширины колонок таблицы (шапка — details_header).
const ROW_H: f32 = 22.0;
const TILES_W: f32 = 230.0;
const COL_KIND: f32 = 110.0;
const COL_SIZE: f32 = 70.0;
const COL_MTIME: f32 = 105.0;

// ─── Модель ассетов ──────────────────────────────────────────────────────

/// Включённые типы в фильтре сетки (этап 15e, Unigine-стиль: чипы типов).
/// Serde — секция ui.browser_filters настроек редактора (этап 27).
fn default_true() -> bool {
    true
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct KindFilters {
    pub mesh: bool,
    pub texture: bool,
    pub scene: bool,
    pub prefab: bool,
    pub sound: bool,
    pub skeleton: bool,
    /// Шейдер-графы (.gsg, этап SG5).
    pub shader: bool,
    /// Материалы-ассеты (.gmat, этап 43).
    pub material: bool,
    /// Визуальные скрипты (.geb, этап 23b).
    pub behavior: bool,
    pub ui: bool,
    /// Кривые/градиенты (.gecv).
    pub curve: bool,
    /// Карты ввода (.geim).
    pub input_map: bool,
    /// Навигационные сетки (.genav).
    pub navmesh: bool,
    /// NLA-композиции (.genla) — монтаж анимации поверх клипов скина.
    pub nla: bool,
    /// Анимационные машины (.geam) — записи с кривыми смешивания.
    pub anim_machine: bool,
    /// Последовательности (.geseq) — таймлайн постановочной сцены.
    #[serde(default = "default_true")]
    pub sequence: bool,
}

impl Default for KindFilters {
    fn default() -> Self {
        Self {
            mesh: true,
            texture: true,
            scene: true,
            prefab: true,
            sound: true,
            skeleton: true,
            shader: true,
            material: true,
            behavior: true,
            ui: true,
            curve: true,
            input_map: true,
            navmesh: true,
            nla: true,
            anim_machine: true,
            sequence: true,
        }
    }
}

impl KindFilters {
    /// Пропускает ли фильтр тип (папки не фильтруются).
    fn allows(&self, kind: AssetKind) -> bool {
        match kind {
            AssetKind::Folder => true,
            AssetKind::Mesh => self.mesh,
            AssetKind::Texture => self.texture,
            AssetKind::Scene => self.scene,
            AssetKind::Prefab => self.prefab,
            AssetKind::Sound => self.sound,
            // Клипы анимации живут со скелетами — один фильтр типа.
            AssetKind::Skeleton | AssetKind::AnimationClip => self.skeleton,
            AssetKind::ShaderGraph | AssetKind::ShaderCode | AssetKind::ShaderFunction => {
                self.shader
            }
            AssetKind::Material | AssetKind::DecalMaterial => self.material,
            AssetKind::BehaviorGraph => self.behavior,
            AssetKind::UiDocument => self.ui,
            AssetKind::Curve => self.curve,
            AssetKind::InputMap => self.input_map,
            AssetKind::NavMesh => self.navmesh,
            AssetKind::NlaComposition => self.nla,
            AssetKind::AnimMachine => self.anim_machine,
            AssetKind::Sequence => self.sequence,
            AssetKind::DeformableAsset => self.mesh,
            AssetKind::DeformableMaterial => self.material,
            AssetKind::SdfCollider => self.navmesh,
        }
    }

    /// Живёт только для тестов фильтров.
    #[cfg(test)]
    fn any_off(&self) -> bool {
        !(self.mesh
            && self.texture
            && self.scene
            && self.prefab
            && self.sound
            && self.skeleton
            && self.shader
            && self.behavior
            && self.curve
            && self.input_map
            && self.navmesh
            && self.nla
            && self.anim_machine)
    }

    /// Имена включённых типов (сериализация в сохранённый поиск).
    fn enabled_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.mesh {
            out.push("Mesh".into());
        }
        if self.texture {
            out.push("Texture".into());
        }
        if self.scene {
            out.push("Scene".into());
        }
        if self.prefab {
            out.push("Prefab".into());
        }
        if self.sound {
            out.push("Sound".into());
        }
        if self.skeleton {
            out.push("Skeleton".into());
        }
        out
    }

    /// Применить имена из сохранённого поиска (все включены, если пусто).
    fn set_from_names(&mut self, names: &[String]) {
        let has = |n: &str| names.iter().any(|s| s == n);
        self.mesh = names.is_empty() || has("Mesh");
        self.texture = names.is_empty() || has("Texture");
        self.scene = names.is_empty() || has("Scene");
        self.prefab = names.is_empty() || has("Prefab");
        self.sound = names.is_empty() || has("Sound");
        self.skeleton = names.is_empty() || has("Skeleton");
    }
}

/// Тип ассета (классификация по расширению; нераспознанные файлы не
/// показываются вовсе — служебные .bin рядом с .gltf, временные файлы,
/// .meta реестра ассетов).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssetKind {
    Folder,
    /// glTF/GLB — на диске; сетка раскрывает файл в тайлы по мешам внутри.
    /// .gem (этап 16c) — нативный формат, один меш на файл. .blend (источник
    /// Blender) из сетки скрыт — виден только его экспорт .gem (BL6).
    Mesh,
    /// PNG-альбедо.
    Texture,
    /// Сцена .ges (этап 14a).
    Scene,
    /// Префаб .gesp (этап 14a: только виден; спавн/DnD — этап 14b).
    Prefab,
    /// WAV — на диске; двойной клик — превью, драг — эмиттер (этап 11d).
    Sound,
    /// Скелет + клипы .gesk (этап 16c): ассет-данные, не спавнится.
    Skeleton,
    /// Клипы анимации .gean (AN1): отдельные ассеты клипов (как
    /// AnimationSequence в UE5 / .anim в Unity); вливаются в скин меша
    /// с тем же именем скелета при его загрузке, сами не спавнятся.
    AnimationClip,
    /// Шейдер-граф .gsg (этап SG5): двойной клик — редактор графа (SG6),
    /// драг на выделенный объект — назначить материалу.
    ShaderGraph,
    /// Материал-ассет .gmat (этап 43): полный материал — шейдер+текстура+
    /// PBR+параметры; драг на объект/поверхность — назначить ссылкой.
    Material,
    /// Материал декали .gdm (этап 50b): текстуры + параметры каналов;
    /// драг на выделенную декаль — назначить ссылкой.
    DecalMaterial,
    /// Визуальный скрипт .geb (этап 23b): двойной клик — редактор скрипта,
    /// драг на выделенный объект — назначить сущности.
    BehaviorGraph,
    /// Игровой UI .gui (Этап 2, docs/ui.md): двойной клик — дизайнер
    /// «Интерфейс»; рантайм читает ссылку из настроек сцены (ui_doc).
    UiDocument,
    /// Исходник шейдера .wgsl (SG14b): «Импорт как граф» → соседний .gsg.
    ShaderCode,
    /// Граф-функция .gsf (SG19): тело `fn sg_fn_*`, вызывается нодой
    /// FunctionCall из .gsg; двойной клик — тот же редактор графа.
    /// Кривая/градиент .gecv: разделяемый MinMaxCurve/ColorGradient.
    /// Двойной клик — редактор кривой, драг — на поле кривой в панели
    /// частиц (пикер). Во вьюпорт не спавнится.
    Curve,
    /// Карта ввода .geim: действия → привязки, оси → «плюс/минус».
    /// Двойной клик — окно «Ввод» (ребиндинг/правка ассета).
    InputMap,
    /// Навмеш .genav: запечённые Recast-стилем проходимые ячейки уровня
    /// (один на сцену). Двойной клик — окно «Навмеш» (перезапекание);
    /// рождается запеканием, не создаётся пустым.
    NavMesh,
    /// NLA-композиция .genla: дорожки со стрипами под кости (клип/ключи/
    /// шум; rep/add/sub). Двойной клик — окно «НЛА» (монтаж поверх клипов
    /// скина); во вьюпорт не спавнится.
    NlaComposition,
    /// Анимационная машина .geam: пассивный список записей на скелет —
    /// клип + свои кривые входа/выхода; переходы гоняет behavior-граф.
    /// Двойной клик — окно «Анимационная машина»; во вьюпорт не спавнится.
    AnimMachine,
    /// Последовательность .geseq: таймлайн сцены (камеры/объекты/свет/
    /// пост/анимация/события); двойной клик — окно «Последовательность»,
    /// назначение сцене — кнопкой панели.
    Sequence,
    ShaderFunction,
    DeformableAsset,
    DeformableMaterial,
    SdfCollider,
}

/// Запись листинга: имя, путь относительно корня (с «/»), тип, размер и
/// время изменения (таблица «Таблица»).
#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub name: String,
    pub rel: String,
    pub kind: AssetKind,
    /// Размер файла в байтах (папки — 0, в таблице показывается «—»).
    pub size: u64,
    /// Время изменения файла (не читалось — None → «—»).
    pub modified: Option<std::time::SystemTime>,
}

impl AssetEntry {
    fn new(name: String, rel: String, kind: AssetKind, meta: Option<std::fs::Metadata>) -> Self {
        let (size, modified) = match &meta {
            Some(m) => (m.len(), m.modified().ok()),
            None => (0, None),
        };
        Self {
            name,
            rel,
            kind,
            size,
            modified,
        }
    }
}

/// Режим отображения ассетов (как виды проводника Windows).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ViewMode {
    /// Крупные значки — сетка 124² + подпись.
    LargeIcons,
    /// Обычные значки — сетка 92² + подпись (как было с этапа 9).
    #[default]
    Icons,
    /// Мелкие значки — иконка + имя, переносом в несколько колонок.
    SmallIcons,
    /// Список — одна колонка, иконка + имя.
    List,
    /// Таблица — колонки: имя, тип, размер, изменён.
    Details,
    /// Плитка — иконка слева, имя и тип справа.
    Tiles,
}

impl ViewMode {
    /// Ключ для YAML настроек (как `details_tab` у вкладок «Параметров»).
    pub fn key(self) -> &'static str {
        match self {
            ViewMode::LargeIcons => "large",
            ViewMode::Icons => "icons",
            ViewMode::SmallIcons => "small",
            ViewMode::List => "list",
            ViewMode::Details => "details",
            ViewMode::Tiles => "tiles",
        }
    }

    /// Из ключа настроек; неизвестный — обычные значки.
    pub fn from_key(key: &str) -> Self {
        match key {
            "large" => ViewMode::LargeIcons,
            "small" => ViewMode::SmallIcons,
            "list" => ViewMode::List,
            "details" => ViewMode::Details,
            "tiles" => ViewMode::Tiles,
            _ => ViewMode::Icons,
        }
    }

    /// Подпись в дропдауне тулбара.
    fn label(self) -> &'static str {
        match self {
            ViewMode::LargeIcons => "Крупные значки",
            ViewMode::Icons => "Обычные значки",
            ViewMode::SmallIcons => "Мелкие значки",
            ViewMode::List => "Список",
            ViewMode::Details => "Таблица",
            ViewMode::Tiles => "Плитка",
        }
    }

    /// Все режимы для дропдауна (порядок как в проводнике).
    const ALL: [ViewMode; 6] = [
        ViewMode::LargeIcons,
        ViewMode::Icons,
        ViewMode::SmallIcons,
        ViewMode::List,
        ViewMode::Details,
        ViewMode::Tiles,
    ];
}

/// Классификация файла по расширению имени. None — файл скрыт из браузера.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum BrowserSort {
    #[default]
    Name,
    Kind,
    Size,
    Modified,
}

impl BrowserSort {
    fn label(self) -> &'static str {
        match self {
            Self::Name => "Имя",
            Self::Kind => "Тип",
            Self::Size => "Размер",
            Self::Modified => "Изменён",
        }
    }
}

/// Search AND terms, with optional name:, path:, type:, ext: or !negative.
fn matches_asset_query(entry: &AssetEntry, query: &str) -> bool {
    let name = entry.name.to_lowercase();
    let path = entry.rel.to_lowercase();
    let kind = match entry.kind {
        AssetKind::Mesh => "mesh model",
        AssetKind::Texture => "texture image",
        AssetKind::Scene => "scene",
        AssetKind::Prefab => "prefab",
        AssetKind::Sound => "sound audio",
        AssetKind::Skeleton => "skeleton",
        AssetKind::AnimationClip => "animation clip",
        AssetKind::ShaderGraph => "shader graph",
        AssetKind::Material => "material",
        AssetKind::DecalMaterial => "decal material",
        AssetKind::BehaviorGraph => "behavior script graph",
        AssetKind::UiDocument => "ui document",
        AssetKind::ShaderCode => "shader wgsl",
        AssetKind::ShaderFunction => "shader function",
        AssetKind::Curve => "curve gradient",
        AssetKind::InputMap => "input",
        AssetKind::NavMesh => "navmesh",
        AssetKind::NlaComposition => "nla animation",
        AssetKind::AnimMachine => "animation machine",
        AssetKind::Sequence => "sequence",
        AssetKind::DeformableAsset => "cloth softbody deformable",
        AssetKind::DeformableMaterial => "deformable material",
        AssetKind::SdfCollider => "sdf collider",
        AssetKind::Folder => "folder",
    };
    query.split_whitespace().all(|raw| {
        let (negative, raw) = match raw.strip_prefix('!') {
            Some(part) => (true, part),
            None => (false, raw),
        };
        let term = raw.to_lowercase();
        let yes = if let Some((field, value)) = term.split_once(':') {
            match field {
                "name" => name.contains(value),
                "path" => path.contains(value),
                "type" | "kind" => kind.contains(value),
                "ext" => name.rsplit_once('.').is_some_and(|(_, ext)| ext == value),
                _ => name.contains(&term) || path.contains(&term),
            }
        } else {
            name.contains(&term) || path.contains(&term)
        };
        yes != negative
    })
}

fn matches_asset_query_with_tags(
    entry: &AssetEntry,
    query: &str,
    tags: &std::collections::BTreeMap<String, Vec<String>>,
) -> bool {
    let ordinary: Vec<&str> = query
        .split_whitespace()
        .filter(|term| !term.trim_start_matches('!').starts_with("tag:"))
        .collect();
    if !matches_asset_query(entry, &ordinary.join(" ")) {
        return false;
    }
    query
        .split_whitespace()
        .filter_map(|raw| {
            let (negative, term) = raw
                .strip_prefix('!')
                .map_or((false, raw), |term| (true, term));
            term.strip_prefix("tag:").map(|tag| (negative, tag))
        })
        .all(|(negative, tag)| {
            let has_tag = tags
                .get(&entry.rel)
                .is_some_and(|tags| tags.iter().any(|value| value.eq_ignore_ascii_case(tag)));
            has_tag != negative
        })
}

fn sort_asset_entries(entries: &mut [AssetEntry], sort: BrowserSort, descending: bool) {
    entries.sort_by(|a, b| {
        // Keep directories before files in either direction.
        let folders = (b.kind == AssetKind::Folder).cmp(&(a.kind == AssetKind::Folder));
        if folders != std::cmp::Ordering::Equal {
            return folders;
        }
        let order = match sort {
            BrowserSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            BrowserSort::Kind => kind_name(a.kind).cmp(kind_name(b.kind)),
            BrowserSort::Size => a.size.cmp(&b.size),
            BrowserSort::Modified => a.modified.cmp(&b.modified),
        };
        let order = if descending { order.reverse() } else { order };
        order.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn classify(file_name: &str) -> Option<AssetKind> {
    let ext = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" | "blend" | "gem" => Some(AssetKind::Mesh),
        // SpeedTree raw XML: источник растительности; дроп/реимпорт
        // конвертируют в первоклассный .gem (как .blend, speedtree.rs).
        "xml" => Some(AssetKind::Mesh),
        // Текстуры: png/exr как прежде + источники импорта (jpg/tga/hdr).
        "png" | "exr" | "hdr" | "jpg" | "jpeg" | "tga" => Some(AssetKind::Texture),
        "ges" => Some(AssetKind::Scene),
        "gesp" => Some(AssetKind::Prefab),
        // Звук (37a): wav + сжатые ogg/mp3/flac.
        "wav" | "ogg" | "mp3" | "flac" => Some(AssetKind::Sound),
        // .gesk — скелет+клипы; .gskel (52a) — ассет скелета на несколько
        // мешей (merge при загрузке, 52b). Вид в браузере общий.
        "gesk" | "gskel" => Some(AssetKind::Skeleton),
        "gean" => Some(AssetKind::AnimationClip),
        "gsg" => Some(AssetKind::ShaderGraph),
        "gmat" => Some(AssetKind::Material),
        "gdm" => Some(AssetKind::DecalMaterial),
        "geb" => Some(AssetKind::BehaviorGraph),
        "gui" => Some(AssetKind::UiDocument),
        "wgsl" => Some(AssetKind::ShaderCode),
        "gsf" => Some(AssetKind::ShaderFunction),
        "gecv" => Some(AssetKind::Curve),
        "geim" => Some(AssetKind::InputMap),
        "genav" => Some(AssetKind::NavMesh),
        "genla" => Some(AssetKind::NlaComposition),
        "geam" => Some(AssetKind::AnimMachine),
        "geseq" => Some(AssetKind::Sequence),
        "gdf" => Some(AssetKind::DeformableAsset),
        "gdfm" => Some(AssetKind::DeformableMaterial),
        "gsdf" => Some(AssetKind::SdfCollider),
        _ => None,
    }
}

/// Подкаталог корня для типа ассета (куда импорт кладёт файл).
pub fn subdir_of(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh | AssetKind::Skeleton | AssetKind::AnimationClip => "meshes",
        AssetKind::Texture => "textures",
        AssetKind::Scene => "scenes",
        AssetKind::Prefab => "prefabs",
        AssetKind::Sound => "sounds",
        // Материалы — своя папка (43): не шейдеры, ссылается на них.
        AssetKind::Material => "materials",
        // Материалы декалей — тоже своя папка (50b).
        AssetKind::DecalMaterial => "decals",
        AssetKind::ShaderGraph | AssetKind::ShaderCode | AssetKind::ShaderFunction => {
            "shader_graphs"
        }
        AssetKind::BehaviorGraph => "behaviors",
        AssetKind::UiDocument => "ui",
        AssetKind::Curve => "curves",
        AssetKind::InputMap => "input",
        // Запечённые сетки (55): одна на сцену, кладётся запеканием.
        AssetKind::NavMesh => "nav",
        // Монтажи анимации — рядом с клипами/скелетами.
        AssetKind::NlaComposition | AssetKind::AnimMachine => "anims",
        // Последовательности — свой каталог постановочных сцен.
        AssetKind::Sequence => "sequences",
        AssetKind::DeformableAsset => "deformables",
        AssetKind::DeformableMaterial => "deformables/materials",
        AssetKind::SdfCollider => "deformables/colliders",
        AssetKind::Folder => "",
    }
}

/// Листинг папки: сначала подпапки, затем файлы (в обоих — по алфавиту без
/// учёта регистра). Скрытые/служебные файлы отсеяны классификацией; .blend и
/// SpeedTree raw XML (источники) скрыты сознательно — в сетке виден только
/// нативный экспорт .gem (автоэкспорт при импорте, BL6 / speedtree.rs).
/// classify по-прежнему отдаёт их Mesh: дроп-импорт и реимпорт по вотчеру
/// диспатчатся по classify.
pub fn scan_dir(root: &Path, rel: &str) -> Vec<AssetEntry> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for e in read.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let meta = e.metadata().ok();
        let entry = |kind| AssetEntry::new(name.clone(), child.clone(), kind, meta.clone());
        if ft.is_dir() {
            folders.push(entry(AssetKind::Folder));
        } else if !is_blend(Path::new(&name)) && !is_speedtree_raw(Path::new(&name)) {
            if let Some(kind) = classify(&name) {
                files.push(entry(kind));
            }
        }
    }
    let by_name =
        |a: &AssetEntry, b: &AssetEntry| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    folders.sort_by(by_name);
    files.sort_by(by_name);
    folders.extend(files);
    folders
}

/// Все папки дерева (дерево рисуется по кэшу, без ре-скана каждый кадр).
pub fn walk_dirs(root: &Path, rel: &str, out: &mut Vec<String>) {
    for e in scan_dir(root, rel) {
        if e.kind == AssetKind::Folder {
            out.push(e.rel.clone());
            walk_dirs(root, &e.rel, out);
        }
    }
}

/// Рекурсивный обход файлов корня (поиск — плоский список по всему дереву).
pub fn walk_files(root: &Path, rel: &str, out: &mut Vec<AssetEntry>) {
    for e in scan_dir(root, rel) {
        match e.kind {
            AssetKind::Folder => walk_files(root, &e.rel, out),
            _ => out.push(e),
        }
    }
}

/// Поиск по всему дереву: имя файла содержит подстроку (без регистра).
pub fn search_all(root: &Path, query: &str) -> Vec<AssetEntry> {
    let q = query.to_lowercase();
    let mut out = Vec::new();
    walk_files(root, "", &mut out);
    out.retain(|e| e.name.to_lowercase().contains(&q));
    out
}

/// Родительский путь rel-строки ("" у корневых).
fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Последний сегмент rel-строки.
fn last_seg(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

// === этап R7: механический вынос без изменения логики ===
pub(crate) mod asset_ops;
mod fs_ops;
#[cfg(test)]
mod fs_tests;
mod icons;
mod import_params;
pub(crate) mod query;
#[cfg(test)]
pub(crate) mod tests;
mod tiles;

pub use asset_ops::*;
pub(crate) use asset_ops::*;
pub use fs_ops::*;
pub(crate) use fs_ops::*;
pub use icons::*;
pub(crate) use icons::*;
pub use import_params::*;
pub(crate) use import_params::*;
pub use tiles::*;
pub(crate) use tiles::*;

/// Поверхность живого холста шейдер-графа (окно или док) в координатах
/// экрана прошлого кадра. Релиз текстуры над ней НЕ съедается дропом
/// браузера: snarl_ui рисуется ниже по кадру и ставит ноду ConstantTexture.
/// Окно с .gmat холста snarl не содержит — груз отдаётся обычному пути.
fn sg_canvas_surface(session: &EditorSession) -> Option<egui::Rect> {
    if !session.shader_editor_open {
        return None;
    }
    let editing_graph = session
        .shader_editing
        .as_deref()
        .is_none_or(|r| r.is_empty() || r.ends_with(".gsg"));
    if !editing_graph {
        return None;
    }
    if session.shader_editor_docked {
        session.shader_panel.dock_rect
    } else {
        let title = format!(
            "{} — {}",
            crate::editor::WIN_SHADER_GRAPH,
            session.shader_panel.name
        );
        session.float_rect_of(&title).map(|r| egui::Rect {
            min: egui::pos2(r[0], r[1]),
            max: egui::pos2(r[0] + r[2], r[1] + r[3]),
        })
    }
}

// ─── Состояние панели ────────────────────────────────────────────────────

/// Состояние Content Browser (живёт в [`crate::editor::EditorSession`]).
struct BrowserTile {
    entry_index: usize,
    mesh_name: Option<String>,
    key: String,
}

#[derive(Default)]
pub struct Browser {
    /// Панель показана (Ctrl+B; F1 прячет весь UI — см. session.visible).
    pub open: bool,
    /// Прикреплена нижним доком (этап 29); false — плавающее окно.
    /// По умолчанию true — выставляется при создании сессии
    /// (EditorUi::new; derive(Default) даёт false, как у прочих окон).
    pub docked: bool,
    /// Последняя «здоровая» высота нижнего дока в points. В отличие от
    /// egui PanelState это значение переносится между запусками редактора.
    pub dock_height: Option<f32>,
    /// Показанная папка (rel от корня; "" — корень, [`BUILTIN_REL`] —
    /// процедурные меши).
    cwd: String,
    /// Раскрытые узлы дерева.
    expanded: HashSet<String>,
    /// Кэш листинга текущей папки/поиска (None — пересканировать).
    listing: Option<std::sync::Arc<Vec<AssetEntry>>>,
    /// UI catalog derived from the persistent AssetDatabase, never from a
    /// recursive filesystem walk during search/filter/navigation.
    catalog: Option<Vec<AssetEntry>>,
    index_revision: u64,
    indexed_records: HashMap<String, crate::asset_db::AssetEntry>,
    refs_snapshot: crate::refs_index::RefsIndex,
    refs_signature: u64,
    duplicate_hashes: HashSet<u64>,
    missing_targets: HashSet<String>,
    collections_migrated: bool,
    recently_added_range: RecentlyAddedRange,
    filter_panel_open: bool,
    advanced_filters: AdvancedFilters,
    query_error: Option<String>,
    search_history: Vec<String>,
    render_tiles: Arc<Vec<BrowserTile>>,
    render_dirty: bool,
    render_lod: HashSet<String>,
    scene_counts: HashMap<String, usize>,
    sort_by: BrowserSort,
    sort_desc: bool,
    new_collection_name: String,
    collection_editing: Option<String>,
    collection_edit_buffer: String,
    tag_input: String,
    recent_selection: Option<String>,
    /// Поиск по всему дереву (непустой — сетка показывает его результаты).
    search: String,
    /// Подсветка выбранного тайла (ключ = rel файла или ключ меша) — якорь
    /// выделения.
    selected: Option<String>,
    /// Мультивыделение поверх якоря: Ctrl-клик тоглит ключ, Shift-клик
    /// заменяет на диапазон от якоря по `order`.
    selected_extra: Vec<String>,
    /// Ключи тайлов в порядке отрисовки текущего листинга (пересчёт в начале
    /// кадра тела панели) — основа Shift-диапазона.
    order: Vec<String>,
    /// Кэш имён мешей glTF-файлов (rel → имена; пустой вектор — файл не
    /// читается, тайл один на файл).
    mesh_names: HashMap<String, Vec<String>>,
    /// Раскрытые LOD-группы меш-файлов (49b-UI): ключ «rel#base». По
    /// умолчанию группа `<base>_LOD0..n` свёрнута — в сетке видна только
    /// голова `_LOD0`, стрелка у её тайла тоглит раскрытие.
    lod_expanded: HashSet<String>,
    /// Все папки дерева — кэш для дерева без ре-скана на кадр.
    tree_dirs: Vec<String>,
    /// Per-folder catalog offsets; directory navigation does not scan all assets.
    folder_files: HashMap<String, Vec<usize>>,
    /// Per-folder child directories; avoids scanning the full tree on navigation.
    folder_subdirs: HashMap<String, Vec<String>>,
    /// Декодированные миниатюры PNG (rel → None = файл не читается).
    thumb_images: HashMap<String, Option<egui::ColorImage>>,
    /// Read-only decode на фоновом worker; запускается при первой миниатюре.
    thumb_executor: Option<crate::background::BackgroundExecutor>,
    /// Поколение каждого rel: ответ до invalidate отбрасывается.
    thumb_generations: HashMap<String, u64>,
    /// Уже отправленные rel: пока worker занят, виджет не читает `.meta`.
    thumb_pending: HashSet<String>,
    /// GPU-текстуры миниатюр (создаются лениво, живут до закрытия панели).
    /// Паблик для инвалидации превью графов из панели (SG7d).
    pub thumbs: HashMap<String, egui::TextureHandle>,
    /// Размер вьюпорта в физ. пикселях (кадр от build()) — точка спавна.
    pub win_px: (f32, f32),
    /// Верхняя граница панели в поинтах (кадр от browser_ui): дроп ниже —
    /// это панель, выше — вьюпорт.
    panel_top: Option<f32>,
    /// Очередь запросов 3D-превью (id, имя меша) — рендер-потоку через
    /// Job::Frame (drain каждый кадр из main.rs).
    preview_requests: Vec<(u32, String)>,
    /// Очередь запросов превью материал-шара (SG7d): uid + ключ хранилища +
    /// запечённый клон графа (текстуры запекаются на главном потоке, где
    /// живёт библиотека).
    pub(crate) sg_preview_requests: Vec<SgPreviewRequest>,
    /// Очередь запросов превью compute-графов (П.2): dispatch в 256².
    pub(crate) sg_compute_requests: Vec<SgComputePreviewRequest>,
    /// Ключи, уже отправленные на рендер превью (без повторных запросов).
    /// Паблик для инвалидации превью графов из панели (SG7d).
    pub pending_previews: HashSet<String>,
    /// Очередь play/stop превью звука (ключи буферов) — аудиосистеме через
    /// main.rs (этап 11d): двойной клик по WAV-тайлу.
    sound_requests: Vec<String>,
    /// Фильтр по типам (этап 15e): чипы в тулбаре, мультивыбор.
    pub filters: KindFilters,
    /// Режим отображения ассетов (виды проводника: значки/список/таблица…).
    pub view: ViewMode,
    /// Панель «Параметры ассета» показана (этап 15e, справа в панели).
    pub params_open: bool,
    /// Пользовательские настройки браузера (избранное, сохранённые
    /// поиски) — этап 15e; грузятся при старте редактора.
    pub settings: crate::editor_settings::EditorSettings,
    /// Каналы текстуры в панели параметров: [R, G, B, A].
    pub tex_channels: [bool; 4],
    /// Кэш превью параметров: (rel, маска, GPU-текстура).
    params_tex: Option<(String, [bool; 4], egui::TextureHandle)>,
    /// Editor-only interactive asset preview, separate from cached tile images.
    orbit_asset: Option<String>,
    orbit_yaw: f32,
    orbit_pitch: f32,
    orbit_distance: f32,
    orbit_last_request_time: f64,
    orbit_requested_key: Option<String>,
    orbit_texture: Option<(String, egui::TextureHandle)>,
    /// Папка-цель переноса при драге из сетки (rel; строки дерева и тайлы
    /// папок выставляют её, пока над ними висит груз).
    drop_folder: Option<String>,
    /// Папка в inline-переименовании (rel) — строка дерева рисует TextEdit.
    editing: Option<String>,
    /// Буфер inline-редактирования / попапа переименования.
    edit_buffer: String,
    /// Попап переименования файла (rel).
    rename_file: Option<String>,
    /// Буфер попапа переименования файла.
    rename_buffer: String,
    /// Диалог безвозвратного удаления: цели (rel, is_dir) из контекст-меню
    /// или клавиши Delete. Пока Some — браузер рисует подтверждение
    /// (паттерн rename_file/rename_popup).
    delete_pending: Option<Vec<(String, bool)>>,
    /// Поле запроса фокуса TextEdit: выставляется вместе с `editing`/
    /// `rename_file`, съедается на первом кадре редактирования.
    edit_focus_pending: bool,
    /// Файлы, перетащенные из проводника ОС (DB2): копятся в
    /// window_event, импортируются в текущую папку браузера.
    pub os_drops: Vec<PathBuf>,
    /// Над окном висят файлы из проводника — рамка-подсказка.
    pub os_hover: bool,
    /// Черновик настроек импорта текстуры (rel, настройки): egui —
    /// immediate mode, без черновика правка виджета перечитывается из
    /// .meta каждый кадр и мгновенно откатывается. Сбрасывается сменой
    /// выделения (rel в ключе) и перезаписывается после «Применить».
    pub tex_draft: Option<(String, crate::texture_import::TextureSettings)>,
    /// Черновик настроек импорта меша — тот же механизм.
    pub mesh_draft: Option<(String, crate::asset_ids::ImportSettings)>,
}

impl Browser {
    /// Drain очереди запросов превью (кадр main.rs → Job::Frame).
    pub fn take_preview_requests(&mut self) -> Vec<(u32, String)> {
        std::mem::take(&mut self.preview_requests)
    }

    /// Drain очереди превью материал-шара (SG7d, кадр main.rs → Job::Frame).
    pub fn take_sg_preview_requests(&mut self) -> Vec<SgPreviewRequest> {
        std::mem::take(&mut self.sg_preview_requests)
    }

    /// Drain очереди превью compute-графов (П.2, кадр main.rs → Job::Frame).
    pub fn take_sg_compute_requests(&mut self) -> Vec<SgComputePreviewRequest> {
        std::mem::take(&mut self.sg_compute_requests)
    }

    /// Drain очереди play/stop превью звука (кадр main.rs → аудиосистема).
    pub fn take_sound_requests(&mut self) -> Vec<String> {
        std::mem::take(&mut self.sound_requests)
    }

    /// Запрос превью звука по ключу (инспектор эмиттера, 37c): тот же
    /// канал, что клик по тайлу — toggle (повтор того же ключа — стоп).
    pub fn request_sound_preview(&mut self, key: &str) {
        self.sound_requests.push(key.to_string());
    }

    /// Смена показанной папки: сброс поиска и листинга.
    /// pub — восстановление папки из настроек редактора (этап 27).
    pub fn navigate(&mut self, rel: &str) {
        self.cwd = rel.to_string();
        self.search.clear();
        self.listing = None;
    }

    /// Текущая папка (rel) — снапшот настроек редактора (этап 27).
    pub fn cwd_rel(&self) -> &str {
        &self.cwd
    }

    /// Строка поиска — снапшот настроек (этап 27).
    pub fn search_str(&self) -> &str {
        &self.search
    }

    /// Задать поиск (восстановление настроек): сброс кэша листинга.
    pub fn set_search_str(&mut self, s: String) {
        self.search = s;
        self.listing = None;
    }

    /// Раскрытые узлы дерева — сортированный список (HashSet сам по себе
    /// даёт случайный порядок; сортировка держит YAML настроек стабильным).
    pub fn expanded_vec(&self) -> Vec<String> {
        let mut v: Vec<String> = self.expanded.iter().cloned().collect();
        v.sort();
        v
    }

    /// Восстановить раскрытые узлы дерева (этап 27).
    pub fn set_expanded_vec(&mut self, v: Vec<String>) {
        self.expanded = v.into_iter().collect();
    }

    /// Открыть панель сразу в папке (смоук-хук GRAPHON_PANEL=browser).
    pub fn open_in(&mut self, rel: &str) {
        self.open = true;
        self.navigate(rel);
    }

    /// Поставить read-only decode миниатюры в фон. Повтор того же поколения
    /// дедуплицируется executor'ом, запись `.meta` сюда не попадает.
    pub(crate) fn request_thumb(&mut self, rel: &str, resolved: PathBuf) {
        if !self.thumb_pending.insert(rel.to_string()) {
            return;
        }
        let generation = self.thumb_generations.get(rel).copied().unwrap_or(0);
        let key = crate::background::TaskKey::new("texture-thumb", rel, generation);
        let executor = self
            .thumb_executor
            .get_or_insert_with(|| crate::background::BackgroundExecutor::new(1, 64));
        let result = executor.try_submit(key, move |_| {
            let decoded = crate::texture_import::load_texture_at_runtime(&resolved)
                .ok()
                .map(|(rgba, w, h, _)| {
                    let (bytes, tw, th) = fs_ops::downsample_rgba(&rgba, w, h, 128);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &bytes)
                });
            decoded
        });
        if matches!(
            result,
            Err(crate::background::SubmitError::QueueFull)
                | Err(crate::background::SubmitError::Shutdown)
        ) {
            self.thumb_pending.remove(rel);
        }
    }

    /// Применить готовые миниатюры на главном потоке. Ответ старого
    /// поколения не может вернуться в кэш после invalidate.
    pub(crate) fn poll_thumbs(&mut self) {
        let Some(executor) = &self.thumb_executor else {
            return;
        };
        for completion in executor.drain_ready() {
            if !completion.is_current() {
                continue;
            }
            let generation = completion.key.generation;
            let rel = completion.key.id.clone();
            if self.thumb_generations.get(&rel).copied().unwrap_or(0) != generation {
                continue;
            }
            self.thumb_pending.remove(&rel);
            match completion.downcast::<Option<egui::ColorImage>>() {
                Ok(image) => {
                    self.thumb_images.insert(rel, image);
                }
                Err(error) => {
                    log::warn!("фоновая миниатюра {rel}: {error:?}");
                    self.thumb_images.insert(rel, None);
                }
            }
        }
    }

    /// Полная инвалидация кэшей (кнопка «Обновить», импорт, вотчер).
    pub fn invalidate(&mut self) {
        self.listing = None;
        self.catalog = None;
        self.render_dirty = true;
        self.mesh_names.clear();
        self.tree_dirs.clear();
    }

    /// Точечная инвалидация одного ассета (вотчер, этап 15d): листинг,
    /// кэш имён мешей и превью файла — ключи превью мешей начинаются с
    /// «file:{rel}».
    pub fn invalidate_asset(&mut self, rel: &str) {
        self.listing = None;
        self.catalog = None;
        self.render_dirty = true;
        self.mesh_names.remove(rel);
        let generation = self.thumb_generations.get(rel).copied().unwrap_or(0);
        if let Some(executor) = &self.thumb_executor {
            executor.cancel(&crate::background::TaskKey::new(
                "texture-thumb",
                rel,
                generation,
            ));
        }
        self.thumb_generations
            .insert(rel.to_string(), generation.wrapping_add(1));
        self.thumb_pending.remove(rel);
        self.thumb_images.remove(rel);
        let mesh_prefix = format!("file:{rel}");
        let keys: Vec<String> = self
            .thumbs
            .keys()
            .filter(|k| k.as_str() == rel || k.starts_with(&mesh_prefix))
            .cloned()
            .collect();
        for k in keys {
            self.thumbs.remove(&k);
            self.pending_previews.remove(&k);
        }
    }

    /// Вычистка состояния панели под подтверждённо удалённые ассеты:
    /// кэши, выделение, раскрытие, избранное, проваливание из удалённой
    /// папки. Возвращает true — избранное менялось (вызывающий пишет
    /// настройки на диск; в тестах save не дёргаем). Без World —
    /// тестируется отдельно.
    pub fn purge_deleted(&mut self, deleted: &[(String, bool)]) -> bool {
        if deleted.is_empty() {
            return false;
        }
        let mut fav_changed = false;
        for (rel, is_dir) in deleted {
            if *is_dir {
                let prefix = format!("{rel}/");
                self.expanded
                    .retain(|d| d != rel && !d.starts_with(&prefix));
                self.settings.favorite_folders.retain(|f| {
                    let keep = f != rel && !f.starts_with(&prefix);
                    fav_changed |= !keep;
                    keep
                });
                self.settings.favorite_assets.retain(|f| {
                    let keep = !f.starts_with(&prefix);
                    fav_changed |= !keep;
                    keep
                });
                // Провалились в удалённую папку — на уровень выше.
                if self.cwd == *rel || self.cwd.starts_with(&prefix) {
                    self.navigate(parent_of(rel));
                }
            } else {
                self.invalidate_asset(rel);
                self.settings.favorite_assets.retain(|f| {
                    let keep = f != rel;
                    fav_changed |= !keep;
                    keep
                });
            }
        }
        let matches_deleted = |item: &str| {
            deleted.iter().any(|(rel, is_dir)| {
                item == rel || (*is_dir && item.starts_with(&format!("{rel}/")))
            })
        };
        let before = self.settings.recent_assets.len();
        self.settings
            .recent_assets
            .retain(|rel| !matches_deleted(rel));
        fav_changed |= before != self.settings.recent_assets.len();
        for members in self.settings.asset_collections.values_mut() {
            let before = members.len();
            members.retain(|rel| !matches_deleted(rel));
            fav_changed |= before != members.len();
        }
        let before = self.settings.asset_tags.len();
        self.settings
            .asset_tags
            .retain(|rel, _| !matches_deleted(rel));
        fav_changed |= before != self.settings.asset_tags.len();
        self.tree_dirs.clear();
        self.catalog = None;
        self.listing = None;
        self.render_dirty = true;
        // Выделение: ключи «file:rel», «file:rel#имя» и голый rel папки.
        let hit = |key: &str| -> bool {
            let k = key.strip_prefix("file:").unwrap_or(key);
            let r = k.split('#').next().unwrap_or(k);
            deleted
                .iter()
                .any(|(rel, _)| r == rel || r.starts_with(&format!("{rel}/")))
        };
        // LOD-группы удалённых файлов (в т.ч. внутри удалённой папки).
        self.lod_expanded.retain(|k| !hit(k));
        if self.selected.as_deref().is_some_and(hit) {
            self.selected = None;
        }
        self.selected_extra.retain(|k| !hit(k));
        fav_changed
    }

    fn refs_signature(refs: &crate::refs_index::RefsIndex) -> u64 {
        let uses_edges: usize = refs.uses_of.values().map(Vec::len).sum();
        let user_edges: usize = refs.users_of.values().map(Vec::len).sum();
        ((refs.uses_of.len() as u64) << 48)
            ^ ((refs.users_of.len() as u64) << 32)
            ^ ((uses_edges as u64) << 16)
            ^ user_edges as u64
    }

    fn ui_entry_from_index(entry: &crate::asset_db::AssetEntry) -> Option<AssetEntry> {
        // Source-only formats remain import inputs, not duplicate visual
        // entries beside their native generated asset.
        if matches!(entry.extension.as_str(), "blend" | "xml") {
            return None;
        }
        let kind = classify(&entry.file_name)?;
        let modified = (entry.mtime != 0)
            .then(|| std::time::UNIX_EPOCH + std::time::Duration::from_secs(entry.mtime));
        Some(AssetEntry {
            name: entry.file_name.clone(),
            rel: entry.rel.clone(),
            kind,
            size: entry.size,
            modified,
        })
    }

    /// Update the query snapshot when a tag changes in EditorSettings.
    /// The settings own user tags; stale indexed copies must not affect
    /// tag: queries until a filesystem event happens.
    fn refresh_cached_tags(&mut self, rel: &str) {
        if let Some(record) = self.indexed_records.get_mut(rel) {
            record.tags = self
                .settings
                .asset_tags
                .get(rel)
                .cloned()
                .unwrap_or_default();
        }
        self.listing = None;
    }

    /// Refresh the in-memory browser view only when the authoritative
    /// AssetDatabase or dependency index changed. This is the boundary that
    /// removes recursive filesystem scanning from search/filter/navigation.
    fn sync_index(&mut self, world: &World, refs: &crate::refs_index::RefsIndex) {
        // Retry unresolved legacy paths after an index change: a temporarily
        // missing asset can reappear without restarting the editor.
        if !self.collections_migrated || self.index_revision != world.asset_db.revision {
            if self
                .settings
                .migrate_asset_collections_to_uids(&world.asset_db)
            {
                self.settings.save();
            }
            self.collections_migrated = true;
        }

        if self.index_revision != world.asset_db.revision || self.catalog.is_none() {
            self.indexed_records = world.asset_db.records.clone();
            for (rel, tags) in &self.settings.asset_tags {
                if let Some(record) = self.indexed_records.get_mut(rel) {
                    record.tags = tags.clone();
                }
            }
            let mut catalog: Vec<AssetEntry> = world
                .asset_db
                .all_entries()
                .filter_map(Self::ui_entry_from_index)
                .collect();
            catalog.sort_by(|a, b| a.rel.cmp(&b.rel));
            self.folder_files.clear();
            for (index, entry) in catalog.iter().enumerate() {
                self.folder_files
                    .entry(parent_of(&entry.rel).to_string())
                    .or_default()
                    .push(index);
            }
            self.catalog = Some(catalog);
            self.duplicate_hashes = query::duplicate_hashes(world.asset_db.all_entries());
            self.index_revision = world.asset_db.revision;
            self.listing = None;
            self.render_dirty = true;

            // Folder tree is derived from indexed paths, including every
            // ancestor. No file stat/read is needed here.
            let mut dirs = HashSet::new();
            for rel in self.indexed_records.keys() {
                let mut parent = parent_of(rel);
                while !parent.is_empty() {
                    dirs.insert(parent.to_string());
                    parent = parent_of(parent);
                }
            }
            let mut dirs: Vec<String> = dirs.into_iter().collect();
            dirs.sort_by_key(|dir| dir.to_ascii_lowercase());
            self.folder_subdirs.clear();
            for dir in &dirs {
                self.folder_subdirs
                    .entry(parent_of(dir).to_string())
                    .or_default()
                    .push(dir.clone());
            }
            self.tree_dirs = dirs;
        }

        let refs_signature = Self::refs_signature(refs);
        if refs_signature != self.refs_signature {
            self.refs_snapshot = refs.clone();
            let indexed_paths: HashSet<String> = self.indexed_records.keys().cloned().collect();
            self.missing_targets = query::missing_targets(&self.refs_snapshot, &indexed_paths);
            self.refs_signature = refs_signature;
            self.listing = None;
        }
    }

    fn indexed_folder_entries(&self, rel: &str) -> Vec<AssetEntry> {
        let mut out = Vec::new();
        if let Some(dirs) = self.folder_subdirs.get(rel) {
            out.extend(dirs.iter().map(|dir| {
                AssetEntry::new(
                    last_seg(dir).to_string(),
                    dir.clone(),
                    AssetKind::Folder,
                    None,
                )
            }));
        }
        if let (Some(catalog), Some(indices)) = (&self.catalog, self.folder_files.get(rel)) {
            out.extend(
                indices
                    .iter()
                    .filter_map(|&index| catalog.get(index).cloned()),
            );
        }
        out
    }

    fn combined_query(&mut self) -> query::QueryExpr {
        let text = self.search.trim();
        let parsed = if text.is_empty() {
            query::QueryExpr::True
        } else {
            match query::parse(text) {
                Ok(expr) => {
                    self.query_error = None;
                    expr
                }
                Err(error) => {
                    self.query_error = Some(error.to_string());
                    return query::QueryExpr::Not(Box::new(query::QueryExpr::True));
                }
            }
        };
        let advanced = self.advanced_filters.to_query_expr();
        match (parsed, advanced) {
            (query::QueryExpr::True, rhs) => rhs,
            (lhs, query::QueryExpr::True) => lhs,
            (lhs, rhs) => query::QueryExpr::And(vec![lhs, rhs]),
        }
    }

    /// Готовый листинг для сетки: поиск по persistent index, виртуальные
    /// папки либо текущая папка. Файловая система здесь не обходится.
    fn ensure_listing(&mut self) {
        if self.listing.is_some() {
            return;
        }
        let search_active = !self.search.trim().is_empty();
        let catalog = self.catalog.as_deref().unwrap_or_default();
        let mut entries = if search_active {
            catalog.to_vec()
        } else if self.cwd == BUILTIN_REL {
            Vec::new()
        } else if self.cwd == FAVORITES_REL {
            catalog
                .iter()
                .filter(|entry| self.settings.favorite_assets.contains(&entry.rel))
                .cloned()
                .collect()
        } else if self.cwd == RECENT_REL {
            catalog
                .iter()
                .filter(|entry| self.settings.recent_assets.contains(&entry.rel))
                .cloned()
                .collect()
        } else if self.cwd == RECENTLY_ADDED_REL {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| duration.as_secs());
            catalog
                .iter()
                .filter(|entry| {
                    self.indexed_records.get(&entry.rel).is_some_and(|record| {
                        let timestamp = record.imported.max(record.created).max(record.discovered);
                        self.recently_added_range.accepts(timestamp, now)
                    })
                })
                .cloned()
                .collect()
        } else if let Some(collection) = self.cwd.strip_prefix(COLLECTION_PREFIX) {
            // Hash membership prevents O(library size * collection size) scans.
            let members: HashSet<u64> = self
                .settings
                .collection_uids(collection)
                .iter()
                .copied()
                .collect();
            catalog
                .iter()
                .filter(|entry| {
                    self.indexed_records
                        .get(&entry.rel)
                        .is_some_and(|record| members.contains(&record.uid))
                })
                .cloned()
                .collect()
        } else if self.cwd == SPAWN_REL {
            catalog
                .iter()
                .filter(|entry| matches!(entry.kind, AssetKind::Mesh | AssetKind::Prefab))
                .cloned()
                .collect()
        } else if self.cwd == ON_LEVEL_REL {
            catalog
                .iter()
                .filter(|entry| self.scene_counts.contains_key(&entry.rel))
                .cloned()
                .collect()
        } else {
            self.indexed_folder_entries(&self.cwd)
        };

        if search_active || !self.advanced_filters.is_empty() {
            let expr = self.combined_query();
            let runtime = query::QueryRuntime::new(
                &self.refs_snapshot,
                &self.duplicate_hashes,
                &self.missing_targets,
            );
            entries.retain(|entry| {
                self.indexed_records
                    .get(&entry.rel)
                    .is_some_and(|record| query::evaluate(&expr, record, &runtime))
            });
        } else {
            self.query_error = None;
        }

        if self.cwd != BUILTIN_REL {
            entries.retain(|entry| self.filters.allows(entry.kind));
        }
        if self.cwd == RECENT_REL && !search_active {
            entries.sort_by_key(|entry| {
                self.settings
                    .recent_assets
                    .iter()
                    .position(|rel| rel == &entry.rel)
                    .unwrap_or(usize::MAX)
            });
        } else if self.cwd == RECENTLY_ADDED_REL && !search_active {
            entries.sort_by(|a, b| {
                let timestamp = |entry: &AssetEntry| {
                    self.indexed_records.get(&entry.rel).map_or(0, |record| {
                        record.imported.max(record.created).max(record.discovered)
                    })
                };
                timestamp(b).cmp(&timestamp(a)).then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
            });
        } else {
            sort_asset_entries(&mut entries, self.sort_by, self.sort_desc);
        }
        self.listing = Some(std::sync::Arc::new(entries));
        self.render_dirty = true;
    }

    fn refresh_scene_assets(&mut self, world: &World) {
        if self.cwd != ON_LEVEL_REL {
            return;
        }
        let mut counts = HashMap::new();
        for object in &world.instances {
            let name = world.meshes.name_of(object.instance.mesh);
            if let Some(file) = name.strip_prefix("file:") {
                let rel = file.split('#').next().unwrap_or(file);
                if !rel.is_empty() {
                    *counts.entry(rel.to_string()).or_insert(0) += 1;
                }
            }
        }
        if self.scene_counts != counts {
            self.scene_counts = counts;
            self.listing = None;
        }
    }

    /// Имена мешей файла (лениво, с кэшем). Пустой вектор — файл не
    /// разобран (сетка покажет один тайл на файл). .blend раскрывается по
    /// мешам ТОЛЬКО из свежего кэша конверсии: без кэша — один тайл (первый
    /// меш), конверсия в отрисовке UI не запускается — она бывает при
    /// импорте или первом спавне, после чего тайлы появляются. NB: сетка
    /// .blend не показывает (scan_dir скрывает источник) — ветка осталась
    /// для ручных листингов и тестов.
    fn mesh_names(&mut self, rel: &str) -> Vec<String> {
        if !self.mesh_names.contains_key(rel) {
            let path = PathBuf::from(ROOT).join(rel);
            let names = if is_blend(&path) {
                crate::blend::fresh_runtime_glb(&path)
                    .map(|glb| read_visual_mesh_names(&glb))
                    .unwrap_or_default()
            } else {
                read_mesh_names(&path)
            };
            self.mesh_names.insert(rel.to_string(), names);
            // A visible model was opened: refresh the flattened tile index
            // next frame to expose its glTF submeshes and LOD levels.
            self.render_dirty = true;
        }
        self.mesh_names.get(rel).cloned().unwrap_or_default()
    }

    /// Одиночный выбор: ключ — новый якорь, мультиселект сбрасывается
    /// (писатели после создания ассетов — чтобы не оставлять протухший
    /// мультиселект под свежим якорем).
    pub(crate) fn select_single(&mut self, key: &str) {
        self.selected = Some(key.to_string());
        self.selected_extra.clear();
    }

    pub(crate) fn is_key_selected(&self, key: &str) -> bool {
        self.selected.as_deref() == Some(key)
            || self.selected_extra.iter().any(|value| value == key)
    }

    pub(crate) fn selected_keys(&self) -> Vec<String> {
        self.selected
            .iter()
            .chain(self.selected_extra.iter())
            .cloned()
            .collect()
    }

    /// Клик по тайлу: без модификаторов — одиночный выбор; Ctrl — тогл
    /// ключа в мультиселекте (якорь не трогаем); Shift — диапазон от якоря
    /// по `order`. Порядок протух (ключ не найден — смена папки тем же
    /// кадром) — запасной вариант: обычный выбор.
    pub(crate) fn click_select(&mut self, key: &str, ctrl: bool, shift: bool) {
        if shift {
            let Some(anchor) = self.selected.clone() else {
                self.select_single(key);
                return;
            };
            if anchor == key {
                return;
            }
            let (Some(ai), Some(ki)) = (
                self.order.iter().position(|k| k.as_str() == anchor),
                self.order.iter().position(|k| k.as_str() == key),
            ) else {
                self.select_single(key);
                return;
            };
            let (lo, hi) = if ai < ki { (ai, ki) } else { (ki, ai) };
            self.selected_extra = self.order[lo..=hi]
                .iter()
                .filter(|k| **k != anchor)
                .cloned()
                .collect();
        } else if ctrl {
            if self.selected.as_deref() == Some(key) {
                return;
            }
            if let Some(p) = self.selected_extra.iter().position(|k| k.as_str() == key) {
                self.selected_extra.remove(p);
            } else {
                self.selected_extra.push(key.to_string());
            }
        } else {
            self.select_single(key);
        }
    }

    /// Файлы для переноса/копирования всего выделения. В отличие от спавна,
    /// dragged rel нормализуется отдельно: у звуков ключ библиотеки начинается
    /// с `assets/`, а у mesh-подобъектов содержит `#имя`.
    pub(crate) fn file_drag_rels(&self, drag: &DragAsset) -> Vec<String> {
        if drag.rel.is_empty() {
            return Vec::new();
        }
        fn key_rel(key: &str) -> Option<String> {
            rel_from_key(key.strip_prefix("assets/").unwrap_or(key))
        }
        let in_selection = self
            .selected
            .iter()
            .chain(self.selected_extra.iter())
            .filter_map(|key| key_rel(key))
            .any(|rel| rel == drag.rel);
        if !in_selection {
            return vec![drag.rel.clone()];
        }
        let mut out = Vec::new();
        let mut push = |rel: Option<String>| {
            if let Some(rel) = rel {
                if !out.contains(&rel) {
                    out.push(rel);
                }
            }
        };
        push(Some(drag.rel.clone()));
        for key in self.selected.iter().chain(self.selected_extra.iter()) {
            push(key_rel(key));
        }
        out
    }

    /// После move сохранить выделение на новых rel, включая `#mesh` суффикс
    /// и префикс библиотеки `assets/` у звуков/текстур.
    pub(crate) fn remap_file_selection(&mut self, pairs: &[(String, String)]) {
        fn remap(key: &str, pairs: &[(String, String)]) -> String {
            if let Some(rest) = key.strip_prefix("file:") {
                let (rel, suffix) = rest.split_once('#').unwrap_or((rest, ""));
                if let Some((_, new)) = pairs.iter().find(|(old, _)| old == rel) {
                    return if suffix.is_empty() {
                        format!("file:{new}")
                    } else {
                        format!("file:{new}#{suffix}")
                    };
                }
            }
            let (prefix, rel) = key
                .strip_prefix("assets/")
                .map_or(("", key), |rel| ("assets/", rel));
            if let Some((_, new)) = pairs.iter().find(|(old, _)| old == rel) {
                return format!("{prefix}{new}");
            }
            key.to_string()
        }
        if let Some(selected) = self.selected.as_mut() {
            *selected = remap(selected, pairs);
        }
        for key in &mut self.selected_extra {
            *key = remap(key, pairs);
        }
    }

    /// Ключи для спавна при дропе во вьюпорт: груз из тайла ВЫДЕЛЕНИЯ
    /// несёт всё выделение (гружёный первым, затем якорь и extras без
    /// дублей; выделение за драг не меняется — состав на дропе равен
    /// составу на старте драга). Груз тайла вне выделения — один ключ.
    pub(crate) fn spawn_drag_keys(&self, dragged: &str) -> Vec<String> {
        let in_sel = self.selected.as_deref() == Some(dragged)
            || self.selected_extra.iter().any(|k| k == dragged);
        if !in_sel {
            return vec![dragged.to_string()];
        }
        let mut out = vec![dragged.to_string()];
        if let Some(a) = &self.selected {
            if a != dragged {
                out.push(a.clone());
            }
        }
        out.extend(
            self.selected_extra
                .iter()
                .filter(|k| k.as_str() != dragged)
                .cloned(),
        );
        out
    }

    /// Пересчёт `order`: ключи тайлов листинга в порядке отрисовки (папки
    /// A-Z, затем файлы A-Z — порядок `scan_dir`; у glTF-пучков LOD-
    /// сворачивание как в сетке; «Встроенные» — три процедурных меша).
    /// Каждый кадр в начале тела панели — порядок всегда свежий.
    fn rebuild_order(&mut self) {
        self.ensure_listing();
        if !self.render_dirty
            && self.render_lod == self.lod_expanded
            && (!self.order.is_empty() || self.listing.as_ref().is_some_and(|x| x.is_empty()))
        {
            return;
        }
        let mut tiles = Vec::new();
        if self.search.trim().is_empty() && self.cwd == BUILTIN_REL {
            self.order = ["plane", "cube", "sphere"].map(String::from).to_vec();
        } else {
            let entries = self.listing.clone().unwrap_or_default();
            for (index, entry) in entries.iter().enumerate() {
                if entry.kind != AssetKind::Mesh {
                    tiles.push(BrowserTile {
                        entry_index: index,
                        mesh_name: None,
                        key: entry.rel.clone(),
                    });
                } else {
                    // Never open every glTF/GEM file merely to rebuild the
                    // view. Decode mesh names only when the file is visible.
                    let names = self.mesh_names.get(&entry.rel).cloned().unwrap_or_default();
                    if names.is_empty() {
                        tiles.push(BrowserTile {
                            entry_index: index,
                            mesh_name: None,
                            key: format!("file:{}", entry.rel),
                        });
                    } else {
                        for name in &names {
                            if mesh_line_visible(&names, &entry.rel, name, &self.lod_expanded) {
                                tiles.push(BrowserTile {
                                    entry_index: index,
                                    mesh_name: Some(name.clone()),
                                    key: format!("file:{}#{}", entry.rel, name),
                                });
                            }
                        }
                    }
                }
            }
            self.order = tiles.iter().map(|t| t.key.clone()).collect();
        }
        self.render_tiles = Arc::new(tiles);
        self.render_lod = self.lod_expanded.clone();
        self.render_dirty = false;
    }
}

/// .blend ли это (регистр расширения не важен).
pub fn is_blend(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| e.eq_ignore_ascii_case("blend"))
}

/// SpeedTree raw XML ли это — источник растительности, регистр не важен.
/// Из листинга скрыт (как .blend): в сетке виден его .gem-экспорт.
pub fn is_speedtree_raw(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| e.eq_ignore_ascii_case("xml"))
}

/// Нативный .gem ли это (этап 16c; регистр расширения не важен).
pub fn is_gem(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| e.eq_ignore_ascii_case("gem"))
}

// ─── Отрисовка панели ────────────────────────────────────────────────────

/// Кадр Content Browser (этап 29): нижний док из док-блока или плавающее
/// окно из плавающей секции — по `session.browser.docked`.
/// Панель резервирует нижнюю полосу до гизмо и окон, плавающие окна
/// ложатся поверх.
const BROWSER_SPEC: crate::editor::windows::DockSpec = crate::editor::windows::DockSpec {
    panel_id: "content_browser",
    side: crate::editor::windows::DockSide::Bottom,
    panel_default: 260.0,
    panel_min: 150.0,
    win_width: 720.0,
    win_size: Some([720.0, 420.0]),
    win_pos: Some([420.0, 240.0]),
    collapsible: false,
    // Пин встроен в строку тулбара тела (pin_button_ui), оверлей не нужен.
    pin: None,
};

/// Кадр браузера из док-блока (этап 29): нижний док, вызывается ДО любых
/// Areas. None — панель не прикреплена (или закрыта) и здесь не рисуется.
pub fn browser_docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) -> Option<egui::Rect> {
    if session.browser.open && session.browser.docked {
        session.browser.poll_thumbs();
    }
    let saved_height = session.browser.dock_height;
    let outcome = crate::editor::docked_window_ui_with_saved_size(
        &BROWSER_SPEC,
        ui,
        session.browser.open,
        session.browser.docked,
        saved_height,
        |ui| browser_body_ui(ui, world, session, previews),
    );
    let rect = outcome.map(|out| {
        session.browser.dock_height = Some(out.persist_size);
        out.shown
    });
    if let Some(rect) = rect {
        session.browser.ensure_listing();
        browser_drop_zone_ui(ui, rect.top(), session);
        rename_popup(ui, world, session);
        delete_popup(ui, world, session);
    }
    rect
}

/// Плавающее окно «Ассеты» (этап 29) — из плавающей секции, после Areas.
pub fn browser_float_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    if !(session.browser.open && !session.browser.docked) {
        return;
    }
    session.browser.poll_thumbs();
    session.browser.sync_index(world, &session.refs);
    session.browser.ensure_listing();
    const CB_TITLE: &str = "Ассеты";
    let saved = session.float_rect_of(CB_TITLE);
    let out = crate::editor::floating_window_ui(
        &BROWSER_SPEC,
        ui,
        session.browser.open,
        session.browser.docked,
        CB_TITLE,
        saved,
        |ui| browser_body_ui(ui, world, session, previews),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(CB_TITLE, rect);
    }
    session.browser.open = out.open;
    if let Some(rect) = out.shown {
        browser_drop_zone_ui(ui, rect.top(), session);
    }
    rename_popup(ui, world, session);
    delete_popup(ui, world, session);
}

/// Граница «панель / вьюпорт» для дропа DnD. Подсветка и действие рисуются
/// общим preview в конце кадра, когда известны цели всех панелей.
fn browser_drop_zone_ui(_ui: &mut egui::Ui, panel_top: f32, session: &mut EditorSession) {
    session.browser.panel_top = Some(panel_top);
}

/// Автопрокрутка дерева/сетки во время asset-drag. Верхний край получает
/// положительную delta (контент вниз = скролл вверх), нижний — отрицательную.
pub(crate) fn asset_drag_autoscroll(ui: &mut egui::Ui) {
    if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        return;
    }
    let (pointer, dt, primary_down) = ui.input(|input| {
        (
            input.pointer.latest_pos(),
            input.stable_dt.min(0.05),
            input.pointer.primary_down(),
        )
    });
    let (Some(pointer), true) = (pointer, primary_down) else {
        return;
    };
    let rect = ui.clip_rect();
    if !rect.contains(pointer) || rect.height() <= 0.0 {
        return;
    }
    let zone = 36.0_f32.min(rect.height() * 0.25);
    let (direction, proximity) = if pointer.y < rect.top() + zone {
        (1.0, (rect.top() + zone - pointer.y) / zone)
    } else if pointer.y > rect.bottom() - zone {
        (-1.0, (pointer.y - (rect.bottom() - zone)) / zone)
    } else {
        return;
    };
    let speed = 480.0 * proximity.clamp(0.2, 1.0);
    ui.scroll_with_delta(vec2(0.0, direction * speed * dt));
    ui.ctx().request_repaint();
}

/// Тело браузера — общее для дока и плавающего окна (этап 29).
fn browser_body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    // Sync persistent asset/dependency index before any listing rebuild.
    session.browser.sync_index(world, &session.refs);
    // Порядок тайлов для Shift-диапазона — до любых кликов этого кадра.
    session.browser.refresh_scene_assets(world);
    session.browser.rebuild_order();
    // Delete — удалить выделенные ассеты (диалог подтверждения). Гейт
    // wants_keyboard_input: иначе Delete съедал бы правку текста в поиске
    // и попапе переименования (winit-гейт их не спасает — ключ доезжает
    // до egui InputState).
    if !ui.ctx().egui_wants_keyboard_input()
        && session.browser.delete_pending.is_none()
        && ui.input(|i| i.key_pressed(egui::Key::Delete))
    {
        let targets = delete_targets(&session.browser, Path::new(ROOT));
        if !targets.is_empty() {
            session.browser.delete_pending = Some(targets);
        }
    }
    ui.horizontal(|ui| {
        // Импорт — синхронный диалог, как у загрузки сцены: кадры
        // рендер-потока приостанавливаются, после закрытия цикл идёт.
        // (Та же кнопка дублируется в футере «Иерархии».)
        if ui.button("Импорт").clicked() {
            import_dialog(world, session);
        }
        if ui.button("Обновить").clicked() {
            session.browser.invalidate();
        }
        ui.separator();
        let search = ui.add(
            egui::TextEdit::singleline(&mut session.browser.search)
                .desired_width(130.0)
                .hint_text("Поиск: type:mesh path:scenes"),
        );
        if search.changed() {
            session.browser.listing = None;
        }
        // Сохранить поиск (этап 15e) — активен при непустой строке.
        if !session.browser.search.trim().is_empty()
            && ui
                .button("Сохранить поиск")
                .on_hover_text("Сохранить запрос в «Избранное»")
                .clicked()
        {
            let query = session.browser.search.trim().to_string();
            let kinds = session.browser.filters.enabled_names();
            session
                .browser
                .settings
                .upsert_search(crate::editor_settings::SavedSearch {
                    name: query.clone(),
                    query,
                    kinds,
                });
            session.browser.settings.save();
        }
        ui.separator();
        // Чипы фильтра по типам (Unigine-стиль, мультивыбор).
        for (label, field) in [
            ("Меши", 0u8),
            ("Текстуры", 1),
            ("Сцены", 2),
            ("Префабы", 3),
            ("Звук", 4),
            ("Скелеты", 5),
        ] {
            let mut on = match field {
                0 => session.browser.filters.mesh,
                1 => session.browser.filters.texture,
                2 => session.browser.filters.scene,
                3 => session.browser.filters.prefab,
                4 => session.browser.filters.sound,
                _ => session.browser.filters.skeleton,
            };
            if ui.toggle_value(&mut on, label).changed() {
                match field {
                    0 => session.browser.filters.mesh = on,
                    1 => session.browser.filters.texture = on,
                    2 => session.browser.filters.scene = on,
                    3 => session.browser.filters.prefab = on,
                    4 => session.browser.filters.sound = on,
                    _ => session.browser.filters.skeleton = on,
                }
                session.browser.listing = None;
            }
        }
        ui.separator();
        let cwd = session.browser.cwd.clone();
        let crumbs = if cwd == BUILTIN_REL {
            format!("{ROOT} › Встроенные")
        } else if cwd == FAVORITES_REL {
            "★ Избранное".to_string()
        } else if cwd == ON_LEVEL_REL {
            "На сцене".to_string()
        } else if cwd == RECENT_REL {
            "Недавние".to_string()
        } else if cwd == SPAWN_REL {
            "Spawn".to_string()
        } else if let Some(name) = cwd.strip_prefix(COLLECTION_PREFIX) {
            format!("Коллекции › {name}")
        } else if cwd.is_empty() {
            ROOT.to_string()
        } else {
            format!("{ROOT} › {}", cwd.replace('/', " › "))
        };
        ui.label(crumbs);
        if cwd == ON_LEVEL_REL {
            let total: usize = session.browser.scene_counts.values().sum();
            ui.small(format!(
                "{} ассетов / {} экземпляров",
                session.browser.scene_counts.len(),
                total
            ));
        }
        ui.separator();
        egui::ComboBox::from_id_salt("browser_sort")
            .selected_text(session.browser.sort_by.label())
            .show_ui(ui, |ui| {
                for sort in [
                    BrowserSort::Name,
                    BrowserSort::Kind,
                    BrowserSort::Size,
                    BrowserSort::Modified,
                ] {
                    if ui
                        .selectable_value(&mut session.browser.sort_by, sort, sort.label())
                        .changed()
                    {
                        session.browser.listing = None;
                    }
                }
            });
        if ui
            .small_button(if session.browser.sort_desc {
                "Z-A"
            } else {
                "A-Z"
            })
            .on_hover_text("Изменить направление сортировки")
            .clicked()
        {
            session.browser.sort_desc = !session.browser.sort_desc;
            session.browser.listing = None;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Пин прикрепления/открепления (этап 29) — правый край.
            crate::editor::pin_button_ui(ui, &mut session.browser.docked, "Ассеты");
            // Панель «Параметры ассета» (этап 15e).
            ui.toggle_value(&mut session.browser.params_open, "⚙")
                .on_hover_text("Параметры выделенного ассета");
            // Режим отображения (виды проводника: значки/список/таблица…).
            let view = session.browser.view;
            egui::ComboBox::from_id_salt("browser_view_mode")
                .selected_text(view.label())
                .width(120.0)
                .show_ui(ui, |ui| {
                    for m in ViewMode::ALL {
                        ui.selectable_value(&mut session.browser.view, m, m.label());
                    }
                });
            ui.small(format!(
                "Меши {} · Текстуры {}",
                world.meshes.len(),
                world.textures.len()
            ));
        });
    });
    ui.separator();

    session.browser.rebuild_order();

    // Панель параметров справа (этап 15e) — перед центральной
    // частью, как дерево слева.
    if session.browser.params_open {
        egui::Panel::right("content_browser_params")
            .resizable(true)
            .default_size(250.0)
            .min_size(180.0)
            .show(ui, |ui| {
                params_ui(ui, world, session, previews);
            });
    }

    // Дерево слева, сетка — всё остальное.
    egui::Panel::left("content_browser_tree")
        .resizable(true)
        .default_size(190.0)
        .min_size(110.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("cb_tree_scroll")
                .auto_shrink(false)
                .show(ui, |ui| {
                    asset_drag_autoscroll(ui);
                    tree_ui(ui, world, session);
                });
        });

    egui::CentralPanel::no_frame().show(ui, |ui| {
        let search_active = !session.browser.search.trim().is_empty();
        let cwd = session.browser.cwd.clone();
        let entries = session.browser.listing.clone().unwrap_or_default();
        let tiles = Arc::clone(&session.browser.render_tiles);
        let view = session.browser.view;
        let is_builtin = !search_active && cwd == BUILTIN_REL;
        if is_builtin {
            egui::ScrollArea::vertical()
                .id_salt("cb_grid_scroll")
                .show(ui, |ui| {
                    if matches!(view, ViewMode::List | ViewMode::Details) {
                        builtin_tiles(ui, world, session, previews);
                    } else {
                        ui.horizontal_wrapped(|ui| builtin_tiles(ui, world, session, previews));
                    }
                });
        } else {
            if !search_active && cwd == SPAWN_REL {
                ui.horizontal_wrapped(|ui| builtin_tiles(ui, world, session, previews));
                ui.separator();
            }
            if view == ViewMode::Details {
                details_header(ui);
            }
            let spacing = ui.spacing().item_spacing;
            let (tile_width, tile_height) = match view {
                ViewMode::LargeIcons => (128.0, 124.0 + LABEL_H + 2.0),
                ViewMode::Icons => (TILE_W, TILE.x + LABEL_H + 2.0),
                ViewMode::SmallIcons => (96.0, 52.0 + LABEL_H + 2.0),
                ViewMode::Tiles => (TILES_W, 44.0),
                ViewMode::List | ViewMode::Details => (ui.available_width(), ROW_H),
            };
            let compact = matches!(view, ViewMode::List | ViewMode::Details);
            let columns = if compact {
                1usize
            } else {
                ((ui.available_width() + spacing.x) / (tile_width + spacing.x))
                    .floor()
                    .max(1.0) as usize
            };
            let rows = tiles.len().div_ceil(columns);
            let scroll_height = (ui.available_height() - 24.0).max(0.0);
            egui::ScrollArea::vertical()
                .id_salt("cb_grid_scroll")
                .max_height(scroll_height)
                .auto_shrink(false)
                .show_rows(ui, tile_height + spacing.y, rows, |ui, range| {
                    asset_drag_autoscroll(ui);
                    for row in range {
                        ui.horizontal(|ui| {
                            let end = ((row + 1) * columns).min(tiles.len());
                            for index in row * columns..end {
                                let tile = &tiles[index];
                                let entry = &entries[tile.entry_index];
                                indexed_entry_tile(
                                    ui,
                                    world,
                                    session,
                                    previews,
                                    entry,
                                    tile.mesh_name.as_deref(),
                                );
                            }
                        });
                    }
                });
        }
        // Пустое место под тайлами (ПКМ не по ассету/папке) — как у строк
        // дерева: «Создать папку» в показанной директории. Виртуальные
        // режимы (поиск, «Встроенные», «Избранное») дисковой папки
        // не имеют — меню не получают.
        if !search_active && !cwd.starts_with(':') {
            let bg = ui.allocate_response(ui.available_size(), Sense::click());
            bg.context_menu(|ui| {
                if ui.button("Создать папку").clicked() {
                    new_folder(session, &cwd);
                    ui.close();
                }
                ui.menu_button("Деформируемая физика ▸", |ui| {
                    for (label, kind) in [
                        ("Ткань (.gdf)", "cloth"),
                        ("Мягкое тело (.gdf)", "soft_body"),
                        ("Стержни / волосы (.gdf)", "rods"),
                        ("Физический материал (.gdfm)", "material"),
                    ] {
                        if ui.button(label).clicked() {
                            if let Err(error) = new_deformable_file(session, &cwd, kind) {
                                log::error!("создание деформируемого ассета: {error}");
                                session.add_toast(crate::toast::Kind::Error, error);
                            }
                            ui.close();
                        }
                    }
                });
                // Создать материал (Unity Create > Material):
                // одиночный .gmat со встроенным PBR; шейдер-граф
                // выбирается пикером в инспекторе.
                if ui
                    .button("Создать материал")
                    .on_hover_text(
                        "Материал .gmat со встроенным PBR; шейдер выбирается в инспекторе",
                    )
                    .clicked()
                {
                    new_material_asset_default(world, session, &cwd);
                    ui.close();
                }
                // Создать шейдер-граф (Unity Create > Shader Graph):
                // только .gsg, материал под него создаётся отдельно.
                if ui
                    .button("Создать шейдер-граф")
                    .on_hover_text("Пустой граф .gsg (новая поверхность)")
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::Surface);
                    ui.close();
                }
                if ui
                    .button("Создать объёмный Shader Graph")
                    .on_hover_text("Volume .gsg: локальный туман, облака и дым с 3D raymarch")
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::Volume);
                    ui.close();
                }
                if ui
                    .button("Создать Decal Shader Graph")
                    .on_hover_text("Decal .gsg: проецируемый PBR-материал")
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::Decal);
                    ui.close();
                }
                // Создать шейдер-функцию (SG19, Unity Create > Sub
                // Graph): .gsf без своего пайплайна — вызывается из
                // шаблонных графов нодой FunctionCall.
                if ui
                    .button("Создать шейдер-функцию")
                    .on_hover_text(
                        "Функция .gsf — вызывается нодой FunctionCall в шаблонных графах",
                    )
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::Function);
                    ui.close();
                }
                // Пресет «Unlit»: текстура × Tint в emissive, без
                // света и GI.
                if ui
                    .button("Создать Unlit-шейдер-граф")
                    .on_hover_text("Граф .gsg с пресетом Unlit")
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::Unlit);
                    ui.close();
                }
                // Пресет «Custom Lighting» (аналог Unity Shader Graph
                // Custom Lighting): ламберт с тенью, ambient и циклом
                // точечных огней — свет считается нодами графа.
                if ui
                    .button("Создать Custom Lighting-шейдер-граф")
                    .on_hover_text("Граф .gsg с пресетом Custom Lighting")
                    .clicked()
                {
                    new_shader_graph_asset(world, session, &cwd, MaterialPreset::CustomLighting);
                    ui.close();
                }
                // Пустая сцена .ges (как Ctrl+N редактора): двойной
                // клик по тайлу сразу открывает её.
                if ui
                    .button("Добавить сцену")
                    .on_hover_text("Новая пустая сцена .ges в этой папке")
                    .clicked()
                {
                    new_scene_file(session, &cwd);
                    ui.close();
                }
                // Кривая/градиент .gecv — разделяемый ассет для
                // полей кривых частиц в «Параметрах».
                if ui
                    .button("Создать кривую")
                    .on_hover_text("Новый ассет .gecv: кривая MinMaxCurve")
                    .clicked()
                {
                    new_curve_file(session, &cwd, crate::curve::CurveAsset::default_curve());
                    ui.close();
                }
                if ui
                    .button("Создать градиент")
                    .on_hover_text("Новый ассет .gecv: градиент цвета")
                    .clicked()
                {
                    new_curve_file(session, &cwd, crate::curve::CurveAsset::default_gradient());
                    ui.close();
                }
                // Карта ввода .geim — действия/оси для Play-режима
                // (окно «Ввод»: ребиндинг + правка дефолтов).
                if ui
                    .button("Создать карту ввода")
                    .on_hover_text("Новый ассет .geim: набор FPS-действий")
                    .clicked()
                {
                    new_input_map_file(session, &cwd);
                    ui.close();
                }
                // NLA-композиция .genla — монтаж анимации поверх
                // клипов скина (окно «НЛА»: дорожки/стрипы).
                if ui
                    .button("Создать NLA-композицию")
                    .on_hover_text("Новый ассет .genla: дорожки со стрипами под кости")
                    .clicked()
                {
                    new_nla_file(session, &cwd);
                    ui.close();
                }
                // Анимационная машина .geam — записи на скелет с
                // кривыми входа/выхода (переходы гоняет скрипт).
                // Последовательность .geseq — таймлайн сцены.
                if ui
                    .button("Создать последовательность")
                    .on_hover_text("Новый ассет .geseq: таймлайн сцены")
                    .clicked()
                {
                    crate::content_browser::asset_ops::new_sequence_file(session, &cwd);
                    ui.close();
                }
                if ui
                    .button("Создать анимационную машину")
                    .on_hover_text("Новый ассет .geam: анимации скелета + кривые смешивания")
                    .clicked()
                {
                    new_machine_file(session, &cwd);
                    ui.close();
                }
            });
        }
    });
    let viewed = session
        .browser
        .selected
        .as_deref()
        .and_then(rel_from_key)
        .filter(|rel| kind_of_rel(rel).is_some());
    if session.browser.recent_selection != viewed {
        session.browser.recent_selection = viewed.clone();
        if let Some(rel) = viewed {
            session.browser.settings.record_recent_asset(&rel);
            session.browser.settings.save();
            if session.browser.cwd == RECENT_REL {
                session.browser.listing = None;
            }
        }
    }
}

/// Папка дерева или соседний тайл сетки как цель переноса (DB1): пока над
/// ней висит груз — запомнить папку и подсветить цель. `contains_pointer`
/// работает и во время drag другого виджета, в отличие от `hovered`.
fn folder_drop_target(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    resp: &egui::Response,
    rel: &str,
) {
    if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        return;
    }
    if resp.contains_pointer() {
        session.browser.drop_folder = Some(rel.to_string());
        let Some(drag) = egui::DragAndDrop::payload::<DragAsset>(ui.ctx()) else {
            return;
        };
        let count = session.browser.file_drag_rels(&drag).len();
        let copy = ui.input(|input| input.modifiers.ctrl || input.modifiers.command);
        let valid = count > 0;
        let action = if valid {
            format!(
                "{}: {} → {}",
                if copy {
                    "Копировать"
                } else {
                    "Переместить"
                },
                count,
                if rel.is_empty() { ROOT } else { rel }
            )
        } else {
            "Нет файлов для переноса".to_string()
        };
        register_asset_drop_preview(
            ui,
            AssetDropPreview {
                target: AssetDropTarget::Folder,
                rect: resp.rect,
                action,
                valid,
                count,
            },
        );
    }
}

/// Дерево папок: корень, виртуальные «Встроенные», затем поддерево каталогов.
fn tree_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Подсветка цели переноса живёт кадр: строки ниже выставят её заново,
    // если над ними висит груз.
    session.browser.drop_folder = None;
    let cwd = session.browser.cwd.clone();

    // Корень ассетов.
    ui.horizontal(|ui| {
        paint_folder_icon(ui);
        ui.add_space(16.0);
        let lbl = ui.selectable_label(cwd.is_empty(), ROOT);
        if lbl.clicked() {
            session.browser.navigate("");
        }
        folder_drop_target(ui, session, &lbl, "");
        lbl.context_menu(|ui| {
            if ui.button("Новая папка").clicked() {
                new_folder(session, "");
                ui.close();
            }
        });
    });
    // Виртуальная папка процедурных мешей.
    ui.horizontal(|ui| {
        paint_cube_icon(ui);
        ui.add_space(16.0);
        if ui
            .selectable_label(cwd == BUILTIN_REL, "Встроенные")
            .clicked()
        {
            session.browser.navigate(BUILTIN_REL);
        }
    });
    ui.horizontal(|ui| {
        paint_cube_icon(ui);
        ui.add_space(16.0);
        if ui
            .selectable_label(cwd == ON_LEVEL_REL, "На сцене")
            .clicked()
        {
            session.browser.navigate(ON_LEVEL_REL);
        }
    });
    ui.horizontal(|ui| {
        ui.label("◷");
        ui.add_space(16.0);
        if ui.selectable_label(cwd == RECENT_REL, "Недавние").clicked() {
            session.browser.navigate(RECENT_REL);
        }
    });
    ui.horizontal(|ui| {
        ui.label("+");
        ui.add_space(16.0);
        if ui
            .selectable_label(cwd == RECENTLY_ADDED_REL, "Недавно добавленные")
            .clicked()
        {
            session.browser.navigate(RECENTLY_ADDED_REL);
        }
    });
    ui.horizontal(|ui| {
        paint_cube_icon(ui);
        ui.add_space(16.0);
        if ui.selectable_label(cwd == SPAWN_REL, "Spawn").clicked() {
            session.browser.navigate(SPAWN_REL);
        }
    });
    ui.collapsing("Коллекции", |ui| {
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut session.browser.new_collection_name)
                    .desired_width(88.0)
                    .hint_text("Название"),
            );
            if ui
                .small_button("+")
                .on_hover_text("Создать коллекцию")
                .clicked()
            {
                let name = session.browser.new_collection_name.trim().to_string();
                if session.browser.settings.create_asset_collection(&name) {
                    session.browser.settings.save();
                    session.browser.new_collection_name.clear();
                    session.browser.listing = None;
                }
            }
            if ui
                .small_button("A-Z")
                .on_hover_text("Сортировать коллекции")
                .clicked()
            {
                session.browser.settings.sort_asset_collections();
                session.browser.settings.save();
            }
        });
        let names = session.browser.settings.asset_collection_names();
        for name in names {
            let rel = format!("{COLLECTION_PREFIX}{name}");
            let editing = session.browser.collection_editing.as_deref() == Some(name.as_str());
            ui.horizontal(|ui| {
                if editing {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut session.browser.collection_edit_buffer)
                            .desired_width(105.0),
                    );
                    let accept =
                        edit.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if accept || ui.small_button("✓").clicked() {
                        let new_name = session.browser.collection_edit_buffer.trim().to_string();
                        if session
                            .browser
                            .settings
                            .rename_asset_collection(&name, &new_name)
                        {
                            if session.browser.cwd == rel {
                                session.browser.cwd = format!("{COLLECTION_PREFIX}{new_name}");
                            }
                            session.browser.settings.save();
                            session.browser.listing = None;
                        }
                        session.browser.collection_editing = None;
                    }
                    if ui.small_button("×").on_hover_text("Отменить").clicked() {
                        session.browser.collection_editing = None;
                    }
                    return;
                }
                if ui.selectable_label(cwd == rel, &name).clicked() {
                    session.browser.navigate(&rel);
                }
                if ui
                    .small_button("✎")
                    .on_hover_text("Переименовать")
                    .clicked()
                {
                    session.browser.collection_editing = Some(name.clone());
                    session.browser.collection_edit_buffer = name.clone();
                }
                if ui.small_button("⧉").on_hover_text("Дублировать").clicked() {
                    let existing = session.browser.settings.asset_collection_names();
                    let base = format!("{name} Copy");
                    let mut duplicate = base.clone();
                    let mut suffix = 2usize;
                    while existing
                        .iter()
                        .any(|value| value.eq_ignore_ascii_case(&duplicate))
                    {
                        duplicate = format!("{base} {suffix}");
                        suffix += 1;
                    }
                    if session
                        .browser
                        .settings
                        .duplicate_asset_collection(&name, &duplicate)
                    {
                        session.browser.settings.save();
                    }
                }
                if ui
                    .small_button("×")
                    .on_hover_text("Удалить коллекцию, сохранив ассеты")
                    .clicked()
                {
                    if session.browser.settings.remove_asset_collection(&name) {
                        session.browser.settings.save();
                    }
                    if session.browser.cwd == rel {
                        session.browser.navigate("");
                    }
                }
            });
        }
    });
    // Избранное (этап 15e): ассеты виртуальной папкой, сохранённые поиски
    // и папки — строками под заголовком.
    ui.horizontal(|ui| {
        let fav_rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
        paint_star(ui.painter(), fav_rect, true);
        ui.add_space(16.0);
        if ui
            .selectable_label(cwd == FAVORITES_REL, "Избранное")
            .clicked()
        {
            session.browser.navigate(FAVORITES_REL);
        }
    });
    // Сохранённые поиски: клик применяет запрос и фильтр типов.
    for saved in session.browser.settings.saved_searches.clone() {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            let search_rect = Rect::from_min_size(ui.cursor().min, vec2(13.0, 13.0));
            paint_magnifier(ui.painter(), search_rect);
            ui.add_space(17.0);
            if ui
                .selectable_label(
                    cwd == FAVORITES_REL && session.browser.search.trim() == saved.query,
                    saved.name.clone(),
                )
                .on_hover_text(format!("Поиск «{}»", saved.query))
                .clicked()
            {
                session.browser.search = saved.query;
                session.browser.filters.set_from_names(&saved.kinds);
                session.browser.listing = None;
            }
            // Удаление сохранённого поиска.
            if ui.small_button("×").clicked() {
                session.browser.settings.remove_search(&saved.name);
                session.browser.settings.save();
                session.browser.listing = None;
            }
        });
    }
    // Избранные папки: клик — навигация, драг из сетки — цель переноса.
    for folder in session.browser.settings.favorite_folders.clone() {
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            paint_folder_icon(ui);
            ui.add_space(17.0);
            let lbl = ui.selectable_label(cwd == folder, last_seg(&folder));
            if lbl.clicked() {
                session.browser.navigate(&folder);
                session.browser.expanded.insert(folder.clone());
            }
            folder_drop_target(ui, session, &lbl, &folder);
            // Убрать из избранного.
            if ui.small_button("×").clicked() {
                session.browser.settings.toggle_folder(&folder);
                session.browser.settings.save();
                session.browser.listing = None;
            }
        });
    }

    // Поддерево каталогов из кэша (раскрытие — по треугольнику).
    let dirs = session.browser.tree_dirs.clone();
    tree_dir_rows(ui, world, session, &dirs, "", 0.0);
}

/// Строки поддерева каталогов с префиксом `parent`.
fn tree_dir_rows(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    dirs: &[String],
    parent: &str,
    depth: f32,
) {
    let cwd = session.browser.cwd.clone();
    for d in dirs.iter().filter(|d| parent_of(d) == parent) {
        let name = last_seg(d);
        ui.horizontal(|ui| {
            ui.add_space(depth * 14.0 + 2.0);
            // Треугольник раскрытия (рисован — глифы шрифта не гарантированы).
            let (tri, tri_resp) = ui.allocate_exact_size(vec2(13.0, 16.0), Sense::click());
            paint_triangle(ui.painter(), tri, session.browser.expanded.contains(d));
            if tri_resp.clicked() {
                if !session.browser.expanded.remove(d) {
                    session.browser.expanded.insert(d.clone());
                }
            }
            paint_folder_icon(ui);
            ui.add_space(16.0);
            // Inline-переименование (Enter/фокус-потеря — фиксация, Esc —
            // отмена).
            if session.browser.editing.as_deref() == Some(d.as_str()) {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut session.browser.edit_buffer)
                        .desired_width(110.0)
                        .id_salt(("cb_rename", d.as_str())),
                );
                if session.browser.edit_focus_pending {
                    edit.request_focus();
                    session.browser.edit_focus_pending = false;
                }
                let (enter, esc) = ui.input(|i| {
                    (
                        i.key_pressed(egui::Key::Enter),
                        i.key_pressed(egui::Key::Escape),
                    )
                });
                if esc {
                    session.browser.editing = None;
                } else if enter || edit.lost_focus() {
                    let new_name = session.browser.edit_buffer.trim().to_string();
                    session.browser.editing = None;
                    if valid_entry_name(&new_name) && new_name != name {
                        rename_folder(world, session, d, &new_name);
                    }
                }
            } else {
                let lbl = ui.selectable_label(cwd == *d, name);
                if lbl.clicked() {
                    session.browser.navigate(d);
                    // Навигация по папке неявно раскрывает её ветку.
                    session.browser.expanded.insert(d.clone());
                }
                // Цель переноса: драг тайла из сетки над строкой (DB1).
                folder_drop_target(ui, session, &lbl, d);
                // Контекст-меню папки: избранное (этап 15e), новая папка,
                // переименование (DB1).
                lbl.context_menu(|ui| {
                    let fav = session.browser.settings.is_folder_favorite(d);
                    if ui
                        .button(if fav {
                            "Убрать из избранного"
                        } else {
                            "★ Папку в избранное"
                        })
                        .clicked()
                    {
                        session.browser.settings.toggle_folder(d);
                        session.browser.settings.save();
                        session.browser.listing = None;
                        ui.close();
                    }
                    if ui.button("Новая папка").clicked() {
                        new_folder(session, d);
                        ui.close();
                    }
                    // Новый рукописный шейдер (SG16): стартер договора
                    // (surface/glass/post/compute) в этой папке.
                    ui.menu_button("Новый рукописный шейдер ▸", |ui| {
                        use graphon_render::SgKind;
                        for (kind, label) in [
                            (SgKind::Surface, "Материал (surface)"),
                            (SgKind::MaterialPass, "Проход материала"),
                            (SgKind::Glass, "Стекло (glass)"),
                            (SgKind::Post, "Пост-эффект (post)"),
                            (SgKind::Compute, "Compute-пасс (AO)"),
                        ] {
                            if ui.button(label).clicked() {
                                new_shader_code(world, session, d, kind);
                                ui.close();
                            }
                        }
                    });
                    if ui.button("Переименовать").clicked() {
                        session.browser.editing = Some(d.clone());
                        session.browser.edit_buffer = last_seg(d).to_string();
                        session.browser.edit_focus_pending = true;
                        ui.close();
                    }
                    if ui
                        .button("🗑 Удалить")
                        .on_hover_text("Безвозвратно удалить папку со всем содержимым")
                        .clicked()
                    {
                        session.browser.delete_pending = Some(vec![(d.clone(), true)]);
                        ui.close();
                    }
                });
            }
        });
        if session.browser.expanded.contains(d) {
            tree_dir_rows(ui, world, session, dirs, d, depth + 1.0);
        }
    }
}

/// Тайлы текущей папки: папки — навигация, файлы — по типу.
/// Превью-шар (SG7d): дескриптор из кэша, готовый кадр из стора или
/// запрос рендера (≤2/кадр на render-thread). None — превью не будет
/// (нет графа/ключа) или кадр ещё печётся.
pub(crate) fn preview_tile_id(
    ui: &mut egui::Ui,
    world: &World,
    browser: &mut Browser,
    previews: &PreviewStore,
    request: Option<SgPreviewRequest>,
) -> Option<(egui::TextureId, f32, f32)> {
    let req = request?;
    let key = req.key.clone();
    if let Some(handle) = browser.thumbs.get(&key) {
        return Some((
            handle.id(),
            handle.size()[0] as f32,
            handle.size()[1] as f32,
        ));
    }
    let mut store = previews_lock(&previews);
    match store.remove(&key) {
        Some(image) => {
            let (w, h) = (image.width() as f32, image.height() as f32);
            let handle = ui.ctx().load_texture(
                format!("preview:{key}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            let id = (handle.id(), w, h);
            browser.thumbs.insert(key, handle);
            Some(id)
        }
        None => {
            if browser.pending_previews.insert(key.clone()) {
                let mut g = req.graph;
                graphon_render::shader_graph::bake_textures(
                    &mut g,
                    &mut |p| world.textures.id_of(p),
                    &mut |p| world.textures_data.id_of(p),
                    // Превью браузера живёт без реестра env (SG26f): не
                    // грузим .exr ради иконки — чёрный слой 0.
                    &mut |_| None,
                );
                browser
                    .sg_preview_requests
                    .push(SgPreviewRequest { graph: g, ..req });
            }
            None
        }
    }
}

/// Тайл превью compute-графа (П.2): тот же кэш браузера, но без запекания
/// текстур (compute текстуры не сэмплит) и с очередью dispatch-превью.
/// None — превью не будет или кадр ещё печётся.
pub(crate) fn compute_preview_tile_id(
    ui: &mut egui::Ui,
    browser: &mut Browser,
    previews: &PreviewStore,
    request: Option<SgComputePreviewRequest>,
) -> Option<(egui::TextureId, f32, f32)> {
    let req = request?;
    let key = req.key.clone();
    if let Some(handle) = browser.thumbs.get(&key) {
        return Some((
            handle.id(),
            handle.size()[0] as f32,
            handle.size()[1] as f32,
        ));
    }
    let mut store = previews_lock(&previews);
    match store.remove(&key) {
        Some(image) => {
            let (w, h) = (image.width() as f32, image.height() as f32);
            let handle = ui.ctx().load_texture(
                format!("preview:{key}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            let id = (handle.id(), w, h);
            browser.thumbs.insert(key, handle);
            Some(id)
        }
        None => {
            if browser.pending_previews.insert(key.clone()) {
                browser.sg_compute_requests.push(req);
            }
            None
        }
    }
}

/// Попап переименования файла (контекст-меню тайла): Enter/«ОК» —
/// переименовать, Esc/«Отмена» — закрыть.
fn rename_popup(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let Some(rel) = session.browser.rename_file.clone() else {
        return;
    };
    let (mut commit, mut close) = (false, false);
    egui::Window::new("Переименовать")
        .id(Id::new("cb_rename_file"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            ui.label(format!("{ROOT}/{rel}"));
            let edit = ui.add(
                egui::TextEdit::singleline(&mut session.browser.rename_buffer).desired_width(220.0),
            );
            if session.browser.edit_focus_pending {
                edit.request_focus();
                session.browser.edit_focus_pending = false;
            }
            if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                commit = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            ui.horizontal(|ui| {
                if ui.button("ОК").clicked() {
                    commit = true;
                }
                if ui.button("Отмена").clicked() {
                    close = true;
                }
            });
        });
    if commit {
        let new_name = session.browser.rename_buffer.trim().to_string();
        rename_asset(world, session, &rel, &new_name);
        close = true;
    }
    if close {
        session.browser.rename_file = None;
        session.browser.edit_focus_pending = false;
    }
}

/// Диалог подтверждения безвозвратного удаления (Delete / контекст-меню):
/// список целей, предупреждение «используется в» по индексу ссылок,
/// Enter/«Удалить» — применить, Esc/«Отмена» — закрыть. Решение
/// применяется после блока окна, поле очищается (паттерн anim_editor).
fn delete_popup(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let Some(targets) = session.browser.delete_pending.clone() else {
        return;
    };
    // Индекс ссылок — свежий, чтобы «используется в» было честным.
    if session.refs_dirty {
        session.refs =
            crate::refs_index::RefsIndex::build_with_project(&PathBuf::from(ROOT), &world.project);
        session.refs_dirty = false;
    }
    let mut usage: Vec<String> = Vec::new();
    for (rel, is_dir) in &targets {
        if *is_dir {
            continue; // состав папки не разворачиваем: предупреждение — по файлам
        }
        usage.extend(session.refs.users_of(rel).iter().cloned());
    }
    usage.sort();
    usage.dedup();
    let (mut confirm, mut close) = (false, false);
    egui::Window::new("Удаление")
        .id(Id::new("cb_delete_assets"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ui.ctx(), |ui| {
            let n_dirs = targets.iter().filter(|t| t.1).count();
            let n_files = targets.len() - n_dirs;
            let what = match (n_files, n_dirs) {
                (f, 0) => format!("{f} файлов"),
                (0, d) => format!("{d} папок (со всем содержимым)"),
                (f, d) => format!("{f} файлов, {d} папок (со всем содержимым)"),
            };
            ui.label(format!("Безвозвратно удалить {what}?"));
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(120.0)
                .show(ui, |ui| {
                    for (rel, is_dir) in &targets {
                        ui.label(format!("{}{rel}", if *is_dir { "📁 " } else { "· " }));
                    }
                });
            if !usage.is_empty() {
                ui.add_space(4.0);
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!("⚠ Используется в {} файлах:", usage.len()),
                );
                for u in usage.iter().take(5) {
                    ui.small(format!("· {u}"));
                }
                if usage.len() > 5 {
                    ui.small(format!("… и ещё {}", usage.len() - 5));
                }
            }
            if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                confirm = true;
            }
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                close = true;
            }
            ui.horizontal(|ui| {
                if ui.button("Удалить").clicked() {
                    confirm = true;
                }
                if ui.button("Отмена").clicked() {
                    close = true;
                }
            });
        });
    if confirm {
        confirm_delete(world, session, targets);
        close = true;
    }
    if close {
        session.browser.delete_pending = None;
    }
}

#[cfg(test)]
pub(crate) use tests::sg22i_material_files;

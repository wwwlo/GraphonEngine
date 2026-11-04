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

/// Корень ассетов на диске (относительно CWD — так же живут пути сцен).
pub const ROOT: &str = "assets";
/// Виртуальная папка дерева с процедурными мешами (не существует на диске).
pub const BUILTIN_REL: &str = ":builtin";
/// Виртуальная папка «Избранное» (этап 15e): избранные ассеты.
pub const FAVORITES_REL: &str = ":favorites";
/// Сторона 3D-превью меша — согласована с graphon_render::preview.
pub const PREVIEW_SIZE: usize = 128;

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
    /// Оверрайды страницы (SG17c): у .gsm — резолвнутый мердж цепочки,
    /// у .gsg — пусто (дефолты). uid при этом — корневой граф.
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
    /// Кривые/градиенты (.gecv).
    pub curve: bool,
    /// Карты ввода (.geim).
    pub input_map: bool,
    /// Навигационные сетки (.genav).
    pub navmesh: bool,
    /// NLA-композиции (.genla) — монтаж анимации поверх клипов скина.
    pub nla: bool,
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
            curve: true,
            input_map: true,
            navmesh: true,
            nla: true,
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
            AssetKind::ShaderGraph
            | AssetKind::ShaderCode
            | AssetKind::MaterialInstance
            | AssetKind::ShaderFunction => self.shader,
            AssetKind::Material | AssetKind::DecalMaterial => self.material,
        AssetKind::BehaviorGraph => self.behavior,
        AssetKind::Curve => self.curve,
        AssetKind::InputMap => self.input_map,
        AssetKind::NavMesh => self.navmesh,
        AssetKind::NlaComposition => self.nla,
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
            && self.nla)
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
    /// glTF/GLB/.blend — на диске; сетка раскрывает файл в тайлы по мешам
    /// внутри. .gem (этап 16c) — нативный формат, один меш на файл.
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
    /// Материал-инстанс .gsm (SG17b): оверрайды параметров поверх .gsg /
    /// другого .gsm; драг на объект — назначить (extract резолвит цепочку).
    MaterialInstance,
    /// Материал-ассет .gmat (этап 43): полный материал — шейдер+текстура+
    /// PBR+параметры; драг на объект/поверхность — назначить ссылкой.
    Material,
    /// Материал декали .gdm (этап 50b): текстуры + параметры каналов;
    /// драг на выделенную декаль — назначить ссылкой.
    DecalMaterial,
    /// Визуальный скрипт .geb (этап 23b): двойной клик — редактор скрипта,
    /// драг на выделенный объект — назначить сущности.
    BehaviorGraph,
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
    ShaderFunction,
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
pub fn classify(file_name: &str) -> Option<AssetKind> {
    let ext = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" | "blend" | "gem" => Some(AssetKind::Mesh),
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
        "gsm" => Some(AssetKind::MaterialInstance),
        "gmat" => Some(AssetKind::Material),
        "gdm" => Some(AssetKind::DecalMaterial),
        "geb" => Some(AssetKind::BehaviorGraph),
        "wgsl" => Some(AssetKind::ShaderCode),
        "gsf" => Some(AssetKind::ShaderFunction),
        "gecv" => Some(AssetKind::Curve),
        "geim" => Some(AssetKind::InputMap),
        "genav" => Some(AssetKind::NavMesh),
        "genla" => Some(AssetKind::NlaComposition),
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
        AssetKind::ShaderGraph
        | AssetKind::ShaderCode
        | AssetKind::MaterialInstance
        | AssetKind::ShaderFunction => "shader_graphs",
        AssetKind::BehaviorGraph => "behaviors",
        AssetKind::Curve => "curves",
        AssetKind::InputMap => "input",
        // Запечённые сетки (55): одна на сцену, кладётся запеканием.
        AssetKind::NavMesh => "nav",
        // Монтажи анимации — рядом с клипами/скелетами.
        AssetKind::NlaComposition => "anims",
        AssetKind::Folder => "",
    }
}

/// Листинг папки: сначала подпапки, затем файлы (в обоих — по алфавиту без
/// учёта регистра). Скрытые/служебные файлы отсеяны классификацией.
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
        } else if let Some(kind) = classify(&name) {
            files.push(entry(kind));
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
mod fs_ops;
mod asset_ops;
mod tiles;
mod icons;
mod import_params;
#[cfg(test)]
mod tests;

pub use fs_ops::*;
pub use asset_ops::*;
pub use tiles::*;
pub use icons::*;
pub use import_params::*;
pub(crate) use fs_ops::*;
pub(crate) use asset_ops::*;
pub(crate) use tiles::*;
pub(crate) use icons::*;
pub(crate) use import_params::*;

/// Поверхность живого холста шейдер-графа (окно или док) в координатах
/// экрана прошлого кадра. Релиз текстуры над ней НЕ съедается дропом
/// браузера: snarl_ui рисуется ниже по кадру и ставит ноду ConstantTexture.
/// Окно с .gsm/.gmat холста snarl не содержит — груз отдаётся обычному пути.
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
#[derive(Default)]
pub struct Browser {
    /// Панель показана (Ctrl+B; F1 прячет весь UI — см. session.visible).
    pub open: bool,
    /// Прикреплена нижним доком (этап 29); false — плавающее окно.
    /// По умолчанию true — выставляется при создании сессии
    /// (EditorUi::new; derive(Default) даёт false, как у прочих окон).
    pub docked: bool,
    /// Показанная папка (rel от корня; "" — корень, [`BUILTIN_REL`] —
    /// процедурные меши).
    cwd: String,
    /// Раскрытые узлы дерева.
    expanded: HashSet<String>,
    /// Кэш листинга текущей папки/поиска (None — пересканировать).
    listing: Option<Vec<AssetEntry>>,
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
    /// Декодированные миниатюры PNG (rel → None = файл не читается).
    thumb_images: HashMap<String, Option<egui::ColorImage>>,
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
    /// Папка-цель переноса при драге из сетки (rel; кадр от `tree_ui` —
    /// строки сами выставляют её, пока над ними висит груз).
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

    /// Полная инвалидация кэшей (кнопка «Обновить», импорт, вотчер).
    pub fn invalidate(&mut self) {
        self.listing = None;
        self.mesh_names.clear();
        self.tree_dirs.clear();
    }

    /// Точечная инвалидация одного ассета (вотчер, этап 15d): листинг,
    /// кэш имён мешей и превью файла — ключи превью мешей начинаются с
    /// «file:{rel}».
    pub fn invalidate_asset(&mut self, rel: &str) {
        self.listing = None;
        self.mesh_names.remove(rel);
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
        self.tree_dirs.clear();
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

    /// Готовый листинг для сетки: поиск по дереву, «Избранное» либо
    /// текущая папка (с фильтром типов, этап 15e).
    fn ensure_listing(&mut self) {
        if self.listing.is_some() {
            return;
        }
        let root = PathBuf::from(ROOT);
        if self.search.trim().is_empty() {
            self.listing = Some(if self.cwd == BUILTIN_REL {
                Vec::new() // процедурные меши рисуются из мира
            } else if self.cwd == FAVORITES_REL {
                // Избранные ассеты: обход дерева + пересечение с настройками.
                let mut all = Vec::new();
                walk_files(&root, "", &mut all);
                all.retain(|e| self.settings.favorite_assets.contains(&e.rel));
                all
            } else {
                scan_dir(&root, &self.cwd)
            });
            if self.tree_dirs.is_empty() {
                let mut dirs = Vec::new();
                walk_dirs(&root, "", &mut dirs);
                self.tree_dirs = dirs;
            }
        } else {
            self.listing = Some(search_all(&root, self.search.trim()));
        }
        // Фильтр типов (виртуальные папки процедурных не фильтруются).
        if let Some(list) = &mut self.listing {
            if self.cwd != BUILTIN_REL {
                list.retain(|e| self.filters.allows(e.kind));
            }
        }
    }

    /// Имена мешей файла (лениво, с кэшем). Пустой вектор — файл не
    /// разобран (сетка покажет один тайл на файл). .blend раскрывается по
    /// мешам ТОЛЬКО из свежего кэша конверсии: без кэша — один тайл (первый
    /// меш), конверсия в отрисовке UI не запускается — она бывает при
    /// импорте или первом спавне, после чего тайлы появляются.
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
        let mut order = Vec::new();
        if self.search.trim().is_empty() && self.cwd == BUILTIN_REL {
            order.extend(["plane", "cube", "sphere"].map(String::from));
        } else {
            let entries = self.listing.clone().unwrap_or_default();
            let lod_expanded = self.lod_expanded.clone();
            for e in &entries {
                if e.kind != AssetKind::Mesh {
                    order.push(e.rel.clone());
                    continue;
                }
                let names = self.mesh_names(&e.rel);
                if names.is_empty() {
                    order.push(format!("file:{}", e.rel));
                    continue;
                }
                for name in &names {
                    if mesh_line_visible(&names, &e.rel, name, &lod_expanded) {
                        order.push(format!("file:{}#{}", e.rel, name));
                    }
                }
            }
        }
        self.order = order;
    }
}

/// .blend ли это (регистр расширения не важен).
pub fn is_blend(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| e.eq_ignore_ascii_case("blend"))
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
    let rect = crate::editor::docked_window_ui(
        &BROWSER_SPEC,
        ui,
        session.browser.open,
        session.browser.docked,
        |ui| browser_body_ui(ui, world, session, previews),
    );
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
    if let Some(rect) = out.shown {
        session.capture_float_rect(CB_TITLE, rect);
    }
    session.browser.open = out.open;
    if let Some(rect) = out.shown {
        browser_drop_zone_ui(ui, rect.top(), session);
    }
    rename_popup(ui, world, session);
    delete_popup(ui, world, session);
}

/// Граница «панель / вьюпорт» для дропа DnD + подсветка зоны приема.
fn browser_drop_zone_ui(ui: &mut egui::Ui, panel_top: f32, session: &mut EditorSession) {
    session.browser.panel_top = Some(panel_top);
    if egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        let ctx = ui.ctx().clone();
        let screen = ctx.viewport_rect();
        let viewport = Rect::from_min_max(screen.min, Pos2::new(screen.max.x, panel_top));
        let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_dnd_zone")));
        painter.rect_stroke(viewport, 0.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
    }
}

/// Тело браузера — общее для дока и плавающего окна (этап 29).
fn browser_body_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    // Порядок тайлов для Shift-диапазона — до любых кликов этого кадра.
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
                .hint_text("Поиск…"),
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
        } else if cwd.is_empty() {
            ROOT.to_string()
        } else {
            format!("{ROOT} › {}", cwd.replace('/', " › "))
        };
        ui.label(crumbs);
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
                .auto_shrink(false)
                .show(ui, |ui| {
                    tree_ui(ui, world, session);
                });
        });

    egui::CentralPanel::no_frame().show(ui, |ui| {
        let entries = session.browser.listing.clone().unwrap_or_default();
        let search_active = !session.browser.search.trim().is_empty();
        let cwd = session.browser.cwd.clone();
        // Скролл строго вертикальный (как сетка Godot): в both-варианте
        // ширина контента бесконечна, перенос horizontal_wrapped молча
        // отключается и значки уезжают в одну горизонтальную ленту.
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.add_space(4.0);
                // Иконные режимы — сетка с переносом; список/таблица — по
                // одной строке на ассет (таблица — с шапкой колонок).
                match session.browser.view {
                    ViewMode::List | ViewMode::Details => {
                        if session.browser.view == ViewMode::Details {
                            details_header(ui);
                        }
                        ui.vertical(|ui| {
                            listing_tiles(
                                ui,
                                world,
                                session,
                                previews,
                                &entries,
                                search_active,
                                &cwd,
                            )
                        });
                    }
                    _ => {
                        ui.horizontal_wrapped(|ui| {
                            listing_tiles(
                                ui,
                                world,
                                session,
                                previews,
                                &entries,
                                search_active,
                                &cwd,
                            )
                        });
                    }
                }
                // Пустое место под тайлами (ПКМ не по ассету/папке) — как у строк
                // дерева: «Создать папку» в показанной директории. Виртуальные
                // режимы (поиск, «Встроенные», «Избранное») дисковой папки
                // не имеют — меню не получают.
                if !search_active && cwd != BUILTIN_REL && cwd != FAVORITES_REL {
                    let bg = ui.allocate_response(ui.available_size(), Sense::click());
                    bg.context_menu(|ui| {
                        if ui.button("Создать папку").clicked() {
                            new_folder(session, &cwd);
                            ui.close();
                        }
                        // Создать материал «с нуля» (SG22i): дефолтный .gsg
                        // (новая поверхность) + .gmat над ним — как новый
                        // Material в UE, сразу со своим графом.
                        if ui
                            .button("Создать материал")
                            .on_hover_text("Новая поверхность .gsg + материал .gmat над ней")
                            .clicked()
                        {
                            new_material_pair(world, session, &cwd, MaterialPreset::Surface);
                            ui.close();
                        }
                        // Пресет «Unlit»: тот же .gsg+.gmat, но граф сразу
                        // unlit — текстура × Tint в emissive, без света и GI.
                        if ui
                            .button("Создать Unlit-материал")
                            .on_hover_text("Unlit-материал: .gsg с пресетом + .gmat над ним")
                            .clicked()
                        {
                            new_material_pair(world, session, &cwd, MaterialPreset::Unlit);
                            ui.close();
                        }
                        // Пресет «Custom Lighting» (аналог Unity Shader Graph
                        // Custom Lighting): ламберт с тенью, ambient и циклом
                        // точечных огней — свет считается нодами графа.
                        if ui
                            .button("Создать Custom Lighting-материал")
                            .on_hover_text(
                                "Custom-lighting-материал: .gsg с пресетом + .gmat над ним",
                            )
                            .clicked()
                        {
                            new_material_pair(world, session, &cwd, MaterialPreset::CustomLighting);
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
                        // полей кривых частиц (пикер в панели «Частицы»).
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
                            new_curve_file(
                                session,
                                &cwd,
                                crate::curve::CurveAsset::default_gradient(),
                            );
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
                    });
                }
            });
    });
}

/// Строка дерева как цель переноса (DB1): пока над ней висит груз из
/// сетки — запомнить папку и подсветить строку.
fn tree_drop_target(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    resp: &egui::Response,
    rel: &str,
) {
    if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        return;
    }
    if resp.hovered() {
        session.browser.drop_folder = Some(rel.to_string());
    }
    if session.browser.drop_folder.as_deref() == Some(rel) {
        ui.painter()
            .rect_stroke(resp.rect, 3.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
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
        tree_drop_target(ui, session, &lbl, "");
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
            tree_drop_target(ui, session, &lbl, &folder);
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
                tree_drop_target(ui, session, &lbl, d);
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

fn entry_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
    match e.kind {
        // Исходник шейдера (SG14b/SG16): двойной клик — «Импорт как граф»;
        // драг — назначить выделенному рукописным материалом. Ошибки
        // импорта/валидации — в модалку отчёта, не в тихий лог.
        AssetKind::ShaderCode => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_graph_big(p, r);
                },
            );
            if resp.double_clicked() {
                import_wgsl_as_graph(world, session, &rel);
                ui.ctx().request_repaint();
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::ShaderCode,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Функция (SG19): двойной клик — редактор графа (панель умеет
        // kind: function), драг — на холст графа (SG19b) / пока лог.
        AssetKind::ShaderFunction => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_graph_big(p, r);
                },
            );
            if resp.double_clicked() {
                session.shader_editing = Some(rel.clone());
                // Как у .gsg: окно редактора обязано ОТКРЫТЬСЯ — иначе при
                // закрытом редакторе двойной клик молча терялся (фикс SG22e).
                session.shader_editor_open = true;
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::ShaderFunction,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Кривая/градиент (.gecv): двойной клик — редактор кривой, драг —
        // на поле кривой в панели частиц (пикер забирает груз в том же
        // кадре — см. drop_payload, ветка Curve).
        AssetKind::Curve => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_curve_big(p, r);
                },
            );
            if resp.double_clicked() {
                session.curve_editing = Some(rel.clone());
                // Как у .gsg: окно обязано ОТКРЫТЬСЯ — иначе при закрытом
                // редакторе двойной клик молча теряется (фикс SG22e).
                session.curve_editor_open = true;
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::Curve,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::InputMap => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_input_map_big(p, r);
                },
            );
            if resp.double_clicked() {
                // Двойной клик открывает окно «Ввод» (ребиндинг/правка).
                session.input_window_open = true;
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::NavMesh => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_navmesh_big(p, r);
                },
            );
            if resp.double_clicked() {
                // Двойной клик — окно «Навмеш» (параметры/перезапекание).
                session.navmesh_window_open = true;
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::NlaComposition => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_nla_big(p, r);
                },
            );
            if resp.double_clicked() {
                // Как у .gecv: окно обязано ОТКРЫТЬСЯ — иначе при закрытом
                // редакторе двойной клик молча теряется.
                session.nla_editing = Some(rel.clone());
                session.nla_window_open = true;
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::Folder => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                e.rel.clone(),
                |p, r| {
                    paint_folder_big(p, r);
                },
            );
            if resp.double_clicked() {
                session.browser.navigate(&rel);
                session.browser.expanded.insert(rel.clone());
            }
            // Контекст-меню тайла папки (как у строки дерева): удаление.
            resp.context_menu(|ui| {
                if ui
                    .button("🗑 Удалить")
                    .on_hover_text("Безвозвратно удалить папку со всем содержимым")
                    .clicked()
                {
                    session.browser.delete_pending = Some(vec![(rel.clone(), true)]);
                    ui.close();
                }
            });
        }
        AssetKind::Mesh => {
            // glTF-файл раскрывается в тайлы по мешам (ключ тайла = ключ
            // библиотеки «file:путь#имя», как в ссылках сцены). LOD-группа
            // (49b-UI): уровни 1..n свёрнуты под голову `<base>_LOD0`;
            // стрелка у тайла-головы тоглит раскрытие, по умолчанию —
            // свёрнуто.
            let names = session.browser.mesh_names(&e.rel);
            let meta = (e.size, e.modified);
            if names.is_empty() {
                let key = format!("file:{}", e.rel);
                mesh_tile(ui, world, session, previews, &key, &e.name, &e.rel, meta);
            } else {
                for name in &names {
                    if !mesh_line_visible(&names, &e.rel, name, &session.browser.lod_expanded) {
                        continue;
                    }
                    let key = format!("file:{}#{}", e.rel, name);
                    let resp = mesh_tile(ui, world, session, previews, &key, name, &e.rel, meta);
                    if let Some(base) = lod_group_head(&names, name) {
                        let group = format!("{}#{}", e.rel, base);
                        let levels = names
                            .iter()
                            .filter(|n| {
                                crate::world::parse_lod_suffix(n).is_some_and(|(b, _)| b == base)
                            })
                            .count();
                        lod_collapse_arrow(ui, session, &group, levels, &resp);
                    }
                }
            }
        }
        AssetKind::Texture => {
            let rel = e.rel.clone();
            let thumb = texture_thumb(ui, session, &rel);
            let tex_id = thumb.as_ref().map(|t| t.id());
            let aspect = thumb
                .as_ref()
                .map(|t| (t.size()[0] as f32, t.size()[1] as f32));
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                move |p, r| match (tex_id, aspect) {
                    (Some(id), Some((w, h))) => paint_image(p, r, id, w, h),
                    _ => paint_tex_placeholder(p, r),
                },
            );
            if resp.double_clicked() {
                assign_texture_to_selected(world, session, &rel);
            }
            // Драг — груз: дроп на холст шейдер-графа ставит ноду
            // ConstantTexture (ключ — полный путь библиотеки, как у ноды);
            // дроп на вьюпорт/декаль/дерево — по kind в drop_payload.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: format!("{ROOT}/{rel}"),
                        label: e.name.clone(),
                        kind: AssetKind::Texture,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::Scene => {
            let rel = e.rel.clone();
            // Активная сцена (открыта в редакторе) помечена ● — при
            // мультисценности в папке несколько .ges, активную должно быть
            // видно без двойного клика. Путь сессии может быть абсолютным
            // (файловый диалог) — сравниваем суффиксом.
            let full = format!("{ROOT}/{rel}");
            let open = session.scene_path.replace('\\', "/");
            let label = if open == full || open.ends_with(&format!("/{rel}")) {
                format!("● {}", e.name)
            } else {
                e.name.clone()
            };
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &label,
                rel.clone(),
                |p, r| {
                    paint_scene_big(p, r);
                },
            );
            if resp.double_clicked() {
                let path = format!("{ROOT}/{rel}");
                session.load_scene_from(world, &path);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::Prefab => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_scene_big(p, r);
                },
            );
            // Двойной клик — спавн в центр вида; драг — DnD в вьюпорт
            // (этап 14b). Точка дропа обрабатывается в drop_payload.
            if resp.double_clicked() {
                let center = (
                    session.browser.win_px.0 * 0.5,
                    session.browser.win_px.1 * 0.5,
                );
                let (w, h) = session.browser.win_px;
                session.spawn_prefab_at(
                    world,
                    center,
                    (w.max(1.0) as u32, h.max(1.0) as u32),
                    &rel,
                );
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::Prefab,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::Sound => {
            let rel = e.rel.clone();
            // Ключ буфера — как при импорте («assets/sounds/x.wav»).
            let key = format!("{ROOT}/{rel}");
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_sound_big(p, r);
                },
            );
            // Двойной клик — play/stop превью (аудиосистеме через main.rs).
            if resp.double_clicked() {
                session.browser.sound_requests.push(key.clone());
            }
            // Драг — груз для DnD: дроп в вьюпорт спавнит эмиттер.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key,
                        label: e.name.clone(),
                        kind: AssetKind::Sound,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::ShaderGraph => {
            let rel = e.rel.clone();
            // Превью материал-шара (SG7d): uid из мировой карты (граф не
            // загружен — ленивая загрузка), ключ «sgpreview:{uid}». Готовый
            // кадр → GPU-текстура; нет — разовый запрос рендер-потоку с
            // запечённым клоном графа.
            let uid = match world.shader_uid_of(&rel) {
                Some(u) => Some(u),
                None => world.load_shader_graph(&rel).ok(),
            };
            let key = uid.map(|u| format!("sgpreview:{u}"));
            // Compute-графы (SG15) без материал-шара: их результат — кадр
            // AO, шар его не представляет; тайл рисует иконку графа.
            let previewable = uid
                .and_then(|u| world.shader_graphs.get(&u))
                .map(|gr| gr.kind)
                != Some(graphon_render::SgKind::Compute);
            let preview_id = if !previewable {
                None
            } else {
                match (uid, key.as_deref()) {
                    (Some(u), Some(k)) => {
                        if let Some(handle) = session.browser.thumbs.get(k) {
                            Some((
                                handle.id(),
                                handle.size()[0] as f32,
                                handle.size()[1] as f32,
                            ))
                        } else {
                            let mut store = previews_lock(&previews);
                            match store.remove(k) {
                                Some(image) => {
                                    let (w, h) = (image.width() as f32, image.height() as f32);
                                    let handle = ui.ctx().load_texture(
                                        format!("preview:{k}"),
                                        image,
                                        egui::TextureOptions::LINEAR,
                                    );
                                    let id = (handle.id(), w, h);
                                    session.browser.thumbs.insert(k.to_string(), handle);
                                    Some(id)
                                }
                                None => {
                                    if session.browser.pending_previews.insert(k.to_string()) {
                                        if let Some(g) = world.shader_graphs.get(&u).cloned() {
                                            let textures = world.textures.clone();
                                            let mut baked = g;
                                            graphon_render::shader_graph::bake_textures(
                                                &mut baked,
                                                &mut |p| textures.id_of(p),
                                                &mut |_| None,
                                            );
                                            session.browser.sg_preview_requests.push(
                                                SgPreviewRequest {
                                                    uid: u,
                                                    key: k.to_string(),
                                                    graph: baked,
                                                    mesh: graphon_render::mesh::MeshId::SPHERE,
                                                    overrides: Default::default(),
                                                },
                                            );
                                        }
                                    }
                                    None
                                }
                            }
                        }
                    }
                    _ => None,
                }
            };
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                move |p, r| match preview_id {
                    Some((id, w, h)) => paint_image(p, r, id, w, h),
                    None => paint_graph_big(p, r),
                },
            );
            // Двойной клик — открыть редактор графа (SG6).
            if resp.double_clicked() {
                session.shader_editing = Some(rel.clone());
                session.shader_editor_open = true;
            }
            // Драг — груз: дроп на выделенный объект назначает материалу.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::ShaderGraph,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Материал-инстанс .gsm (SG17b): превью-шар корневого графа с
        // резолвнутым мерджем оверрайдов; ключ — sgpreview:{uid}:{хэш}
        // (правка .gsm меняет хэш — тайл перезапросит кадр).
        AssetKind::MaterialInstance => {
            let rel = e.rel.clone();
            // Ленивая загрузка (как у .gsg): uid есть — читаем мир, нет —
            // грузим один раз (каждый кадр перезагружать нельзя: загрузчик
            // сбрасывает кэши страниц).
            let inst = match world.material_instance_uid_of(&rel) {
                Some(u) => world.material_instances.get(&u).cloned(),
                None => world
                    .load_material_instance(&rel)
                    .ok()
                    .and_then(|u| world.material_instances.get(&u).cloned()),
            };
            let resolved = inst.as_ref().and_then(|i| {
                world
                    .shader_uid_of(&i.parent.path)
                    .or_else(|| world.load_shader_graph(&i.parent.path).ok())
                    .and_then(|pu| world.resolve_material(pu))
            });
            let root_graph = resolved
                .as_ref()
                .and_then(|r| world.shader_graphs.get(&r.root_uid).cloned());
            let (uid, key) = match (&inst, &resolved) {
                (Some(_i), Some(r)) => {
                    let oh = crate::world::sg_overrides_hash(&r.merged);
                    (r.root_uid, format!("sgpreview:{}:{oh}", r.root_uid))
                }
                _ => (0, String::new()),
            };
            let request = root_graph.clone().map(|g| SgPreviewRequest {
                uid,
                key: key.clone(),
                graph: g,
                mesh: graphon_render::mesh::MeshId::SPHERE,
                overrides: resolved
                    .as_ref()
                    .map(|r| r.merged.clone())
                    .unwrap_or_default(),
            });
            let preview_id = preview_tile_id(ui, world, &mut session.browser, previews, request);
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                move |p, r| match preview_id {
                    Some((id, w, h)) => paint_image(p, r, id, w, h),
                    None => paint_graph_big(p, r),
                },
            );
            if resp.double_clicked() {
                session.shader_editing = Some(rel.clone());
                session.shader_editor_open = true;
            }
            // Драг — груз: дроп на выделенный объект назначает материал.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::MaterialInstance,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Материал-ассет .gmat (43): превью-шар его шейдера (граф или
        // корень цепочки .gsm с params ассета); без шейдера — иконка.
        // Драг — назначить выделенному объекту/поверхности.
        AssetKind::Material => {
            let rel = e.rel.clone();
            // Ленивая загрузка — как у .gsm: uid есть — из мира, нет —
            // одна загрузка (лоадер сбрасывает кэши страниц).
            let mat = match world.material_asset_uid_of(&rel) {
                Some(u) => world.materials.get(&u).cloned(),
                None => world
                    .load_material_asset(&rel)
                    .ok()
                    .and_then(|u| world.materials.get(&u).cloned()),
            };
            // Шейдер ассета: явный uid (если прогружен) или путь через
            // реестры графов/инстансов.
            let shader_uid = mat.as_ref().and_then(|m| m.shader.as_ref()).and_then(|g| {
                if g.uid != 0
                    && (world.shader_graphs.contains_key(&g.uid)
                        || world.material_instances.contains_key(&g.uid))
                {
                    Some(g.uid)
                } else {
                    world
                        .shader_uid_of(&g.path)
                        .or_else(|| world.material_instance_uid_of(&g.path))
                }
            });
            // .gsm — корень цепочки и мерж оверрайдов; .gsg — сам граф.
            let (root_uid, overrides) = match shader_uid.and_then(|u| world.resolve_material(u)) {
                Some(r) => (r.root_uid, r.merged),
                None => (
                    shader_uid.unwrap_or(0),
                    mat.as_ref()
                        .map(|m| m.sg_params.clone())
                        .unwrap_or_default(),
                ),
            };
            let oh = crate::world::sg_overrides_hash(&overrides);
            let key = if root_uid != 0 {
                format!("sgpreview:{root_uid}:{oh}")
            } else {
                String::new()
            };
            let request = world
                .shader_graphs
                .get(&root_uid)
                .cloned()
                .map(|g| SgPreviewRequest {
                    uid: root_uid,
                    key: key.clone(),
                    graph: g,
                    mesh: graphon_render::mesh::MeshId::SPHERE,
                    overrides,
                });
            let preview_id = preview_tile_id(ui, world, &mut session.browser, previews, request);
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                move |p, r| match preview_id {
                    Some((id, w, h)) => paint_image(p, r, id, w, h),
                    None => paint_graph_big(p, r),
                },
            );
            // Двойной клик — редактор материала (SG22i): параметры/
            // текстуры/PBR ассета + «Открыть граф».
            if resp.double_clicked() {
                session.shader_editing = Some(rel.clone());
                session.shader_editor_open = true;
            }
            // Драг — груз: дроп на выделенный объект назначает материал.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::Material,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Материал декали .gdm (50b): превью нет (плоское пятно, не шар);
        // двойной клик — в инспектор выделенной декали (50c), драг —
        // назначить выделенной декали.
        AssetKind::DecalMaterial => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_graph_big(p, r);
                },
            );
            if resp.double_clicked() {
                if session.selected_decal.is_none() {
                    log::info!(
                        "материал декали «{rel}»: выделите декаль — материал назначится драгом"
                    );
                }
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::DecalMaterial,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::BehaviorGraph => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_behavior_big(p, r);
                },
            );
            // Двойной клик — открыть редактор скрипта (23b-d).
            if resp.double_clicked() {
                session.behavior_editing = Some(rel.clone());
                session.behavior_editor_open = true;
            }
            // Драг — груз: дроп на выделенный объект вешает скрипт.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: rel.clone(),
                        label: e.name.clone(),
                        kind: AssetKind::BehaviorGraph,
                        rel: rel.clone(),
                    },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        AssetKind::Skeleton => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_sound_big(p, r);
                },
            );
            // Подпись на hover (файл читается только под курсором): число
            // джойнтов/клипов.
            let resp = if resp.hovered() {
                let info = graphon_render::gem::read_skeleton(&PathBuf::from(ROOT).join(&rel))
                    .map(|(s, c)| format!("{} джойнтов, {} клипов", s.num_joints(), c.len()));
                resp.on_hover_text(info.unwrap_or_else(|_| "скелет не читается".into()))
            } else {
                resp
            };
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
        // Клипы анимации (.gean, AN1): данные скиновых мешей — вливаются
        // в скин при его загрузке (merge по имени скелета), не спавнятся.
        AssetKind::AnimationClip => {
            let rel = e.rel.clone();
            let resp = tile_frame(
                ui,
                session,
                e.kind,
                (e.size, e.modified),
                &rel,
                &e.name,
                rel.clone(),
                |p, r| {
                    paint_clip_big(p, r);
                },
            );
            // Подпись на hover (файл читается только под курсором): число
            // клипов, скелет-цель, длительность.
            let resp = if resp.hovered() {
                let info = graphon_render::gem::read_anim_clip(&PathBuf::from(ROOT).join(&rel))
                    .map(|set| {
                        let total: f32 = set.clips.iter().map(|c| c.duration).sum();
                        let n = set.clips.len();
                        format!(
                            "{n} {} · скелет «{}» · {total:.1} с",
                            if n == 1 { "клип" } else { "клипов" },
                            set.skeleton_name
                        )
                    });
                resp.on_hover_text(info.unwrap_or_else(|_| "клипы не читаются".into()))
            } else {
                resp
            };
            asset_context_menu(&resp, world, session, &rel, e.kind);
        }
    }
}

/// Голова сворачиваемой LOD-группы (49b-UI): имя — `<base>_LOD0`, за
/// которым в списке субмеш есть хотя бы один уровень `<base>_LODk`
/// (k>=1). Возвращает base для ключа раскрытия «rel#base»; прочие имена
/// — None: одинокий `_LOD0` группы не составляет, как и уровень без
/// нулевого (`_LOD1` без `_LOD0` никого не прячет — показываем как есть).
fn lod_group_head(names: &[String], name: &str) -> Option<String> {
    let (base, level) = crate::world::parse_lod_suffix(name)?;
    if level != 0 {
        return None;
    }
    names
        .iter()
        .any(|n| crate::world::parse_lod_suffix(n).is_some_and(|(b, k)| b == base && k >= 1))
        .then_some(base)
}

/// Прячущийся член LOD-группы (49b-UI): имя — `<base>_LODk` (k>=1), чья
/// голова `<base>_LOD0` есть в списке. Тайлы таких имён рисуются только
/// при раскрытой группе; возвращает base для ключа раскрытия «rel#base».
fn lod_group_member(names: &[String], name: &str) -> Option<String> {
    let (base, level) = crate::world::parse_lod_suffix(name)?;
    if level == 0 {
        return None;
    }
    names
        .iter()
        .any(|n| crate::world::parse_lod_suffix(n).is_some_and(|(b, k)| b == base && k == 0))
        .then_some(base)
}

/// Видимость меш-лайна glTF-пучка: уровни LOD-группы 1..n скрыты, пока
/// группа свёрнута; голова и «немarked»-имена видны всегда. Один источник
/// для отрисовки сетки и для `rebuild_order`.
fn mesh_line_visible(
    names: &[String],
    rel: &str,
    name: &str,
    lod_expanded: &HashSet<String>,
) -> bool {
    match lod_group_member(names, name) {
        Some(base) => lod_expanded.contains(&format!("{rel}#{base}")),
        None => true,
    }
}

/// Размер стрелки свёртки LOD-группы (49b-UI) — квадрат под треугольник.
const LOD_ARROW: f32 = 16.0;

/// Стрелка свёртки LOD-группы у тайла-головы (`<base>_LOD0`): клик тоглит
/// раскрытие уровней 1..n. Место зависит от вида сетки: в иконных —
/// правый нижний угол квадрата иконки, в строковых — правый край строки
/// (у «Таблицы» — конец колонки имени, чтобы не лезть на «Изменён»).
/// Рисуется поверх тайла отдельным interact — её область перехватывает
/// клик/драг у тайла.
fn lod_collapse_arrow(
    ui: &egui::Ui,
    session: &mut EditorSession,
    group: &str,
    levels: usize,
    tile: &egui::Response,
) {
    let rect = tile.rect;
    let arrow = match session.browser.view {
        ViewMode::LargeIcons | ViewMode::Icons | ViewMode::SmallIcons => {
            let size = match session.browser.view {
                ViewMode::LargeIcons => 124.0,
                ViewMode::SmallIcons => 52.0,
                _ => TILE.x,
            };
            let square = Rect::from_center_size(rect.center(), vec2(size, size));
            Rect::from_min_size(
                square.max - vec2(LOD_ARROW + 2.0, LOD_ARROW + 2.0),
                vec2(LOD_ARROW, LOD_ARROW),
            )
        }
        ViewMode::Tiles | ViewMode::List => Rect::from_center_size(
            Pos2::new(rect.right() - LOD_ARROW / 2.0 - 4.0, rect.center().y),
            vec2(LOD_ARROW, LOD_ARROW),
        ),
        ViewMode::Details => {
            let name_w = (rect.width() - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
            Rect::from_center_size(
                Pos2::new(
                    rect.left() + 24.0 + name_w - LOD_ARROW / 2.0 - 3.0,
                    rect.center().y,
                ),
                vec2(LOD_ARROW, LOD_ARROW),
            )
        }
    };
    let expanded = session.browser.lod_expanded.contains(group);
    let resp = ui.interact(arrow, ui.id().with(("lod_arrow", group)), Sense::click());
    ui.painter().rect_filled(
        arrow,
        3.0,
        if resp.hovered() {
            ACCENT.gamma_multiply(0.45)
        } else {
            Color32::from_black_alpha(150)
        },
    );
    // Треугольник: вправо (свёрнуто) или вниз (раскрыто).
    let (a, b, c) = if expanded {
        (
            arrow.min,
            Pos2::new(arrow.max.x, arrow.min.y),
            Pos2::new(arrow.center().x, arrow.max.y),
        )
    } else {
        (
            arrow.min,
            Pos2::new(arrow.min.x, arrow.max.y),
            Pos2::new(arrow.max.x, arrow.center().y),
        )
    };
    ui.painter().add(egui::Shape::convex_polygon(
        vec![a, b, c],
        TEXT,
        Stroke::NONE,
    ));
    // Клик читаем до on_hover_text — он отдаёт response по значению.
    let clicked = resp.clicked();
    resp.on_hover_text(format!(
        "LOD-группа: {levels} ур. Клик — {}",
        if expanded {
            "свернуть"
        } else {
            "показать уровни"
        }
    ));
    if clicked && !session.browser.lod_expanded.insert(group.to_string()) {
        session.browser.lod_expanded.remove(group);
    }
}

fn mesh_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    key: &str,
    label: &str,
    asset_rel: &str,
    meta: (u64, Option<std::time::SystemTime>),
) -> egui::Response {
    // Готовое превью → GPU-текстура; нет — разовый запрос рендер-потоку.
    let preview_id = if let Some(handle) = session.browser.thumbs.get(key) {
        Some((
            handle.id(),
            handle.size()[0] as f32,
            handle.size()[1] as f32,
        ))
    } else {
        let mut store = previews_lock(&previews);
        match store.remove(key) {
            Some(image) => {
                let (w, h) = (image.width() as f32, image.height() as f32);
                let handle = ui.ctx().load_texture(
                    format!("preview:{key}"),
                    image,
                    egui::TextureOptions::LINEAR,
                );
                let id = (handle.id(), w, h);
                session.browser.thumbs.insert(key.to_string(), handle);
                Some(id)
            }
            None => {
                if session.browser.pending_previews.insert(key.to_string()) {
                    if let Some(id) = world.meshes.id_of(key) {
                        session
                            .browser
                            .preview_requests
                            .push((id.0, key.to_string()));
                    }
                }
                None
            }
        }
    };
    let resp = tile_frame(
        ui,
        session,
        AssetKind::Mesh,
        meta,
        key,
        label,
        key.to_string(),
        move |p, r| match preview_id {
            Some((id, w, h)) => paint_image(p, r, id, w, h),
            None => paint_mesh_placeholder(p, r),
        },
    );
    mesh_tile_actions(ui, world, session, key, label, asset_rel, &resp);
    resp
}

/// Действия тайла меша: двойной клик — спавн в центр экрана, драг —
/// груз для DnD (дроп обрабатывается на этом же response), контекст-меню
/// ассета.
fn mesh_tile_actions(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    asset_rel: &str,
    resp: &egui::Response,
) {
    if !asset_rel.is_empty() {
        asset_context_menu(resp, world, session, asset_rel, AssetKind::Mesh);
    }
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset {
                key: key.to_string(),
                label: label.to_string(),
                kind: AssetKind::Mesh,
                rel: asset_rel.to_string(),
            },
        );
    }
    if resp.drag_stopped() {
        let pos = ui.input(|i| i.pointer.interact_pos());
        drop_payload(ui, world, session, pos);
    }
    if resp.double_clicked() {
        let (w, h) = session.browser.win_px;
        session.spawn_mesh_at(
            world,
            (w * 0.5, h * 0.5),
            (w.max(1.0) as u32, h.max(1.0) as u32),
            key,
        );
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
        session.refs = crate::refs_index::RefsIndex::build(&PathBuf::from(ROOT));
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
            egui::ScrollArea::vertical().max_height(120.0).show(ui, |ui| {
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

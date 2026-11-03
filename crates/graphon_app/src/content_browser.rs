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

/// Имена мешей внутри glTF-файла (JSON читается без загрузки буферов).
/// Неименованные получают «mesh_N»; нечитаемый файл — пустой список.
/// Позиции соответствуют индексам мешей документа (importer берёт имя
/// по mesh.index()). Для списков «для человека» — [`read_visual_mesh_names`].
pub fn read_mesh_names(path: &Path) -> Vec<String> {
    let Ok(doc) = gltf::Gltf::open(path) else {
        return Vec::new();
    };
    doc.meshes()
        .enumerate()
        .map(|(i, m)| m.name().map_or_else(|| format!("mesh_{i}"), str::to_string))
        .collect()
}

/// Визуальные меши source (П3): без коллизионных прокси UCX_/UBX_/USP_ —
/// они не ассеты для спавна/конверсии, их читает конвертер в COLS-блок
/// .gem. ВНИМАНИЕ: позиции НЕ соответствуют индексам документа.
pub fn read_visual_mesh_names(path: &Path) -> Vec<String> {
    read_mesh_names(path)
        .into_iter()
        .filter(|n| crate::gltf::collision_prefix_of(n).is_none())
        .collect()
}

/// Nearest-даунсемпл RGBA8 до вписывания в квадрат `max` (пропорции
/// сохраняются). Миниатюры браузера; движок текстуры тоже сэмплирует
/// nearest — картинка в тайле совпадает с текстурой на объекте.
pub fn downsample_rgba(rgba: &[u8], w: u32, h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if w <= max && h <= max {
        return (rgba.to_vec(), w, h);
    }
    let scale = max as f32 / w.max(h) as f32;
    let (tw, th) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy = (((y as f32 + 0.5) / scale) as u32).min(h - 1) as usize;
        for x in 0..tw {
            let sx = (((x as f32 + 0.5) / scale) as u32).min(w - 1) as usize;
            let src = (sy * w as usize + sx) * 4;
            let dst = ((y * tw + x) * 4) as usize;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (out, tw, th)
}

/// Путь назначения без затирания: существующий файл → «имя_1.ext» и далее.
pub fn unique_dest(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for i in 1..1000 {
        let candidate = dir.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    candidate // крайне маловероятно; затирание — меньшее зло
}

// ─── Перенос и переименование (drag-and-drop, DB1) ───────────────────────

/// Корректность нового имени: не пустое, без разделителей пути, не
/// скрытое (точка в начале — служебные: .meta, .runtimes).
fn valid_entry_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('.') && !name.contains(['/', '\\'])
}

/// Перемещение файла ассета на новый rel: файл + sidecar .meta (+ свежий
/// runtime-GLB конверсии .blend, этап 15b). Цель проверяется заранее:
/// при ошибке rename состояние на диске не меняется.
fn fs_move_rel(root: &Path, old_rel: &str, new_rel: &str) -> Result<(), String> {
    let src = root.join(old_rel);
    let dst = root.join(new_rel);
    if !src.is_file() {
        return Err(format!("{ROOT}/{old_rel}: файла нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    // Runtime-кэш ищется ДО переименования: fresh_runtime_glb сверяет
    // mtime/size source с .meta — после rename источник «устареет».
    let runtime = if is_blend(&src) {
        crate::blend::fresh_runtime_glb(&src)
    } else {
        None
    };
    // fs::rename на Windows требует существующую папку назначения.
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("{old_rel} → {new_rel}: {e}"))?;
    // Sidecar .meta — источник uid (14a): переезжает вместе с файлом,
    // чтобы ссылки сцен «uid + путь» продолжили резолвиться. Был без
    // .meta (импортирован вручную) — заводим на новом месте.
    let meta_src = crate::asset_ids::meta_path_of(&src);
    let meta_dst = crate::asset_ids::meta_path_of(&dst);
    if meta_src.is_file() {
        if let Err(e) = std::fs::rename(&meta_src, &meta_dst) {
            log::warn!(".meta не переехал ({old_rel}): {e}");
        }
    } else if let Some(kind) = crate::asset_ids::meta_kind_of(last_seg(new_rel)) {
        crate::asset_ids::ensure_uid(&dst, kind);
    }
    // Runtime-GLB переезжает вместе с .blend, иначе конверсия заново.
    if let Some(rt) = runtime {
        let hex = rt
            .parent()
            .and_then(|p| p.file_name().map(|h| h.to_os_string()));
        let fname = rt.file_name().map(|f| f.to_os_string());
        if let (Some(hex), Some(fname), Some(to_parent)) = (hex, fname, dst.parent()) {
            let to_dir = to_parent.join(crate::asset_ids::RUNTIMES_DIR).join(hex);
            if std::fs::create_dir_all(&to_dir).is_ok() {
                let _ = std::fs::rename(rt, to_dir.join(fname));
            }
        }
    }
    Ok(())
}

/// Перенос файла в папку `dest_dir` (rel; "" — корень) с тем же именем.
/// Перенос в свою папку — no-op (Ok со старым rel).
fn fs_move(root: &Path, old_rel: &str, dest_dir: &str) -> Result<String, String> {
    let new_rel = if dest_dir.is_empty() {
        last_seg(old_rel).to_string()
    } else {
        format!("{dest_dir}/{}", last_seg(old_rel))
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    fs_move_rel(root, old_rel, &new_rel)?;
    Ok(new_rel)
}

/// Переименование файла в той же папке.
fn fs_rename(root: &Path, old_rel: &str, new_name: &str) -> Result<String, String> {
    if !valid_entry_name(new_name) {
        return Err(format!("имя «{new_name}» не годится"));
    }
    let new_rel = match parent_of(old_rel) {
        "" => new_name.to_string(),
        p => format!("{p}/{new_name}"),
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    fs_move_rel(root, old_rel, &new_rel)?;
    Ok(new_rel)
}

/// Переименование папки: дети и их .meta уезжают вместе с каталогом
/// (fs::rename каталога), префиксы ссылок чинит рескан реестра.
fn fs_rename_dir(root: &Path, old_rel: &str, new_name: &str) -> Result<String, String> {
    if !valid_entry_name(new_name) {
        return Err(format!("имя «{new_name}» не годится"));
    }
    let new_rel = match parent_of(old_rel) {
        "" => new_name.to_string(),
        p => format!("{p}/{new_name}"),
    };
    if new_rel == old_rel {
        return Ok(old_rel.to_string());
    }
    let src = root.join(old_rel);
    let dst = root.join(&new_rel);
    if !src.is_dir() {
        return Err(format!("{ROOT}/{old_rel}: папки нет"));
    }
    if dst.exists() {
        return Err(format!("{ROOT}/{new_rel}: уже существует"));
    }
    std::fs::rename(&src, &dst).map_err(|e| format!("{old_rel} → {new_rel}: {e}"))?;
    Ok(new_rel)
}

/// Безвозвратное удаление файла ассета: файл + sidecar .meta (+ .paint-
/// сайдкар набора кистей, если есть) + runtime-файлы конверсии. Отсутствие
/// sidecar — не ошибка.
fn fs_delete_file(root: &Path, rel: &str) -> Result<(), String> {
    let path = root.join(rel);
    if !path.is_file() {
        return Err(format!("{ROOT}/{rel}: файла нет"));
    }
    // uid ДО удаления .meta: runtime-файлы лежат в `<папка>/.runtimes/
    // <2 hex uid>/` и начинаются с `{uid:016x}` (.gem/.gesk/.gtex/.glb) —
    // чистим по префиксу сразу (stale-GC на rescan собрал бы их позже,
    // но мёртвый вес не должен дожидаться rescan'а).
    let uid = crate::asset_ids::read_meta(&path).map(|m| m.uid);
    std::fs::remove_file(&path).map_err(|e| format!("{rel}: {e}"))?;
    let meta = crate::asset_ids::meta_path_of(&path);
    if meta.is_file() {
        let _ = std::fs::remove_file(&meta);
    }
    let paint = graphon_render::paint::paint_sidecar_path(&path);
    if paint.is_file() {
        let _ = std::fs::remove_file(&paint);
    }
    if let Some(uid) = uid {
        remove_runtime_files(&path, uid);
    }
    Ok(())
}

/// Удаление runtime-файлов ассета: в корзине `<папка source>/.runtimes/
/// <2 hex uid>/` убираются файлы с префиксом `{uid:016x}`; пустые корзина
/// и `.runtimes` схлопываются. Префикс безопасен: у каждого ассета свой
/// uid, соседи в корзине (та же пара `2 hex`) чужим префиксом не трогаются.
fn remove_runtime_files(source: &Path, uid: u64) {
    let Some(parent) = source.parent() else {
        return;
    };
    let bucket = parent
        .join(crate::asset_ids::RUNTIMES_DIR)
        .join(format!("{:02x}", (uid >> 56) as u8));
    let prefix = format!("{uid:016x}");
    if let Ok(entries) = std::fs::read_dir(&bucket) {
        for e in entries.flatten() {
            let is_ours = e
                .file_name()
                .to_str()
                .is_some_and(|n| n.starts_with(&prefix));
            if is_ours && e.path().is_file() {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    let empty = |d: &Path| {
        std::fs::read_dir(d)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false)
    };
    if empty(&bucket) {
        let _ = std::fs::remove_dir(&bucket);
        let runtimes = parent.join(crate::asset_ids::RUNTIMES_DIR);
        if empty(&runtimes) {
            let _ = std::fs::remove_dir(&runtimes);
        }
    }
}

/// Безвозвратное удаление папки: рекурсивно, вместе с .meta и прочими
/// сайдкарами внутри (лежат рядом с источниками).
fn fs_delete_folder(root: &Path, rel: &str) -> Result<(), String> {
    let path = root.join(rel);
    if !path.is_dir() {
        return Err(format!("{ROOT}/{rel}: папки нет"));
    }
    std::fs::remove_dir_all(&path).map_err(|e| format!("{rel}: {e}"))
}

/// Свободное имя «Новая папка», «Новая папка (2)», (3)… в `dir` и создание
/// каталога. Возвращает rel созданной папки.
fn new_folder_at(root: &Path, dir: &str) -> String {
    let base = "Новая папка";
    for i in 0..1000 {
        let name = if i == 0 {
            base.to_string()
        } else {
            format!("{base} ({})", i + 1)
        };
        let rel = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&rel).exists() {
            if let Err(e) = std::fs::create_dir_all(root.join(&rel)) {
                log::warn!("новая папка {rel}: {e}");
            }
            return rel;
        }
    }
    dir.to_string() // крайне маловероятно
}

/// Открытые из файла редакторы (сцена, шейдер-граф, скрипт) продолжают
/// работать по новому пути — иначе Ctrl+S пересоздаст старый файл.
fn retarget_open_editors(session: &mut EditorSession, old_rel: &str, new_rel: &str) {
    let old = format!("{ROOT}/{old_rel}");
    let new = format!("{ROOT}/{new_rel}");
    if session.scene_path == old {
        session.scene_path = new;
    } else if session.scene_path.starts_with(&format!("{old}/")) {
        let tail = session.scene_path[old.len()..].to_string();
        session.scene_path = format!("{new}{tail}");
    }
    if session.shader_editing.as_deref() == Some(old_rel) {
        session.shader_editing = Some(new_rel.to_string());
    }
    if session.behavior_editing.as_deref() == Some(old_rel) {
        session.behavior_editing = Some(new_rel.to_string());
    }
    // SG17c-хвост: панель инстанса — сам открытый .gsm и ссылка на родителя.
    let p = &mut session.shader_panel;
    let dir_old = format!("{old_rel}/");
    let dir_new = format!("{new_rel}/");
    let remap = |s: &str| -> Option<String> {
        if s == old_rel {
            Some(new_rel.to_string())
        } else if s.starts_with(&dir_old) {
            Some(format!("{dir_new}{}", &s[dir_old.len()..]))
        } else {
            None
        }
    };
    if let Some(nu) = remap(p.instance_loaded.as_deref().unwrap_or("")) {
        p.instance_loaded = Some(nu);
    }
    if let Some(nu) = remap(p.loaded.as_deref().unwrap_or("")) {
        p.loaded = Some(nu);
    }
    // Рабочая копия: родитель переехал — путь в ней тоже.
    if let Some(inst) = p.instance.as_mut() {
        if let Some(nu) = remap(&inst.parent.path) {
            inst.parent.path = nu;
        }
    }
}

/// SG17c-хвост: перезаписать parent.path в .gsm-файлах, ссылающихся на
/// перенесённый/переименованный .gsg (точное совпадение или префикс папки).
/// Резолв по uid пережил бы переезд (uid в .meta стабилен), но «Открыть
/// граф», отображение и загрузка по пути должны указывать на новое место.
fn retarget_instance_parents(
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_rel: &str,
    is_dir: bool,
) {
    retarget_instance_parents_in(Path::new(ROOT), world, session, old_rel, new_rel, is_dir);
}

/// Ядро ретаргета с явным корнем (тесты гоняют его во временном каталоге).
pub(crate) fn retarget_instance_parents_in(
    root: &Path,
    world: &mut World,
    session: &mut EditorSession,
    old_rel: &str,
    new_rel: &str,
    is_dir: bool,
) {
    if !(old_rel.ends_with(".gsg") || is_dir) {
        return; // ретаргетят только родители-графы
    }
    if session.refs_dirty {
        session.refs = crate::refs_index::RefsIndex::build(root);
        session.refs_dirty = false;
    }
    // Кандидаты-родители: сам файл и (для папки) все .gsg под новым
    // префиксом, промэпленные назад в старые rel для запроса индекса.
    let mut old_parents: Vec<String> = vec![old_rel.to_string()];
    if is_dir {
        let dir_old = format!("{old_rel}/");
        let dir_new = format!("{new_rel}/");
        let mut stack = vec![root.join(&new_rel).to_string_lossy().into_owned()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p.to_string_lossy().into_owned());
                } else if p.extension().is_some_and(|x| x == "gsg") {
                    let nu = p
                        .strip_prefix(root)
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    let ou = format!("{dir_old}{}", &nu[dir_new.len()..]);
                    old_parents.push(ou);
                }
            }
        }
    }
    let mut users: Vec<String> = Vec::new();
    for op in &old_parents {
        users.extend(session.refs.users_of(op).iter().cloned());
    }
    users.sort();
    users.dedup();
    let dir_old = format!("{old_rel}/");
    let dir_new = format!("{new_rel}/");
    for user in users {
        if !user.ends_with(".gsm") {
            continue;
        }
        let path = root.join(&user);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(mut inst) = crate::material_instance::MaterialInstance::from_gsm_str(&text) else {
            continue;
        };
        inst.parent.path = if inst.parent.path == old_rel {
            new_rel.to_string()
        } else if let Some(tail) = inst.parent.path.strip_prefix(&dir_old) {
            format!("{dir_new}{tail}")
        } else {
            continue;
        };
        let Ok(after) = inst.to_gsm_string() else {
            continue;
        };
        if after == text {
            continue;
        }
        if let Err(e) = std::fs::write(&path, &after) {
            log::warn!("ретаргет {user}: {e}");
            continue;
        }
        // Мир: перезагрузка (uid тот же, кэши резолва сбросятся).
        if let Err(e) = world.load_material_instance(&user) {
            log::warn!("ретаргет {user}: {e}");
        }
        log::info!("ретаргет {user}: родитель → {}", inst.parent.path);
    }
}

/// Реакция на дисковое изменение переноса/переименования: свежий реестр
/// (uid-карта), индекс ссылок и кэши панели (листинг, дерево, превью).
fn after_fs_change(world: &mut World, session: &mut EditorSession, old_rel: &str) {
    world.rescan_assets();
    session.refs_dirty = true;
    session.browser.invalidate_asset(old_rel);
    session.browser.tree_dirs.clear();
}

/// Дроп тайла на папку дерева: перенос файла + обновление избранных
/// ассетов, реестра uid и кэшей панели.
fn move_asset(world: &mut World, session: &mut EditorSession, old_rel: &str, dest_dir: &str) {
    match fs_move(&PathBuf::from(ROOT), old_rel, dest_dir) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_asset_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, false);
            after_fs_change(world, session, old_rel);
            log::info!("{old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("перенос: {e}"),
    }
}

/// Переименование файла (попап из контекст-меню тайла).
fn rename_asset(world: &mut World, session: &mut EditorSession, old_rel: &str, new_name: &str) {
    match fs_rename(&PathBuf::from(ROOT), old_rel, new_name) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_asset_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, false);
            after_fs_change(world, session, old_rel);
            log::info!("{old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("переименование: {e}"),
    }
}

/// Переименование папки дерева (inline-редактирование строки).
fn rename_folder(world: &mut World, session: &mut EditorSession, old_rel: &str, new_name: &str) {
    match fs_rename_dir(&PathBuf::from(ROOT), old_rel, new_name) {
        Ok(new_rel) if new_rel == old_rel => {}
        Ok(new_rel) => {
            session
                .browser
                .settings
                .replace_folder_rel(old_rel, &new_rel);
            session.browser.settings.save();
            retarget_open_editors(session, old_rel, &new_rel);
            retarget_instance_parents(world, session, old_rel, &new_rel, true);
            after_fs_change(world, session, old_rel);
            log::info!("папка {old_rel} → {new_rel}");
        }
        Err(e) => log::warn!("переименование папки: {e}"),
    }
}

/// Подтверждённое удаление: файлы/папки с диска, записи из ассет-базы,
/// рескан реестра, чистка кэшей/выделения/избранного панели. Не undoable
/// (как rename/move — история команд у сцены). Мировые библиотеки (меши,
/// текстуры по uid) не трогаем: remove-API нет, объекты продолжат рисовать
/// удалённый меш до перезагрузки сцены (фолбэк — куб/белый), как и при
/// внешнем удалении файла.
fn confirm_delete(world: &mut World, session: &mut EditorSession, targets: Vec<(String, bool)>) {
    let root = PathBuf::from(ROOT);
    let mut done: Vec<(String, bool)> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (rel, is_dir) in &targets {
        let r = if *is_dir {
            fs_delete_folder(&root, rel)
        } else {
            fs_delete_file(&root, rel)
        };
        match r {
            Ok(()) => done.push((rel.clone(), *is_dir)),
            Err(e) => errors.push(e),
        }
    }
    for (rel, is_dir) in &done {
        if !is_dir {
            world.asset_db.remove_rel(rel);
        }
    }
    if !done.is_empty() {
        world.rescan_assets();
        session.refs_dirty = true;
        if session.browser.purge_deleted(&done) {
            session.browser.settings.save();
        }
    }
    if !errors.is_empty() {
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Удаление не удалось: {}", errors.join("; ")),
        );
    }
    if !done.is_empty() {
        session.add_toast(
            crate::toast::Kind::Success,
            format!("Удалено ассетов: {}", done.len()),
        );
    }
}

/// «Новая папка» в `dir` (rel; "" — корень): создание на диске, сразу
/// inline-переименование новой строки дерева.
fn new_folder(session: &mut EditorSession, dir: &str) {
    let rel = new_folder_at(&PathBuf::from(ROOT), dir);
    session.browser.listing = None;
    session.browser.tree_dirs.clear();
    session.browser.expanded.insert(dir.to_string());
    session.browser.editing = Some(rel.clone());
    session.browser.edit_buffer = last_seg(&rel).to_string();
    session.browser.edit_focus_pending = true;
}

/// Груз для перетаскивания тайла ассета в вьюпорт. pub(crate): дроп
/// текстуры забирает не только браузер, но и холст шейдер-графа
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

/// Файлы, перетащенные из проводника ОС (DB2): копия в текущую папку
/// браузера. Виртуальные папки («Встроенные», «Избранное») — по типу
/// ассета, как кнопка «Импорт». Вызывается из EditorUi::build каждый кадр
/// (панель может быть закрыта — очередь копится с window_event).
pub fn drain_os_drops(world: &mut World, session: &mut EditorSession) {
    let paths = std::mem::take(&mut session.browser.os_drops);
    if paths.is_empty() {
        return;
    }
    // Дроп означает конец жеста: снять рамку-подсказку.
    session.browser.os_hover = false;
    let cwd = match session.browser.cwd.as_str() {
        "" | BUILTIN_REL | FAVORITES_REL => None,
        other => Some(other.to_string()),
    };
    let mut imported = 0usize;
    for p in &paths {
        if import_one(world, p, cwd.as_deref()) {
            imported += 1;
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid: у новых ассетов .meta завёл import_copy.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    log::info!("импорт из проводника: {imported}/{} файл(ов)", paths.len());
}

/// Рамка-подсказка, пока над окном висят файлы из проводника (DB2).
pub fn os_drop_overlay(ctx: &egui::Context, browser: &Browser) {
    let screen = ctx.viewport_rect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_os_drop")));
    painter.rect_stroke(screen, 0.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
    let label = match browser.cwd.as_str() {
        "" => "Отпустите для импорта в assets/".to_string(),
        BUILTIN_REL | FAVORITES_REL => "Отпустите для импорта (по типу ассета)".to_string(),
        other => format!("Отпустите для импорта в {ROOT}/{other}"),
    };
    let _ = painter.text(
        screen.center(),
        egui::Align2::CENTER_CENTER,
        label,
        FontId::proportional(18.0),
        ACCENT,
    );
}

/// Дроп груза: над вьюпортом — спавн в точке курсора (луч в землю);
/// над панелью — отмена перетаскивания. Меш спавнит объект, звук —
/// эмиттер (этап 11d). Дроп на строку дерева — перенос файла (DB1).
fn drop_payload(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    pos: Option<Pos2>,
) {
    let drag = egui::DragAndDrop::payload::<DragAsset>(ui.ctx());
    egui::DragAndDrop::clear_payload(ui.ctx());
    let (Some(drag), Some(pos)) = (drag, pos) else {
        return;
    };
    // Дроп на строку дерева — перенос файла (DB1): цель запомнила tree_ui
    // этого же кадра (дерево рисуется раньше сетки).
    if let Some(dest) = session.browser.drop_folder.take() {
        if drag.rel.is_empty() {
            log::info!("встроенные меши процедурные — переносить нечего");
        } else {
            move_asset(world, session, &drag.rel, &dest);
        }
        return;
    }
    // Текстура, отпущенная над холстом шейдер-графа: груз забирает
    // snarl_ui этого же кадра (панель рисуется НИЖЕ браузера в док-блоке
    // и плавающей секции) и ставит ноду ConstantTexture. clear_payload
    // здесь нельзя — груз ещё нужен панели.
    if drag.kind == AssetKind::Texture {
        if let Some(rect) = sg_canvas_surface(session) {
            if rect.contains(pos) {
                return;
            }
        }
    }
    // Кривая, отпущенная над панелью частиц: груз забирает пикер поля
    // кривой этого же кадра (панель рисуется ниже браузера); clear_payload
    // здесь нельзя — как у текстуры над холстом SG. Релиз мимо панели
    // пикер тоже гасит (промах = отмена).
    if drag.kind == AssetKind::Curve {
        if let Some(rect) = crate::particles_panel::panel_surface(session) {
            if rect.contains(pos) {
                return;
            }
        }
        log::info!(
            "кривая «{}» не назначена — бросьте её на поле кривой в панели «Частицы»",
            drag.label
        );
        return;
    }
    let over_viewport = session.browser.panel_top.is_none_or(|top| pos.y < top);
    if !over_viewport {
        return;
    }
    // Мультивыделение: груз из тайла выделения несёт ВСЁ выделение.
    // Спавнится пачкой только то, что спавнится типом гружёного ключа
    // (меши — мешами, звуки — эмиттерами); назначаемые типы (графы,
    // материалы) — по одному гружённому ключу, как раньше.
    let keys = session.browser.spawn_drag_keys(&drag.key);
    let same_kind = |k: &str| k == drag.key.as_str() || kind_of_key(k) == Some(drag.kind);
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = session.browser.win_px;
    let screen = (pos.x * ppp, pos.y * ppp);
    let viewport = (w.max(1.0) as u32, h.max(1.0) as u32);
    match drag.kind {
        AssetKind::Sound => {
            for k in keys.iter().filter(|k| same_kind(k.as_str())) {
                let label = if k.as_str() == drag.key {
                    drag.label.clone()
                } else {
                    last_seg(k).to_string()
                };
                session.spawn_emitter_at(world, screen, viewport, k, &label)
            }
        }
        // Префаб: спавн инстанса в точку дропа (этап 14b).
        AssetKind::Prefab => {
            for k in keys.iter().filter(|k| same_kind(k.as_str())) {
                session.spawn_prefab_at(world, screen, viewport, k);
            }
        }
        // Скелет — данные скиновых мешей, сам по себе не спавнится.
        AssetKind::Skeleton => log::info!(".gesk не спавнится — он подключается мешем"),
        // Клипы анимации (.gean, AN1): вливаются в скин меша с тем же
        // именем скелета при его загрузке — файл должен лежать рядом
        // с источником меша.
        AssetKind::AnimationClip => {
            log::info!(".gean вливается в скин меша — положите его рядом с источником меша")
        }
        // Шейдер-граф (SG5): назначить выделенному объекту (материал).
        AssetKind::ShaderGraph => {
            let Some(instance) = session.selected else {
                log::info!("шейдер-граф назначается выделенному объекту — выделения нет");
                return;
            };
            // Поверхность выбрана в инспекторе (41d) — материал едет ей.
            if let Some(surface) = session.selected_surface {
                match world.load_shader_graph(&drag.key) {
                    Ok(uid) => {
                        session.assign_surface_shader(world, instance, surface, uid);
                        log::info!(
                            "граф «{}» назначен поверхности {surface} инстанса {instance}",
                            drag.label
                        );
                    }
                    Err(e) => log::warn!("шейдер-граф «{}»: {e}", drag.label),
                }
                return;
            }
            match world.load_shader_graph(&drag.key) {
                Ok(uid) => {
                    session.assign_shader(world, instance, uid);
                    log::info!("граф «{}» назначен инстансу {instance}", drag.label);
                }
                Err(e) => log::warn!("шейдер-граф «{}»: {e}", drag.label),
            }
        }
        // Материал-инстанс (SG17b): тот же uid-механизм — extract резолвит
        // цепочку .gsm до корневого графа, мердж оверрайдов едет в страницу.
        AssetKind::MaterialInstance => {
            let Some(instance) = session.selected else {
                log::info!("материал-инстанс назначается выделенному объекту — выделения нет");
                return;
            };
            if let Some(surface) = session.selected_surface {
                match world.load_material_instance(&drag.key) {
                    Ok(uid) => {
                        session.assign_surface_shader(world, instance, surface, uid);
                        log::info!(
                            "материал «{}» назначен поверхности {surface} инстанса {instance}",
                            drag.label
                        );
                    }
                    Err(e) => log::warn!("материал-инстанс «{}»: {e}", drag.label),
                }
                return;
            }
            match world.load_material_instance(&drag.key) {
                Ok(uid) => {
                    session.assign_shader(world, instance, uid);
                    log::info!("материал «{}» назначен инстансу {instance}", drag.label);
                }
                Err(e) => log::warn!("материал-инстанс «{}»: {e}", drag.label),
            }
        }
        // Материал-ассет (43): назначение ссылкой — объект (или выбранная
        // поверхность) полностью рисуется материалом.
        AssetKind::Material => {
            let Some(instance) = session.selected else {
                log::info!("материал назначается выделенному объекту — выделения нет");
                return;
            };
            if let Some(surface) = session.selected_surface {
                match world.load_material_asset(&drag.key) {
                    Ok(uid) => {
                        session.assign_surface_material(world, instance, surface, uid);
                        log::info!(
                            "материал «{}» назначен поверхности {surface} инстанса {instance}",
                            drag.label
                        );
                    }
                    Err(e) => log::warn!("материал «{}»: {e}", drag.label),
                }
                return;
            }
            match world.load_material_asset(&drag.key) {
                Ok(uid) => {
                    session.assign_material(world, instance, uid);
                    log::info!("материал «{}» назначен инстансу {instance}", drag.label);
                }
                Err(e) => log::warn!("материал «{}»: {e}", drag.label),
            }
        }
        // Рукописный шейдер (SG16): тот же uid-механизм; класс обязан совпасть
        // с веткой рендера (surface — непрозрачный, glass — прозрачный),
        // пост/compute назначаются в стеках сцены. Ошибка договора — в
        // модалку отчёта (load_report_ui), не в тихий лог.
        AssetKind::ShaderCode => {
            assign_shader_code_to_selected(world, session, &drag.key, &drag.label);
        }
        // Визуальный скрипт (23b): назначить выделенному объекту или
        // камере (35b).
        AssetKind::BehaviorGraph => {
            if let Some(instance) = session.selected {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        session.assign_behavior(world, instance, Some(uid));
                        log::info!("скрипт «{}» назначен инстансу {instance}", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(ci) = session.selected_camera {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Camera(ci);
                        let before_v = world.get_entity(slot);
                        if let Some(c) = world.cameras.get_mut(ci) {
                            c.behavior_graph = Some(uid);
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен камере", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(li) = session.selected_light {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Light(li);
                        let before_v = world.get_entity(slot);
                        if let Some(l) = world.lights.get_mut(li) {
                            l.behavior_graph = Some(uid);
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен огню", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else if let Some(gi) = session.selected_group {
                match world.load_behavior_graph(&drag.key) {
                    Ok(uid) => {
                        let slot = crate::world::EntitySlot::Group(gi);
                        let before_v = world.get_entity(slot);
                        if let Some(g) = world.groups.get_mut(gi) {
                            g.behavior_graph = Some(uid);
                        }
                        world.touch();
                        if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                            session.push_entity_edit(world, slot, b, a);
                        }
                        log::info!("скрипт «{}» назначен пустышке", drag.label);
                    }
                    Err(e) => log::warn!("визуальный скрипт «{}»: {e}", drag.label),
                }
            } else {
                log::info!("скрипт назначается выделенной сущности — выделения нет");
            }
        }
        // Функция (SG19): на объект не назначается — она подключается нодой
        // «Вызов функции» в редакторе графа.
        AssetKind::ShaderFunction => {
            log::info!(
                "функция «{}» подключается нодой «Вызов функции» в редакторе графа",
                drag.label
            );
        }
        // Текстура на выделенную декаль (50c): слот её .gdm (свободный:
        // albedo → normal → mr), без материала — новый .gdm в assets/decals/.
        // Без выделенной декали — прежний спавн меша с текстурой.
        AssetKind::Texture => {
            // Назначение декали — по гружённому ключу, как раньше.
            if let Some(di) = session.selected_decal {
                if world.decals.get(di).is_some() {
                    assign_texture_to_decal(world, session, di, &drag.key);
                    return;
                }
            }
            // Мимо декали — спавн мешей с текстурой: всё выделение.
            for k in keys.iter().filter(|k| {
                k.as_str() == drag.key
                    || matches!(
                        kind_of_key(k),
                        Some(AssetKind::Mesh) | Some(AssetKind::Texture)
                    )
            }) {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
        // Материал декали (50b): назначить выделенной декали — ссылка +
        // резолв в слои пулов; undo — обычная entity-правка DecalNode.
        AssetKind::DecalMaterial => {
            let Some(di) = session.selected_decal else {
                log::info!(
                    "материал декали «{}» назначается выделенной декали — декаль не выделена",
                    drag.label
                );
                return;
            };
            if world.decals.get(di).is_none() {
                return;
            }
            let gesref = crate::scene::GesRef {
                uid: world.assets.uid_of(&drag.key).unwrap_or(0),
                path: drag.key.clone(),
            };
            let slot = crate::world::EntitySlot::Decal(di);
            let before_v = world.get_entity(slot);
            let mut after = world.decals[di].clone();
            after.material = Some(gesref.clone());
            if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
                log::warn!("материал декали «{}»: {e}", drag.label);
            }
            world.decals[di] = after;
            world.touch();
            if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
                session.push_entity_edit(world, slot, b, a);
            }
            log::info!("материал «{}» назначен декали", drag.label);
        }
        // NLA-композиция (.genla): во вьюпорт не спавнится — назначается
        // аниматору объекта через окно «НЛА» / панель «Анимация».
        AssetKind::NlaComposition => {
            log::info!(
                "NLA-композиция «{}» назначается аниматору объекта — в окне «НЛА» или панели «Анимация»",
                drag.label
            );
        }
        // Спавнящееся по умолчанию (меш, в т.ч. встроенные примитивы):
        // пачка выделения спавнится пачкой в точку дропа.
        _ => {
            for k in keys.iter().filter(|k| {
                k.as_str() == drag.key
                    || matches!(
                        kind_of_key(k),
                        Some(AssetKind::Mesh) | Some(AssetKind::Texture)
                    )
            }) {
                session.spawn_mesh_at(world, screen, viewport, k);
            }
        }
    }
}

/// Новый .gdm для текстуры, дропнутой на декаль без материала (50c):
/// assets/decals/<stem текстуры>.gdm, альбедо-слот заполнен. rel ассета.
fn create_decal_material_asset(texture_rel: &str) -> Result<String, String> {
    let stem = std::path::Path::new(texture_rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("decal")
        .to_string();
    std::fs::create_dir_all(std::path::Path::new(ROOT).join("decals"))
        .map_err(|e| format!("assets/decals: {e}"))?;
    let mut rel = format!("decals/{stem}.gdm");
    let mut i = 1;
    while std::path::Path::new(ROOT).join(&rel).exists() {
        rel = format!("decals/{stem}_{i}.gdm");
        i += 1;
    }
    let mut mat = crate::graphon_material::DecalMaterial::new(&stem);
    mat.albedo = Some(crate::scene::GesRef {
        uid: 0,
        path: texture_rel.to_string(),
    });
    let text = mat
        .to_gdm_string()
        .map_err(|e| format!("{rel}: согласование: {e}"))?;
    std::fs::write(std::path::Path::new(ROOT).join(&rel), text)
        .map_err(|e| format!("{rel}: запись: {e}"))?;
    log::info!("материал декали создан: {rel}");
    Ok(rel)
}

/// Текстура, дропнутая на декаль (50c): свободный слот .gdm ассета
/// (правка на диске, как у .gmat — 43), декали без материала — новый ассет.
/// Undo — entity-правка декали (ссылка+снапшот).
fn assign_texture_to_decal(
    world: &mut World,
    session: &mut EditorSession,
    di: usize,
    tex_key: &str,
) {
    let tex_rel = crate::world::graph_rel_key(tex_key);
    let mat_rel = match world.decals[di].material.clone() {
        Some(g) => g.path,
        None => match create_decal_material_asset(&tex_rel) {
            Ok(rel) => rel,
            Err(e) => {
                log::warn!("{e}");
                return;
            }
        },
    };
    let path = std::path::Path::new(ROOT).join(&mat_rel);
    let Ok(text) = std::fs::read_to_string(&path) else {
        log::warn!("материал декали «{mat_rel}»: не читается");
        return;
    };
    let Ok(mut mat) = crate::graphon_material::DecalMaterial::from_gdm_str(&text) else {
        log::warn!("материал декали «{mat_rel}»: не разбирается");
        return;
    };
    let gdm_slot = if mat.albedo.is_none() {
        "albedo"
    } else if mat.normal.is_none() {
        "normal"
    } else if mat.mr.is_none() {
        "mr"
    } else {
        log::info!("материал «{mat_rel}»: все слоты заняты — назначьте вручную");
        return;
    };
    let tex_ref = crate::scene::GesRef {
        uid: 0,
        path: tex_rel.clone(),
    };
    match gdm_slot {
        "albedo" => mat.albedo = Some(tex_ref),
        "normal" => mat.normal = Some(tex_ref),
        _ => mat.mr = Some(tex_ref),
    }
    let Ok(text) = mat.to_gdm_string() else {
        log::warn!("материал декали «{mat_rel}»: не согласуется");
        return;
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("материал декали «{mat_rel}»: запись: {e}");
        return;
    }
    // Перезагрузка ассета (лоадер перечитывает файл) и резолв в снапшот.
    let gesref = crate::scene::GesRef {
        uid: world.assets.uid_of(&mat_rel).unwrap_or(0),
        path: mat_rel.clone(),
    };
    let slot = crate::world::EntitySlot::Decal(di);
    let before_v = world.get_entity(slot);
    let mut after = world.decals[di].clone();
    after.material = Some(gesref.clone());
    if let Err(e) = world.load_decal_material(&mat_rel) {
        log::warn!("материал декали «{mat_rel}»: {e}");
        return;
    }
    if let Err(e) = world.resolve_decal_material(&mut after.snapshot, &gesref) {
        log::warn!("материал декали «{mat_rel}»: {e}");
        return;
    }
    world.decals[di] = after;
    world.touch();
    if let (Some(b), Some(a)) = (before_v, world.get_entity(slot)) {
        session.push_entity_edit(world, slot, b, a);
    }
    log::info!("текстура «{tex_rel}» → слот {gdm_slot} материала «{mat_rel}»");
}

/// Миниатюра PNG (ленивый decode + GPU-текстура, оба кэшируются по rel).
fn texture_thumb(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    rel: &str,
) -> Option<egui::TextureHandle> {
    if let Some(handle) = session.browser.thumbs.get(rel) {
        return Some(handle.clone());
    }
    let image = match session.browser.thumb_images.get(rel) {
        Some(cached) => cached.clone(),
        None => {
            // Превью из runtime-.gtex (как видит движок), не из source.
            let decoded = crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}"))
                .ok()
                .map(|(rgba, w, h, _)| {
                    let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 128);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &bytes)
                });
            session
                .browser
                .thumb_images
                .insert(rel.to_string(), decoded.clone());
            decoded
        }
    }?;
    let handle =
        ui.ctx()
            .load_texture(format!("thumb:{rel}"), image, egui::TextureOptions::NEAREST);
    session
        .browser
        .thumbs
        .insert(rel.to_string(), handle.clone());
    Some(handle)
}

/// Двойной клик по PNG: слой в материал выделенному. Неимпортированную
/// текстуру импортируем в библиотеку на месте.
fn assign_texture_to_selected(world: &mut World, session: &mut EditorSession, rel: &str) {
    let name = format!("{ROOT}/{rel}");
    let layer = match world.textures.id_of(&name) {
        Some(layer) => layer,
        None => {
            let (rgba, w, h, mips) = match crate::texture_import::load_texture_for_library(&name) {
                Ok(data) => data,
                Err(e) => {
                    log::warn!("текстура {rel}: {e}");
                    return;
                }
            };
            Arc::make_mut(&mut world.textures).push_mips(name, &rgba, w, h, &mips);
            world.touch();
            log::info!("текстура {rel} добавлена в библиотеку");
            (world.textures.len() - 1) as u32
        }
    };
    session.assign_texture(world, layer);
}

/// Тайлы процедурных мешей (виртуальная папка «Встроенные»).
/// Тайлы текущего листинга: «Встроенные» (процедурные меши) либо записи
/// папки/поиска. Раскладку (сетка/колонка) выбирает вызывающий.
fn listing_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    entries: &[AssetEntry],
    search_active: bool,
    cwd: &str,
) {
    if !search_active && cwd == BUILTIN_REL {
        builtin_tiles(ui, world, session, previews);
    } else {
        for e in entries {
            entry_tiles(ui, world, session, previews, e);
        }
    }
}

fn builtin_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    for (name, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")]
    {
        mesh_tile(ui, world, session, previews, name, label, "", (0, None));
    }
}

/// Копия файла ассета в соответствующий подкаталог assets/ с загрузкой в
/// библиотеки мира (меш — все меши файла, текстура — слой, сцена — файл).
/// Файловый диалог; публичная — кнопка есть и в футере «Иерархии».
pub fn import_dialog(world: &mut World, session: &mut EditorSession) {
    let Some(files) = rfd::FileDialog::new()
        .add_filter(
            "Ассеты (glTF, blend, GEM, PNG, JPG, TGA, GES, WAV)",
            &[
                "gltf", "glb", "blend", "gem", "gesk", "gskel", "gean", "png", "jpg", "jpeg",
                "tga", "exr", "hdr", "ges", "gesp", "wav", "ogg", "mp3", "flac", "gsg", "geb",
                "wgsl",
            ],
        )
        .set_title("Импорт ассетов")
        .pick_files()
    else {
        return;
    };
    let mut last_kind = None;
    let mut imported = 0usize;
    for f in &files {
        if import_one(world, f, None) {
            imported += 1;
            last_kind = classify(&f.file_name().unwrap_or_default().to_string_lossy());
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid свежий: у новых ассетов уже есть .meta (их заводит
        // import_one), скан подхватывает их в карту.
        world.rescan_assets();
        // Индекс ссылок устарел: сцены могли получить новые ассеты.
        session.refs_dirty = true;
    }
    if let Some(kind) = last_kind {
        // Импорт переоткрывает папку назначения — новый ассет сразу виден.
        session.browser.navigate(subdir_of(kind));
    }
    log::info!("импорт завершён: {imported} файл(ов)");
    let chosen = files.len();
    if chosen == imported && imported > 0 {
        session.add_toast(
            crate::toast::Kind::Success,
            format!("Импортировано файлов: {imported}"),
        );
    } else if imported == 0 {
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Импорт не удался: выбранных файлов {chosen}"),
        );
    } else {
        session.add_toast(
            crate::toast::Kind::Warn,
            format!("Импортировано {imported} из {chosen}"),
        );
    }
}

/// Копия файла ассета в `root`/папку назначения + sidecar .meta с uid
/// (14a). `dest_dir` — None: подкаталог по типу ассета (кнопка «Импорт»),
/// Some(rel): указанная папка (дроп из проводника). Возвращает (путь,
/// rel, тип); None — тип не распознан или копирование не удалось.
fn import_copy(
    root: &Path,
    src: &Path,
    dest_dir: Option<&str>,
) -> Option<(PathBuf, String, AssetKind)> {
    let raw_name = src.file_name().map(|n| n.to_string_lossy().into_owned())?;
    let kind = classify(&raw_name)?;
    // «#» ломает разбор ссылки «file:путь#имя» — заменяем при копировании.
    let file_name = raw_name.replace('#', "_");
    let dir_rel = dest_dir.unwrap_or(subdir_of(kind));
    let dest_dir_abs = root.join(dir_rel);
    std::fs::create_dir_all(&dest_dir_abs).ok(); // папки может не быть на диске
    let dest = unique_dest(&dest_dir_abs, &file_name);
    if let Err(e) = std::fs::copy(src, &dest) {
        log::warn!("импорт {raw_name}: копирование не удалось: {e}");
        return None;
    }
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or(file_name);
    let rel = if dir_rel.is_empty() {
        name.clone()
    } else {
        format!("{dir_rel}/{name}")
    };
    // Стабильный uid ассета (этап 14a): sidecar .meta рядом с файлом —
    // источник истины для ссылок «uid + путь» в сценах .ges.
    if let Some(meta_kind) = crate::asset_ids::meta_kind_of(&name) {
        if crate::asset_ids::ensure_uid(&dest, meta_kind).is_none() {
            log::warn!("импорт {rel}: .meta не записан — ассет без uid (ссылки по пути)");
        }
    }
    Some((dest, rel, kind))
}

/// Импорт одного файла: false — файл пропущен (причина в логе).
/// `dest_dir` — целевая папка (rel от корня; дроп из проводника — текущая
/// папка браузера), None — по типу ассета, как у кнопки «Импорт».
fn import_one(world: &mut World, src: &Path, dest_dir: Option<&str>) -> bool {
    let Some((dest, rel, kind)) = import_copy(&PathBuf::from(ROOT), src, dest_dir) else {
        return false;
    };

    match kind {
        // Шейдер-граф (SG5): компиляция ленивая, при назначении материалу.
        AssetKind::ShaderGraph => {}
        // Материал-инстанс (SG17b): данные без загрузки — при назначении.
        AssetKind::MaterialInstance => {}
        // Материал-ассет (43): данные без загрузки — при назначении.
        AssetKind::Material => {}
        // Материал декали (50b): данные без загрузки — при назначении.
        AssetKind::DecalMaterial => {}
        // Исходник шейдера (SG14b): данные без загрузки — «Импорт как граф».
        AssetKind::ShaderCode => {}
        // Функция (SG19): данные без загрузки — загрузит потребитель.
        AssetKind::ShaderFunction => {}
        // Визуальный скрипт (23b): компиляция ленивая, в start_play.
        AssetKind::BehaviorGraph => {}
        // Кривая/градиент (.gecv): данные без загрузки — пикер частиц
        // догружает лениво (load_curve_asset).
        AssetKind::Curve => {}
        // Карта ввода (.geim): данные без загрузки — менеджер ввода
        // догружает лениво (InputBindings::sync).
        AssetKind::InputMap => {}
        // Навмеш (.genav): данные без загрузки — декодится при открытии
        // сцены (world/load.rs) и в окне «Навмеш».
        AssetKind::NavMesh => {}
        // NLA-композиция (.genla): данные без загрузки — окно «НЛА»
        // догружает ассет при открытии (черновик с диска).
        AssetKind::NlaComposition => {}
        AssetKind::Mesh => {
            // Нативный .gem (этап 16c): читается напрямую, один меш на файл.
            if is_gem(&dest) {
                match crate::gem_convert::load_gem_full(&dest) {
                    Ok(lm) => {
                        Arc::make_mut(&mut world.meshes).push_full(format!("file:{rel}"), lm);
                    }
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
                return true;
            }
            // .blend сперва конвертируется в GLB (Blender, кэш по mtime) —
            // он нужен для списка имён; сами меши грузит ЕДИНЫЙ диспетчер
            // (этап 18a): runtime-.gem, скины, настройки импорта — как при
            // загрузке сцены.
            let mesh_src = if is_blend(&dest) {
                match crate::blend::ensure_glb(&dest) {
                    Ok(glb) => glb,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
            } else {
                dest.clone()
            };
            let names = read_visual_mesh_names(&mesh_src);
            if names.is_empty() {
                log::warn!("импорт {rel}: мешей нет или файл не читается");
                return false;
            }
            let meshes = Arc::make_mut(&mut world.meshes);
            for n in &names {
                let key = format!("file:{rel}#{n}");
                match crate::world::load_file_mesh_full(&key) {
                    // Группа LOD (49b): диспетчер возвращает base-имя — пуш
                    // один раз, ссылки с суффиксами регистрируются алиасами.
                    Ok((name, lm)) => {
                        if meshes.id_of(&name).is_none() {
                            meshes.push_full(name.clone(), lm);
                        }
                        if name != key {
                            if let Some(id) = meshes.id_of(&name) {
                                meshes.add_alias(key, id);
                            }
                        }
                    }
                    Err(e) => log::warn!("импорт {rel}#{n}: {e}"),
                }
            }
        }
        // Скелет + клипы (.gesk, этап 16c): файл на диске и .meta; в
        // библиотеки не грузится — читается вместе со скиновым .gem.
        AssetKind::Skeleton => {}
        // Клипы анимации (.gean, AN1): файл на диске и .meta; в скины
        // вливается при загрузке меша (merge по имени скелета).
        AssetKind::AnimationClip => {}
        AssetKind::Texture => {
            // Импорт текстур (по образцу Unigine): .gtex собирается сразу
            // (пресет постфикса фиксируется в .meta), слой — в библиотеку.
            match crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}")) {
                Ok((rgba, w, h, mips)) => {
                    Arc::make_mut(&mut world.textures).push_mips(
                        format!("{ROOT}/{rel}"),
                        &rgba,
                        w,
                        h,
                        &mips,
                    );
                }
                Err(e) => {
                    log::warn!("импорт {rel}: {e}");
                    return false;
                }
            }
        }
        // Сцена и префаб — только файл на диске (двойной клик грузит сцену;
        // спавн префабов — этап 14b).
        AssetKind::Scene | AssetKind::Prefab => {}
        // Звук (этап 11d/37a): декод в библиотеку мира (ключ = путь, как
        // у текстур); битый файл — остаётся на диске, в библиотеку не идёт.
        AssetKind::Sound => match graphon_audio::buffer::load_audio(&dest) {
            Ok(asset) => {
                log::info!(
                    "звук «{rel}»: {:.2} сек, {} кан.",
                    asset.duration_secs(),
                    asset.channels
                );
                Arc::make_mut(&mut world.audio_buffers).push(
                    format!("{ROOT}/{rel}"),
                    asset.samples,
                    asset.freq,
                    asset.channels,
                );
            }
            Err(e) => {
                log::warn!("импорт {rel}: {e}");
                return false;
            }
        },
        AssetKind::Folder => unreachable!("classify не возвращает Folder для файлов"),
    }
    world.touch();
    log::info!("импорт: {rel}");
    true
}

/// Каркас тайла: фон, иконка, выделение, подпись, тултип. Возвращает
/// response — клики/двойные клики/драг на усмотрение вызывающего.
/// Ячейка ассета по текущему [`ViewMode`] (общий вход для всех типов
/// ассетов): иконные режимы рисуют `paint` в квадрат с подписью снизу,
/// компактные — глиф типа и текст. Возвращает response для действий типа
/// (двойной клик/драг/контекст-меню остаются в вызывающем коде).
fn tile_frame(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    meta: (u64, Option<std::time::SystemTime>),
    key: &str,
    label: &str,
    tooltip: String,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    match session.browser.view {
        // Все три иконных режима — сетка квадратов с подписью ПОД иконкой
        // (как в проводнике); различие только в размере ячейки.
        ViewMode::LargeIcons | ViewMode::Icons | ViewMode::SmallIcons => {
            tile_grid(ui, session, key, label, tooltip, paint)
        }
        ViewMode::List => {
            tile_compact(ui, session, kind, key, label, tooltip, ui.available_width())
        }
        ViewMode::Tiles => tile_tiles(ui, session, kind, key, label, tooltip),
        ViewMode::Details => tile_details(ui, session, kind, meta, key, label, tooltip),
    }
}

/// Подложка компактной строки/ячейки: фон по hover/выделению, штрих у
/// выделенной. Возвращает (response, прямоугольник контента); выбор
/// (session.browser.selected) делает вызывающий код.
fn row_base(
    ui: &mut egui::Ui,
    session: &EditorSession,
    key: &str,
    size: Vec2,
) -> (egui::Response, Rect) {
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let bg = if selected {
        ACCENT.gamma_multiply(0.22)
    } else if resp.hovered() {
        TILE_BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3.0, bg);
    if selected {
        ui.painter()
            .rect_stroke(rect, 3.0, Stroke::new(1.2, ACCENT), StrokeKind::Inside);
    }
    (resp, rect)
}

/// Иконные режимы (крупные/обычные/мелкие): сетка квадратных ячеек
/// «иконка + подпись снизу». Ячейка — ОДНО allocation на всю площадь
/// (иконка + подпись): дочерний scope (ui.vertical) в wrapped-ряду не проходит
/// wrap-проверку egui (scope_dyn резервирует место без next_space), и сетка
/// уезжает в одну бесконечную ленту. Подпись рисуем в new_child, прижатом к
/// нижней полосе ячейки (new_child место у ряда не отъедает), ответ строим
/// через ui.interact поверх квадрата иконки — поведение тайла как раньше.
fn tile_grid(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    tooltip: String,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    let (tile, tile_w) = match session.browser.view {
        ViewMode::LargeIcons => (vec2(124.0, 124.0), 128.0),
        // Мелкие: иконка 52, подпись пошире (96) — имя читается.
        ViewMode::SmallIcons => (vec2(52.0, 52.0), 96.0),
        _ => (TILE, TILE_W),
    };
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    // Ячейка во всю ширину подписи; иконка — центрированный квадрат в верхней
    // части (у мелких подпись шире иконки: без центрирования значок
    // прижимается к левому краю).
    let (cell, _) = ui.allocate_exact_size(vec2(tile_w, tile.x + LABEL_H + 2.0), Sense::hover());
    let square =
        Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + tile.x * 0.5), tile);
    let r = ui.interact(
        square,
        ui.id().with(("cb_tile", key)),
        Sense::click_and_drag(),
    );
    let bg = if r.hovered() { TILE_BG_HOVER } else { TILE_BG };
    ui.painter().rect_filled(square, 4.0, bg);
    paint(ui.painter(), square);
    if selected {
        ui.painter()
            .rect_stroke(square, 4.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    }
    if r.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    // Подпись под иконкой: обрезка длинных имён (Label::truncate) и центровка,
    // как раньше — только теперь в своём Ui поверх нижней полосы ячейки.
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                Pos2::new(cell.left(), square.bottom() + 2.0),
                cell.right_bottom(),
            ))
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    label_ui.add_sized(
        [tile_w, LABEL_H],
        egui::Label::new(egui::RichText::new(label).small())
            .truncate()
            .halign(egui::Align::Center),
    );
    r.on_hover_text(tooltip)
}

/// Мелкие значки / список: иконка типа + имя в одну строку; `width` —
/// ширина ячейки (фикс. у мелких значков с переносом, вся строка у списка).
fn tile_compact(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    key: &str,
    label: &str,
    tooltip: String,
    width: f32,
) -> egui::Response {
    let (resp, rect) = row_base(ui, session, key, vec2(width, ROW_H));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 12.0, rect.center().y),
            vec2(16.0, 16.0),
        ),
        kind,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 24.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        if resp.hovered() || resp.clicked() {
            Color32::WHITE
        } else {
            TEXT
        },
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Плитка: средняя иконка слева, имя и тип справа.
fn tile_tiles(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    key: &str,
    label: &str,
    tooltip: String,
) -> egui::Response {
    let (resp, rect) = row_base(ui, session, key, vec2(TILES_W, 44.0));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 26.0, rect.center().y),
            vec2(34.0, 34.0),
        ),
        kind,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.center().y - 7.0),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        TEXT,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        kind_name(kind),
        FontId::proportional(10.5),
        GHOST,
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Таблица: строка с колонками имя / тип / размер / изменён (шапка —
/// [`details_header`], ширины — те же константы).
fn tile_details(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    meta: (u64, Option<std::time::SystemTime>),
    key: &str,
    label: &str,
    tooltip: String,
) -> egui::Response {
    let width = (ui.available_width() - 2.0).max(240.0);
    let (resp, rect) = row_base(ui, session, key, vec2(width, ROW_H));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 12.0, rect.center().y),
            vec2(16.0, 16.0),
        ),
        kind,
    );
    // Тексты — свои дочерние Ui поверх уже выделенной строки (обрезка
    // длинных имён через Label::truncate).
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.add_space(24.0);
    let name_w = (width - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
    row.add_sized(
        [name_w, ROW_H],
        egui::Label::new(egui::RichText::new(label).size(12.5)).truncate(),
    );
    row.add_sized(
        [COL_KIND, ROW_H],
        egui::Label::new(egui::RichText::new(kind_name(kind)).small().color(TEXT)),
    );
    let (size, mtime) = meta;
    let size_text = if kind == AssetKind::Folder {
        String::new()
    } else {
        size_string(size)
    };
    row.add_sized(
        [COL_SIZE, ROW_H],
        egui::Label::new(egui::RichText::new(size_text).small().color(TEXT)),
    );
    row.add_sized(
        [COL_MTIME, ROW_H],
        egui::Label::new(egui::RichText::new(mtime_text(mtime)).small().color(TEXT)),
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Шапка таблицы (рисуется один раз перед строками, ширины колонок —
/// те же, что в [`tile_details`]).
fn details_header(ui: &mut egui::Ui) {
    let width = (ui.available_width() - 2.0).max(240.0);
    let name_w = (width - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let head = |ui: &mut egui::Ui, w: f32, text: &str| {
            ui.add_sized(
                [w, 18.0],
                egui::Label::new(egui::RichText::new(text).small().strong().color(GHOST)),
            );
        };
        head(ui, name_w, "Имя");
        head(ui, COL_KIND, "Тип");
        head(ui, COL_SIZE, "Размер");
        head(ui, COL_MTIME, "Изменён");
    });
    ui.separator();
}

/// Время изменения в локальной зоне («ГГГГ-ММ-ДД ЧЧ:ММ»); не читалось — «—».
fn mtime_text(modified: Option<std::time::SystemTime>) -> String {
    modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| format_unix_local(d.as_secs()))
        .unwrap_or_else(|| "—".to_string())
}

/// Секунды эпохи → «ГГГГ-ММ-ДД ЧЧ:ММ» локального времени. Windows —
/// смещение зоны через GetTimeZoneInformation (с поправой DST), прочие —
/// UTC (shortcut: только Windows-редактор, для иных ОС — chrono/tz).
fn format_unix_local(secs: u64) -> String {
    let offset = local_offset_secs(secs);
    let secs = (secs as i64 + offset).max(0) as u64;
    let (y, m, d, h, mi) = civil_parts(secs);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}")
}

/// Активное смещение локальной зоны в секундах (UTC = локальное + смещение
/// со знаком минус). Не-Windows — 0.
#[cfg(windows)]
fn local_offset_secs(_secs: u64) -> i64 {
    // GetTimeZoneInformation → 0 unknown / 1 standard / 2 daylight
    // (констант TIME_ZONE_ID_* в windows-sys 0.59 нет).
    use windows_sys::Win32::System::Time::GetTimeZoneInformation;
    unsafe {
        let mut tzi: windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION = std::mem::zeroed();
        let extra = match GetTimeZoneInformation(&mut tzi) {
            2 => tzi.DaylightBias,
            1 => tzi.StandardBias,
            _ => 0,
        };
        -((tzi.Bias as i64 + extra as i64) * 60)
    }
}

#[cfg(not(windows))]
fn local_offset_secs(_secs: u64) -> i64 {
    0
}

/// Секунды эпохи → (год, месяц, день, час, минута) — UTC; алгоритм
/// civil-from-days (H. Hinnant).
fn civil_parts(secs: u64) -> (i64, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32)
}

// ─── Иконки (рисование — без зависимости от глифов шрифта) ─────────────

fn paint_triangle(p: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let pts: Vec<egui::Pos2> = if open {
        vec![
            egui::pos2(c.x - 4.0, c.y - 2.5),
            egui::pos2(c.x + 4.0, c.y - 2.5),
            egui::pos2(c.x, c.y + 3.5),
        ]
    } else {
        vec![
            egui::pos2(c.x - 2.5, c.y - 4.0),
            egui::pos2(c.x + 3.5, c.y),
            egui::pos2(c.x - 2.5, c.y + 4.0),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, GHOST, Stroke::NONE));
}

/// Маленькая папка для строки дерева (рисуется в позиции курсора, курсор
/// двигает вызывающий через add_space).
fn paint_folder_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let tab = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top()),
        egui::pos2(rect.left() + 6.0, rect.top() + 4.0),
    );
    let body = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top() + 3.0),
        egui::pos2(rect.right(), rect.bottom()),
    );
    p.rect_filled(tab, 1.0, FOLDER_COLOR);
    p.rect_filled(body, 1.0, FOLDER_COLOR);
}

/// Большая папка — тайл сетки.
fn paint_folder_big(p: &egui::Painter, rect: Rect) {
    let body = Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.top() + 28.0),
        egui::pos2(rect.right() - 12.0, rect.bottom() - 24.0),
    );
    let tab = Rect::from_min_max(
        egui::pos2(body.left(), body.top() - 7.0),
        egui::pos2(body.left() + 26.0, body.top()),
    );
    p.rect_filled(tab, 2.0, FOLDER_COLOR);
    p.rect_filled(body, 2.0, FOLDER_COLOR);
}

/// Документ сцены — тайл сетки.
fn paint_scene_big(p: &egui::Painter, rect: Rect) {
    let sheet = Rect::from_min_max(
        egui::pos2(rect.left() + 24.0, rect.top() + 14.0),
        egui::pos2(rect.right() - 24.0, rect.bottom() - 18.0),
    );
    p.rect_filled(sheet, 2.0, Color32::from_rgb(0xe8, 0xe8, 0xe4));
    for i in 0..4 {
        let y = sheet.top() + 10.0 + i as f32 * 9.0;
        let line = Rect::from_min_max(
            egui::pos2(sheet.left() + 6.0, y),
            egui::pos2(sheet.right() - 6.0 - (i % 2) as f32 * 10.0, y + 2.5),
        );
        p.rect_filled(line, 1.0, SCENE_COLOR);
    }
}

/// Заглушка меша (до появления 3D-превью, этап 9c).
fn paint_mesh_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(
        rect.shrink(16.0),
        3.0,
        Stroke::new(1.5, GHOST),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Меш",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Заглушка текстуры (миниатюра не декодировалась).
fn paint_tex_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(
        rect.shrink(16.0),
        3.0,
        Stroke::new(1.5, GHOST),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "PNG",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Мелкий глиф типа ассета для компактных режимов (мелкие значки, список,
/// плитка, таблица): простые формы 16×16, читаются и в 34×34 плитки.
fn paint_kind_small(p: &egui::Painter, rect: Rect, kind: AssetKind) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let k = s / 16.0; // масштаб глифа (16-пиксельный базис)
    let stroke = Stroke::new(1.2 * k.max(0.8), GHOST);
    match kind {
        AssetKind::Folder => {
            let body = Rect::from_min_max(
                egui::pos2(rect.left(), c.y - 4.0 * k),
                egui::pos2(rect.right(), rect.bottom()),
            );
            let tab = Rect::from_min_max(
                egui::pos2(rect.left(), c.y - 7.0 * k),
                egui::pos2(rect.left() + 7.0 * k, c.y - 4.0 * k),
            );
            p.rect_filled(tab, 1.0, FOLDER_COLOR);
            p.rect_filled(body, 1.0, FOLDER_COLOR);
        }
        AssetKind::Mesh => {
            // Куб в изометрии, как paint_cube_icon дерева.
            let (l, t, r, b) = (
                rect.left(),
                rect.top() + 2.0 * k,
                rect.right(),
                rect.bottom() - 1.0 * k,
            );
            let mx = c.x;
            let top = egui::pos2(mx, t);
            let lft = egui::pos2(l, t + 4.0 * k);
            let rgt = egui::pos2(r, t + 4.0 * k);
            let mid = egui::pos2(mx, t + 8.0 * k);
            let bl = egui::pos2(l, b);
            let br = egui::pos2(r, b);
            let bot = egui::pos2(mx, b - 3.0 * k);
            let face = |pts: Vec<egui::Pos2>, color: Color32| {
                p.add(egui::Shape::convex_polygon(pts, color, stroke));
            };
            face(vec![top, rgt, mid], FOLDER_COLOR);
            face(vec![top, lft, mid], FOLDER_COLOR.gamma_multiply(0.7));
            face(vec![mid, rgt, br], FOLDER_COLOR.gamma_multiply(0.55));
            face(vec![mid, bl, br], FOLDER_COLOR.gamma_multiply(0.4));
            face(vec![mid, lft, bot], FOLDER_COLOR.gamma_multiply(0.3));
            face(vec![mid, bot, br], FOLDER_COLOR.gamma_multiply(0.2));
        }
        AssetKind::Texture => {
            // Рамка с «горами и солнцем».
            p.rect_stroke(rect, 1.0, stroke, StrokeKind::Inside);
            p.circle_filled(
                egui::pos2(c.x - 3.0 * k, c.y - 3.0 * k),
                2.0 * k,
                SCENE_COLOR,
            );
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(rect.left() + 2.0 * k, rect.bottom() - 2.0 * k),
                    egui::pos2(c.x, c.y + 1.0 * k),
                    egui::pos2(c.x + 3.0 * k, rect.bottom() - 2.0 * k),
                ],
                GHOST,
                Stroke::NONE,
            ));
            p.add(egui::Shape::convex_polygon(
                vec![
                    egui::pos2(c.x + 1.0 * k, rect.bottom() - 2.0 * k),
                    egui::pos2(c.x + 5.0 * k, c.y - 2.0 * k),
                    egui::pos2(rect.right() - 2.0 * k, rect.bottom() - 2.0 * k),
                ],
                GHOST.gamma_multiply(0.7),
                Stroke::NONE,
            ));
        }
        AssetKind::Scene | AssetKind::Prefab => {
            // Лист с строками.
            let sheet = Rect::from_min_max(
                egui::pos2(c.x - 5.0 * k, rect.top() + 1.0 * k),
                egui::pos2(c.x + 5.0 * k, rect.bottom() - 1.0 * k),
            );
            p.rect_filled(sheet, 1.0, Color32::from_rgb(0xe8, 0xe8, 0xe4));
            for i in 0..3 {
                let y = sheet.top() + 3.0 * k + i as f32 * 3.0 * k;
                p.line_segment(
                    [
                        egui::pos2(sheet.left() + 1.5 * k, y),
                        egui::pos2(sheet.right() - 1.5 * k, y),
                    ],
                    Stroke::new(k.max(0.7), Color32::from_rgb(0x55, 0x58, 0x60)),
                );
            }
            if kind == AssetKind::Prefab {
                p.rect_stroke(
                    sheet,
                    1.0,
                    Stroke::new(1.0, SCENE_COLOR),
                    StrokeKind::Outside,
                );
            }
        }
        AssetKind::Sound | AssetKind::Skeleton => {
            let note = Color32::from_rgb(0xc8, 0x9b, 0x3c);
            p.circle_filled(egui::pos2(c.x - 2.0 * k, c.y + 4.0 * k), 2.5 * k, note);
            p.line_segment(
                [
                    egui::pos2(c.x + 0.5 * k, c.y + 3.0 * k),
                    egui::pos2(c.x + 0.5 * k, c.y - 5.0 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), note),
            );
            p.line_segment(
                [
                    egui::pos2(c.x + 0.5 * k, c.y - 5.0 * k),
                    egui::pos2(c.x + 5.0 * k, c.y - 2.5 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), note),
            );
        }
        AssetKind::AnimationClip => {
            let tint = Color32::from_rgb(0x7f, 0xae, 0xd7);
            p.line_segment(
                [
                    egui::pos2(c.x - 6.0 * k, c.y + 3.0 * k),
                    egui::pos2(c.x + 6.0 * k, c.y - 3.0 * k),
                ],
                Stroke::new(1.4 * k.max(0.8), tint),
            );
            for (f, dy) in [(0.15, 2.5), (0.5, 0.0), (0.85, -2.5)] {
                let x = c.x + (f - 0.5) * 12.0 * k;
                let y = c.y + dy * k;
                let r = 2.2 * k;
                p.add(egui::Shape::convex_polygon(
                    vec![
                        egui::pos2(x, y - r),
                        egui::pos2(x + r, y),
                        egui::pos2(x, y + r),
                        egui::pos2(x - r, y),
                    ],
                    tint,
                    Stroke::NONE,
                ));
            }
        }
        AssetKind::ShaderGraph
        | AssetKind::Material
        | AssetKind::MaterialInstance
        | AssetKind::DecalMaterial
        | AssetKind::ShaderCode
        | AssetKind::ShaderFunction => {
            // Три ноды и провода — миниатюра paint_graph_big.
            let node = |pos: egui::Pos2, color: Color32| {
                p.rect_filled(
                    Rect::from_center_size(pos, vec2(5.0 * k, 3.5 * k)),
                    0.8,
                    color,
                );
            };
            let a = c + vec2(-4.0 * k, -3.5 * k);
            let b = c + vec2(-4.0 * k, 4.0 * k);
            let out = c + vec2(4.5 * k, 0.0);
            let wire = Stroke::new(1.0 * k.max(0.7), Color32::from_rgb(0x9a, 0x7a, 0xd0));
            p.line_segment([a, out], wire);
            p.line_segment([b, out], wire);
            node(a, Color32::from_rgb(0x7a, 0xb8, 0x6a));
            node(b, Color32::from_rgb(0x6a, 0x9a, 0xd0));
            node(out, Color32::from_rgb(0xd0, 0x9a, 0x6a));
        }
        AssetKind::BehaviorGraph => {
            let ev = c + vec2(-4.5 * k, 0.0);
            let act = c + vec2(4.5 * k, 0.0);
            p.rect_filled(
                Rect::from_center_size(ev, vec2(4.5 * k, 4.5 * k)),
                0.8,
                Color32::from_rgb(0xc0, 0x50, 0x48),
            );
            p.rect_filled(
                Rect::from_center_size(act, vec2(4.5 * k, 4.5 * k)),
                0.8,
                Color32::from_rgb(0x6a, 0x9a, 0xd0),
            );
            let exec = Stroke::new(1.2 * k.max(0.8), crate::theme::PIN_EXEC);
            p.line_segment([ev, act], exec);
        }
        AssetKind::Curve => {
            // Мини-ломаная с точками-ключами (та же грамматика, что у
            // превью пикеров частиц).
            let accent = crate::theme::ACCENT;
            let pts = [
                c + vec2(-6.0 * k, 3.5 * k),
                c + vec2(-1.5 * k, -3.5 * k),
                c + vec2(2.0 * k, 1.5 * k),
                c + vec2(6.0 * k, -2.5 * k),
            ];
            for w in pts.windows(2) {
                p.line_segment([w[0], w[1]], Stroke::new(1.2 * k.max(0.8), accent));
            }
            for pt in pts {
                p.circle_filled(pt, 1.4 * k.max(1.0), accent);
            }
        }
        AssetKind::NavMesh => paint_navmesh_big(p, rect),
        AssetKind::NlaComposition => paint_nla_big(p, rect),
        AssetKind::InputMap => {
            // Клавиатура: контур + три «клавиши» (та же грамматика, что у
            // пиктограммы окна в рельсе).
            let accent = crate::theme::ACCENT;
            let body = Rect::from_center_size(c, vec2(14.0 * k, 10.0 * k));
            p.rect_stroke(body, 1.5 * k, Stroke::new(1.1 * k.max(0.8), accent), StrokeKind::Middle);
            for i in 0..3 {
                let key = Rect::from_center_size(
                    c + vec2((-4.0 + i as f32 * 4.0) * k, 0.0),
                    vec2(2.6 * k, 3.4 * k),
                );
                p.rect_filled(key, 0.8 * k, accent);
            }
        }
    }
}

/// Иконка звука: нота с волной-хвостом (этап 11d).
/// Иконка шейдер-графа: три ноды и провода (SG5).
fn paint_graph_big(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let node = |pos: Pos2, color: Color32| {
        p.rect_filled(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            color.gamma_multiply(0.9),
        );
        p.rect_stroke(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            Stroke::new(1.2, color),
            StrokeKind::Middle,
        );
    };
    let a = c + vec2(-26.0, -18.0);
    let b = c + vec2(-26.0, 20.0);
    let out = c + vec2(28.0, 0.0);
    let wire = Stroke::new(1.5, Color32::from_rgb(0x9a, 0x7a, 0xd0));
    p.line_segment([a + vec2(13.0, 0.0), out - vec2(13.0, 0.0)], wire);
    p.line_segment([b + vec2(13.0, 0.0), out - vec2(13.0, 0.0)], wire);
    node(a, Color32::from_rgb(0x7a, 0xb8, 0x6a));
    node(b, Color32::from_rgb(0x6a, 0x9a, 0xd0));
    node(out, Color32::from_rgb(0xd0, 0x9a, 0x6a));
}

/// Иконка .geb: событие → exec-стрелка → действие (красная линия потока).
fn paint_curve_big(p: &egui::Painter, rect: Rect) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.18);
    let accent = crate::theme::ACCENT;
    // Сетка-рамка (как фон редактора кривой) + ломаная с ключами.
    p.rect_stroke(r, 2.0, Stroke::new(1.0, GHOST), StrokeKind::Inside);
    p.line_segment(
        [egui::pos2(r.left(), r.center().y), egui::pos2(r.right(), r.center().y)],
        Stroke::new(0.5, Color32::from_gray(60)),
    );
    let pts = [
        egui::pos2(r.left() + r.width() * 0.08, r.bottom() - r.height() * 0.15),
        egui::pos2(r.left() + r.width() * 0.38, r.top() + r.height() * 0.12),
        egui::pos2(r.left() + r.width() * 0.62, r.bottom() - r.height() * 0.42),
        egui::pos2(r.left() + r.width() * 0.92, r.top() + r.height() * 0.35),
    ];
    p.add(egui::Shape::line(
        pts.to_vec(),
        Stroke::new(1.8, accent),
    ));
    for pt in pts {
        p.circle_filled(pt, 3.0, accent);
        p.circle_stroke(pt, 3.0, Stroke::new(1.0, Color32::BLACK));
    }
}

/// Большая иконка .genla в тайле браузера: три «стрипа» — цвета режимов
/// наложения из макета таймлайна: add — зелёный, sub — оранжевый,
/// rep — синий.
fn paint_nla_big(p: &egui::Painter, rect: Rect) {
    use egui::vec2;
    let c = rect.center();
    let k = (rect.width().min(rect.height()) / 18.0).clamp(0.6, 1.6);
    let strips = [
        Color32::from_rgb(0x43, 0xc1, 0x78),
        Color32::from_rgb(0xf5, 0xa6, 0x23),
        Color32::from_rgb(0x6e, 0xa3, 0xff),
    ];
    for (i, col) in strips.iter().enumerate() {
        let dy = (i as f32 - 1.0) * 4.2 * k;
        let r = Rect::from_center_size(c + vec2(0.0, dy), vec2(12.0 * k, 2.6 * k));
        p.rect_filled(r, 0.8 * k, *col);
    }
}

/// Большая иконка .genav в тайле браузера: соты из треугольников
/// (та же грамматика, что у пиктограммы окна в рельсе).
fn paint_navmesh_big(p: &egui::Painter, rect: Rect) {
    use egui::{vec2, Stroke};
    let c = rect.center();
    let k = (rect.width().min(rect.height()) / 18.0).clamp(0.6, 1.6);
    let accent = crate::theme::ACCENT;
    let stroke = Stroke::new(1.1 * k.max(0.8), accent);
    for row in 0..2 {
        for col in 0..3 {
            // Pos2 + Vec2 = Pos2 — сдвиг от центра.
            let cc = c + vec2((col as f32 - 1.0) * 5.2 * k, (row as f32 - 0.5) * 5.6 * k);
            let up = (row + col) % 2 == 0;
            let (a, b, d) = if up {
                (
                    cc + vec2(0.0, -2.6 * k),
                    cc + vec2(-2.6 * k, 2.0 * k),
                    cc + vec2(2.6 * k, 2.0 * k),
                )
            } else {
                (
                    cc + vec2(0.0, 2.6 * k),
                    cc + vec2(-2.6 * k, -2.0 * k),
                    cc + vec2(2.6 * k, -2.0 * k),
                )
            };
            p.line_segment([a, b], stroke);
            p.line_segment([b, d], stroke);
            p.line_segment([d, a], stroke);
        }
    }
}

/// Иконка .geim (большая, для тайла): клавиатура с рядом «клавиш».
fn paint_input_map_big(p: &egui::Painter, rect: Rect) {
    let r = rect.shrink(rect.width().min(rect.height()) * 0.18);
    let accent = crate::theme::ACCENT;
    p.rect_stroke(r, 3.0, Stroke::new(1.5, accent), StrokeKind::Middle);
    for i in 0..3 {
        let key = Rect::from_center_size(
            egui::pos2(
                r.left() + r.width() * (0.22 + i as f32 * 0.28),
                r.center().y,
            ),
            egui::vec2(r.width() * 0.18, r.height() * 0.28),
        );
        p.rect_filled(key, 2.0, accent);
    }
}

/// Иконка .geb: событие → exec-стрелка → действие (красная линия потока).
fn paint_behavior_big(p: &egui::Painter, rect: Rect) {
    let c = rect.center();
    let node = |pos: Pos2, color: Color32| {
        p.rect_filled(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            color.gamma_multiply(0.9),
        );
        p.rect_stroke(
            Rect::from_center_size(pos, vec2(26.0, 16.0)),
            3.0,
            Stroke::new(1.2, color),
            StrokeKind::Middle,
        );
    };
    let ev = c + vec2(-26.0, 0.0);
    let act = c + vec2(28.0, 0.0);
    let exec = Stroke::new(2.0, crate::theme::PIN_EXEC);
    let a = ev + vec2(13.0, 0.0);
    let b = act - vec2(15.0, 0.0);
    p.line_segment([a, b], exec);
    // Наконечник exec-стрелки.
    p.line_segment([b, b + vec2(-6.0, -4.0)], exec);
    p.line_segment([b, b + vec2(-6.0, 4.0)], exec);
    node(ev, Color32::from_rgb(0xc0, 0x50, 0x48));
    node(act, Color32::from_rgb(0x6a, 0x9a, 0xd0));
}

fn paint_sound_big(p: &egui::Painter, rect: Rect) {
    let note = Color32::from_rgb(0xc8, 0x9b, 0x3c);
    let c = rect.center();
    // Головка ноты (эллипс) + штиль.
    p.circle_filled(egui::pos2(c.x - 8.0, c.y + 12.0), 7.0, note);
    p.line_segment(
        [
            egui::pos2(c.x - 1.5, c.y + 10.0),
            egui::pos2(c.x - 1.5, c.y - 16.0),
        ],
        Stroke::new(3.0, note),
    );
    // Флаг штиля.
    p.line_segment(
        [
            egui::pos2(c.x - 1.5, c.y - 16.0),
            egui::pos2(c.x + 10.0, c.y - 8.0),
        ],
        Stroke::new(3.0, note),
    );
    // Волна справа — «звучит».
    let mut prev = egui::pos2(c.x + 12.0, c.y);
    for i in 1..=12 {
        let x = c.x + 12.0 + i as f32 * 2.5;
        let y = c.y + (i % 2 * 2 - 1) as f32 * (10.0 - i as f32 * 0.6);
        let next = egui::pos2(x, y);
        p.line_segment([prev, next], Stroke::new(1.5, GHOST));
        prev = next;
    }
}

/// Иконка клипов анимации: дорожка времени с ключами-ромбами.
fn paint_clip_big(p: &egui::Painter, rect: Rect) {
    let tint = Color32::from_rgb(0x7f, 0xae, 0xd7);
    let c = rect.center();
    let (left, right) = (c.x - 22.0, c.x + 22.0);
    let track = Stroke::new(2.0, tint);
    // Дорожка с лёгким изломом — «движение по времени».
    p.line_segment(
        [
            egui::pos2(left, c.y + 10.0),
            egui::pos2(c.x - 6.0, c.y - 4.0),
        ],
        track,
    );
    p.line_segment(
        [
            egui::pos2(c.x - 6.0, c.y - 4.0),
            egui::pos2(right, c.y + 6.0),
        ],
        track,
    );
    // Ключи — ромбы на дорожке.
    for (f, y) in [(0.0, 10.0), (0.5, -4.0), (1.0, 6.0)] {
        let k = egui::pos2(left + (right - left) * f, c.y + y);
        let r = 5.0;
        p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(k.x, k.y - r),
                egui::pos2(k.x + r, k.y),
                egui::pos2(k.x, k.y + r),
                egui::pos2(k.x - r, k.y),
            ],
            tint,
            Stroke::NONE,
        ));
    }
}

/// Миниатюра по центру тайла с сохранением пропорций.
pub(crate) fn paint_image(p: &egui::Painter, rect: Rect, texture: egui::TextureId, w: f32, h: f32) {
    let area = rect.shrink(10.0);
    let scale = (area.width() / w.max(1.0)).min(area.height() / h.max(1.0));
    let (dw, dh) = (w * scale, h * scale);
    let c = rect.center();
    let dst = Rect::from_min_size(Pos2::new(c.x - dw * 0.5, c.y - dh * 0.5), vec2(dw, dh));
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    p.image(texture, dst, uv, Color32::WHITE);
}

/// Маленький куб для строки дерева («Встроенные»).
fn paint_cube_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mx = rect.center().x;
    let top = egui::pos2(mx, t);
    let lft = egui::pos2(l, t + 3.5);
    let rgt = egui::pos2(r, t + 3.5);
    let mid = egui::pos2(mx, t + 7.0);
    let bl = egui::pos2(l, b);
    let br = egui::pos2(r, b);
    let bot = egui::pos2(mx, b - 2.0);
    p.add(egui::Shape::convex_polygon(
        vec![top, rgt, mid],
        FOLDER_COLOR,
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![top, mid, lft],
        FOLDER_COLOR.linear_multiply(1.2),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![lft, mid, bot],
        FOLDER_COLOR.linear_multiply(0.8),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![mid, rgt, br],
        FOLDER_COLOR.linear_multiply(0.9),
        Stroke::NONE,
    ));
    p.add(egui::Shape::convex_polygon(
        vec![bl, bot, br],
        FOLDER_COLOR.linear_multiply(0.7),
        Stroke::NONE,
    ));
}

// ─── Панель «Параметры» и контекст-меню (этап 15e) ──────────────────────

/// rel ассета из ключа выделения: «file:rel#имя» → rel; виртуальные ключи
/// (процедурные меши, папки) — None.
fn rel_from_key(key: &str) -> Option<String> {
    let rest = key.strip_prefix("file:").unwrap_or(key);
    let rel = rest.split('#').next().unwrap_or(rest);
    if rel.is_empty() || !rel.contains('.') || rel.starts_with(':') {
        return None;
    }
    Some(rel.to_string())
}

/// Цели безвозвратного удаления из выделения браузера: якорь + extras,
/// ключи нормализуются в rel («file:rel#имя» → rel), дубли схлопываются,
/// встроенные примитивы и протухшие ключи (нет на диске) отсекаются.
/// is_dir — папка по диску (папки удаляются рекурсивно).
fn delete_targets(browser: &Browser, root: &Path) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut keys: Vec<&str> = Vec::new();
    if let Some(a) = &browser.selected {
        keys.push(a);
    }
    keys.extend(browser.selected_extra.iter().map(String::as_str));
    for key in keys {
        // rel из ключа; папки — голый rel без «file:» и точки (rel_from_key
        // их режет) — ключ берём как есть.
        let rel = match rel_from_key(key) {
            Some(r) => r,
            None if !key.contains('.') && !key.starts_with(':') => key.to_string(),
            None => continue,
        };
        if out.iter().any(|(r, _)| *r == rel) {
            continue;
        }
        let path = root.join(&rel);
        let is_dir = path.is_dir();
        if !is_dir && !path.is_file() {
            continue; // встроенные меши («cube») и протухшие ключи
        }
        out.push((rel, is_dir));
    }
    out
}

/// Тип ассета по ключу тайла — для доп. ключей мультивыделения при дропе
/// во вьюпорт: ключи библиотеки «file:…#имя» и встроенные примитивы —
/// меши, прочее — classify по имени файла.
fn kind_of_key(key: &str) -> Option<AssetKind> {
    if key.starts_with("file:") || matches!(key, "plane" | "cube" | "sphere") {
        return Some(AssetKind::Mesh);
    }
    let rel = rel_from_key(key)?;
    classify(last_seg(&rel))
}

/// Тип ассета по rel (для панели параметров).
fn kind_of_rel(rel: &str) -> Option<AssetKind> {
    classify(last_seg(rel))
}

/// Русское имя типа.
fn kind_name(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh => "Меш",
        AssetKind::Texture => "Текстура",
        AssetKind::Scene => "Сцена",
        AssetKind::Prefab => "Префаб",
        AssetKind::Sound => "Звук",
        AssetKind::Skeleton => "Скелет",
        AssetKind::AnimationClip => "Клипы анимации",
        AssetKind::ShaderGraph => "Шейдер-граф",
        AssetKind::MaterialInstance => "Материал-инстанс",
        AssetKind::Material => "Материал",
        AssetKind::DecalMaterial => "Материал декали",
        AssetKind::BehaviorGraph => "Визуальный скрипт",
        AssetKind::ShaderCode => "Шейдер (wgsl)",
        AssetKind::ShaderFunction => "Шейдер-функция",
        AssetKind::Curve => "Кривая",
        AssetKind::InputMap => "Карта ввода",
        AssetKind::NavMesh => "Навмеш",
        AssetKind::NlaComposition => "NLA-композиция",
        AssetKind::Folder => "Папка",
    }
}

/// «N мин/ч/дн назад» по секундам mtime (без chrono — относительный возраст
/// достаточен для панели параметров).
fn age_string(mtime_secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let d = now.saturating_sub(mtime_secs);
    if d < 90 {
        "только что".into()
    } else if d < 3600 {
        format!("{} мин назад", d / 60)
    } else if d < 86_400 {
        format!("{} ч назад", d / 3600)
    } else {
        format!("{} дн назад", d / 86_400)
    }
}

/// Человекочитаемый размер.
fn size_string(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} Б")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} КБ", bytes as f32 / 1024.0)
    } else {
        format!("{:.1} МБ", bytes as f32 / (1024.0 * 1024.0))
    }
}

/// Маска каналов для превью текстуры (этап 15e): один канал из RGB —
/// градации серого, несколько — обычные каналы с нулём выключенных,
/// выключенная альфа — непрозрачность.
fn apply_channel_mask(rgba: &[u8], mask: [bool; 4]) -> Vec<u8> {
    let count = mask.iter().filter(|b| **b).count();
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        if count == 0 {
            out.extend_from_slice(&[40, 40, 40, 255]);
            continue;
        }
        if count == 1 {
            // Единственный канал (в т.ч. альфа) — градации серого, показ
            // непрозрачный.
            let idx = mask.iter().position(|b| *b).unwrap_or(0);
            let v = px[idx];
            out.extend_from_slice(&[v, v, v, 255]);
        } else {
            let mut q = [px[0], px[1], px[2], px[3]];
            for c in 0..3 {
                if !mask[c] {
                    q[c] = 0;
                }
            }
            if !mask[3] {
                q[3] = 255;
            }
            out.extend_from_slice(&q);
        }
    }
    out
}

/// Экспорт мешей ассета-источника в первоклассные .gem/.gesk (этап 16c):
/// файлы появляются рядом с source и сразу грузятся в библиотеку под
/// ключами «file:<rel>» — превью, спавн и сцены работают как с .gem.
fn export_to_gem(world: &mut World, session: &mut EditorSession, rel: &str) {
    let path = PathBuf::from(ROOT).join(rel);
    let src = if is_blend(&path) {
        match crate::blend::ensure_glb(&path) {
            Ok(glb) => glb,
            Err(e) => {
                log::warn!("экспорт {rel}: {e}");
                return;
            }
        }
    } else {
        path.clone()
    };
    // Покраска (П5а) живёт у .blend: sidecar `<blend>.paint` — для
    // glTF/GLB это тот же файл.
    let items = match crate::gem_convert::export_source_gems(&src, &path) {
        Ok(items) => items,
        Err(e) => {
            log::warn!("экспорт {rel}: {e}");
            return;
        }
    };
    // rel экспортированных файлов: папка source + имя файла (сепаратор «/»).
    let parent = Path::new(rel)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("");
    {
        let meshes = Arc::make_mut(&mut world.meshes);
        for it in &items {
            let file = it
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_gem = if parent.is_empty() {
                file
            } else {
                format!("{parent}/{file}")
            };
            let key = format!("file:{rel_gem}");
            meshes.push_full(
                key,
                graphon_render::mesh::LoadedMesh {
                    cpu: it.cpu.clone(),
                    skin: it.skin.clone(),
                    morphs: it.morphs.clone(),
                    bvh: None,
                    surfaces: it.surfaces.clone(),
                    lods: it.lods.clone(),
                    cols: it.cols.clone(),
                },
            );
        }
    }
    world.rescan_assets();
    session.refs_dirty = true;
    session.browser.invalidate();
}

/// «Импорт как сцену» (этапы 18b/18c): иерархия source → префаб .gesp
/// рядом с source. Файл-данные, мир не трогается — без undo (как импорт).
fn import_scene_as_prefab(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_as_prefab(rel, &world.assets) {
        Ok(info) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&info.rel);
            // Ключ тайла префаба — сам rel (см. entry_tiles).
            session.browser.select_single(&info.rel);
            log::info!(
                "готово: {} (меш-нод {}, пустышек {})",
                info.rel,
                info.mesh_nodes,
                info.groups
            );
        }
        Err(e) => log::warn!("{e}"),
    }
}

/// «Импорт как граф» (SG14b): .wgsl кодогена → соседний .gsg, открытие
/// в панели шейдер-графа. Ошибка разбора — статус с диагностикой строки.
fn import_wgsl_as_graph(world: &mut World, session: &mut EditorSession, rel: &str) {
    match crate::importer::import_wgsl_as_graph(rel) {
        Ok(gsg_rel) => {
            world.rescan_assets();
            session.refs_dirty = true;
            session.browser.invalidate_asset(&gsg_rel);
            session.browser.select_single(&gsg_rel);
            session.shader_editing = Some(gsg_rel);
            session.shader_editor_open = true;
            log::info!("импорт графа: {rel} → готово");
        }
        Err(e) => {
            // SG16: ошибка видима пользователю (модалка отчёта), не только в лог.
            session.load_error = Some(e);
        }
    }
}

/// Назначить рукописный .wgsl выделенному объекту (DnD в вьюпорт и пункт
/// контекст-меню): uid из загрузки, класс обязан совпасть с веткой рендера
/// (surface — непрозрачный, glass — прозрачный); пост/compute назначаются
/// в стеках сцены. Ошибка договора — в окно отчёта шейдера.
fn assign_shader_code_to_selected(
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    label: &str,
) {
    let Some(instance) = session.selected else {
        log::info!("шейдер назначается выделенному объекту — выделения нет");
        return;
    };
    let transparent = world
        .instances
        .get(instance)
        .is_some_and(|o| o.instance.transparent);
    match world.load_shader_code(rel) {
        Ok(uid) => {
            if world.graph_applies(uid, transparent) {
                session.assign_shader(world, instance, uid);
                log::info!("шейдер «{label}» назначен инстансу {instance}");
            } else {
                log::warn!(
                    "шейдер «{label}» — класс не surface/glass (или не совпал с прозрачностью); пост/compute назначаются в стеках сцены"
                );
            }
        }
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e));
        }
    }
}

/// «Проверить» рукописный .wgsl: валидация договором shader_code с отчётом
/// в окне (класс/uid или текст ошибки). Загруженный ассет остаётся в мире —
/// это и есть подготовка к назначению.
fn check_shader_code(world: &mut World, session: &mut EditorSession, rel: &str) {
    match world.load_shader_code(rel) {
        Ok(uid) => {
            let kind = world
                .shader_kind_of(uid)
                .map(|k| format!("{k:?}"))
                .unwrap_or_default();
            session.shader_report = Some((
                "Шейдер валиден".into(),
                format!("{rel}\nкласс: {kind}\nuid: {uid}"),
            ));
        }
        Err(e) => {
            session.shader_report = Some(("Ошибка рукописного шейдера".into(), e));
        }
    }
}

/// Открыть файл в приложении по умолчанию (внешний текстовый редактор).
fn open_in_external_editor(rel: &str) {
    let path = PathBuf::from(ROOT).join(rel);
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", &path.display().to_string()])
        .spawn();
    if let Err(e) = result {
        log::warn!("открытие {rel} во внешнем редакторе: {e}");
    }
}

/// Свободное имя «рукописный_<класс>[_N].wgsl» в `dir`, запись стартера
/// (эталон договора — заодно рабочий материал), прогрузка под uid, обновление
/// браузера. Возвращает rel созданного файла.
fn new_shader_code(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    kind: graphon_render::SgKind,
) -> String {
    use graphon_render::SgKind;
    let class = match kind {
        SgKind::Surface => "surface",
        SgKind::Glass => "glass",
        SgKind::Post => "post",
        SgKind::Sky => "sky",
        SgKind::Compute => "compute",
        // Функция (SG19) и свободный граф (SG20a) рукописного стартера
        // не имеют.
        SgKind::Function | SgKind::Free => "function",
    };
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("рукописный_{class}.wgsl")
        } else {
            format!("рукописный_{class}_{i}.wgsl")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if let Err(e) = std::fs::write(root.join(&rel), graphon_render::shader_code::starter(kind)) {
        log::warn!("создание {rel}: {e}");
        return rel;
    }
    match world.load_shader_code(&rel) {
        Ok(_) => log::info!("создан рукописный шейдер {rel}"),
        Err(e) => log::warn!("создан {rel}, но валидация не прошла: {e}"),
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Создать материал-инстанс (SG17c) рядом с .gsg: <stem>_inst.gsm с
/// parent = uid+путь графа, прогрузка, обновление браузера. Возвращает rel.
fn new_material_instance(
    world: &mut World,
    session: &mut EditorSession,
    parent_rel: &str,
) -> String {
    let uid = match world.shader_uid_of(parent_rel) {
        Some(u) => Some(u),
        None => world.load_shader_graph(parent_rel).ok(),
    };
    let Some(uid) = uid else {
        log::warn!("создание инстанса: граф {parent_rel} не загрузился");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Граф {parent_rel} не загрузился — инстанс не создан"),
        );
        return String::new();
    };
    let root = PathBuf::from(ROOT);
    let dir = match parent_rel.rfind('/') {
        Some(i) => &parent_rel[..i],
        None => "",
    };
    let stem = last_seg(parent_rel)
        .strip_suffix(".gsg")
        .unwrap_or_else(|| last_seg(parent_rel));
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}_inst.gsm")
        } else {
            format!("{stem}_inst_{i}.gsm")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        log::warn!("создание инстанса: свободных имён нет");
        session.add_toast(
            crate::toast::Kind::Warn,
            "Свободных имён нет — инстанс не создан",
        );
        return rel;
    }
    let inst = crate::material_instance::MaterialInstance::new(stem, uid, parent_rel);
    let Ok(text) = inst.to_gsm_string() else {
        log::warn!("создание {rel}: не согласуется");
        session.add_toast(crate::toast::Kind::Error, "Материал-инстанс не согласуется");
        return rel;
    };
    if let Err(e) = std::fs::write(root.join(&rel), text) {
        log::warn!("создание {rel}: {e}");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Создание {rel} не удалось: {e}"),
        );
        return rel;
    }
    match world.load_material_instance(&rel) {
        Ok(_) => {
            log::info!("создан материал-инстанс {rel}");
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Материал-инстанс создан: {rel}"),
            );
        }
        Err(e) => {
            log::warn!("создан {rel}, но загрузка не прошла: {e}");
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("Инстанс записан, но не загрузился: {e}"),
            );
        }
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Создать материал-ассет (43) рядом с шейдером: <stem>.gmat с шейдером =
/// uid+путь источника (.gsg или .gsm), прогрузка, обновление браузера.
/// Возвращает rel.
fn new_material_asset(world: &mut World, session: &mut EditorSession, shader_rel: &str) -> String {
    let root = PathBuf::from(ROOT);
    let dir = match shader_rel.rfind('/') {
        Some(i) => &shader_rel[..i],
        None => "",
    };
    let stem = last_seg(shader_rel)
        .strip_suffix(".gsg")
        .or_else(|| last_seg(shader_rel).strip_suffix(".gsm"))
        .unwrap_or_else(|| last_seg(shader_rel));
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gmat")
        } else {
            format!("{stem}_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        log::warn!("создание материала: свободных имён нет");
        session.add_toast(
            crate::toast::Kind::Warn,
            "Свободных имён нет — материал не создан",
        );
        return rel;
    }
    let mut mat = crate::graphon_material::GraphonMaterial::new(stem);
    mat.shader = Some(crate::scene::GesRef {
        uid: 0,
        path: shader_rel.to_string(),
    });
    let Ok(text) = mat.to_gmat_string() else {
        log::warn!("создание {rel}: не согласуется");
        session.add_toast(crate::toast::Kind::Error, "Материал не согласуется");
        return rel;
    };
    if let Err(e) = std::fs::write(root.join(&rel), text) {
        log::warn!("создание {rel}: {e}");
        session.add_toast(
            crate::toast::Kind::Error,
            format!("Создание {rel} не удалось: {e}"),
        );
        return rel;
    }
    match world.load_material_asset(&rel) {
        Ok(_) => {
            log::info!("создан материал {rel}");
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Материал создан: {rel}"),
            );
        }
        Err(e) => {
            log::warn!("создан {rel}, но загрузка не прошла: {e}");
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("Материал записан, но не загрузился: {e}"),
            );
        }
    }
    session.browser.listing = None;
    session.browser.select_single(&rel);
    session.refs_dirty = true;
    rel
}

/// Дублировать материал (SG22i) с СОБСТВЕННОЙ копией графа: .gsg
/// копируется рядом под новым именем и грузится в мир (новый uid — путь
/// другой), .gmat ретаргнет на копию. Шейдер не .gsg (.gsm/.wgsl/нет) —
/// копируется только материал (ссылка сохраняется).
fn duplicate_material(world: &mut World, session: &mut EditorSession, rel: &str) -> String {
    let root = PathBuf::from(ROOT);
    let text = match std::fs::read_to_string(root.join(rel)) {
        Ok(t) => t,
        Err(e) => {
            log::warn!("дублирование {rel}: {e}");
            return String::new();
        }
    };
    let mut mat = match crate::graphon_material::GraphonMaterial::from_gmat_str(&text) {
        Ok(m) => m,
        Err(e) => {
            log::warn!("дублирование {rel}: .gmat не парсится: {e}");
            return String::new();
        }
    };
    let dir = match rel.rfind('/') {
        Some(i) => &rel[..i],
        None => "",
    };
    let stem = last_seg(rel)
        .strip_suffix(".gmat")
        .unwrap_or_else(|| last_seg(rel));

    // 1) Копия .gsg (если шейдер — граф): <gsg_stem>_copy*.gsg.
    let shader_rel = mat
        .shader
        .as_ref()
        .map(|g| g.path.clone())
        .unwrap_or_default();
    let mut new_shader_rel = String::new();
    if shader_rel.ends_with(".gsg") {
        let gsg_text = std::fs::read_to_string(root.join(&shader_rel)).unwrap_or_default();
        let gsg_stem = last_seg(&shader_rel)
            .strip_suffix(".gsg")
            .unwrap_or_else(|| last_seg(&shader_rel))
            .to_string();
        for i in 0..1000 {
            let name = if i == 0 {
                format!("{gsg_stem}_copy.gsg")
            } else {
                format!("{gsg_stem}_copy_{i}.gsg")
            };
            let candidate = if dir.is_empty() {
                name
            } else {
                format!("{dir}/{name}")
            };
            if !root.join(&candidate).exists() {
                new_shader_rel = candidate;
                break;
            }
        }
        if new_shader_rel.is_empty() {
            log::warn!("дублирование {rel}: нет свободного имени для копии .gsg");
            return String::new();
        }
        if let Err(e) = std::fs::write(root.join(&new_shader_rel), gsg_text) {
            log::warn!("копия графа {new_shader_rel}: {e}");
            return String::new();
        }
        match world.load_shader_graph(&new_shader_rel) {
            Ok(_) => log::info!("копия графа {new_shader_rel} загружена"),
            Err(e) => log::warn!("копия графа {new_shader_rel}: загрузка: {e}"),
        }
    }

    // 2) Новый .gmat: <stem>_copy*.gmat, имя «X копия», шейдер → копия.
    let mut new_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}_copy.gmat")
        } else {
            format!("{stem}_copy_{i}.gmat")
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            new_rel = candidate;
            break;
        }
    }
    if new_rel.is_empty() {
        log::warn!("дублирование {rel}: нет свободного имени для .gmat");
        return String::new();
    }
    mat.name = format!("{} копия", mat.name);
    if !new_shader_rel.is_empty() {
        if let Some(g) = &mut mat.shader {
            g.path = new_shader_rel;
            g.uid = 0; // резолвится загрузчиком по пути
        }
    }
    if let Err(e) = std::fs::write(
        root.join(&new_rel),
        mat.to_gmat_string().unwrap_or_default(),
    ) {
        log::warn!("копия материала {new_rel}: {e}");
        return new_rel;
    }
    match world.load_material_asset(&new_rel) {
        Ok(_) => log::info!("дублирован материал {rel} → {new_rel}"),
        Err(e) => log::warn!("{new_rel} записан, но загрузка не прошла: {e}"),
    }
    session.browser.listing = None;
    session.browser.select_single(&new_rel);
    session.refs_dirty = true;
    new_rel
}

/// Пресет .gsg для «создать материал»: пустая поверхность, Unlit или
/// Custom Lighting (свет нодами графа — как Unity Shader Graph Custom
/// Lighting).
#[derive(Clone, Copy)]
enum MaterialPreset {
    Surface,
    Unlit,
    CustomLighting,
}

/// Создать материал «с нуля» (SG22i) в папке: .gsg по пресету + .gmat над
/// ним — пара файлов, как новый Material в UE.
fn new_material_pair(
    world: &mut World,
    session: &mut EditorSession,
    dir: &str,
    preset: MaterialPreset,
) {
    let root = PathBuf::from(ROOT);
    let base_name = match preset {
        MaterialPreset::Surface => "Новый материал",
        MaterialPreset::Unlit => "Новый unlit материал",
        MaterialPreset::CustomLighting => "Новый custom lighting материал",
    };
    let mut gsg_rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{base_name}.gsg")
        } else {
            format!("{base_name} ({}).gsg", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            gsg_rel = candidate;
            break;
        }
    }
    if gsg_rel.is_empty() {
        return;
    }
    let stem = last_seg(&gsg_rel)
        .strip_suffix(".gsg")
        .unwrap_or(base_name)
        .to_string();
    let g = match preset {
        MaterialPreset::Surface => graphon_render::ShaderGraph::new_surface(&stem),
        MaterialPreset::Unlit => graphon_render::ShaderGraph::new_unlit(&stem),
        MaterialPreset::CustomLighting => graphon_render::ShaderGraph::new_custom_lighting(&stem),
    };
    if let Err(e) = std::fs::write(root.join(&gsg_rel), g.to_gsg_string().unwrap_or_default()) {
        log::warn!("создание {gsg_rel}: {e}");
        return;
    }
    match world.load_shader_graph(&gsg_rel) {
        Ok(_) => {}
        Err(e) => log::warn!("{gsg_rel}: загрузка: {e}"),
    }
    new_material_asset(world, session, &gsg_rel);
}

/// «Добавить сцену» (ПКМ по пустому месту браузера): пустая .ges-сцена
/// в показанной папке — тот же [`crate::scene::SceneData::empty`], что у
/// «Новой сцены» редактора, плюс sidecar .meta с uid (реестр ссылок).
/// Двойной клик по тайлу открывает её.
fn new_scene_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            "Новая сцена.ges".to_string()
        } else {
            format!("Новая сцена ({}).ges", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    if let Err(e) = crate::scene::SceneData::empty().save_ges(&path.to_string_lossy(), None) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Scene);
    session.browser.listing = None;
    log::info!("создана сцена: {rel}");
}

/// «Создать кривую/градиент» (ПКМ по пустому месту браузера): .gecv-ассет
/// дефолтного содержимого (затухание 1→0.2 / белый→прозрачный) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает редактор кривой.
fn new_curve_file(session: &mut EditorSession, dir: &str, asset: crate::curve::CurveAsset) {
    let root = PathBuf::from(ROOT);
    let stem = if asset.is_curve() { "Новая кривая" } else { "Новый градиент" };
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.gecv")
        } else {
            format!("{stem} ({}).gecv", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match asset.to_gecv_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::Curve);
    session.browser.listing = None;
    log::info!("создана кривая: {rel}");
}

/// «Создать NLA-композицию» (ПКМ по пустому месту браузера): пустой
/// .genla-ассет (дорожек нет — добавляются в окне «НЛА») в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «НЛА».
fn new_nla_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая NLA-композиция";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.genla")
        } else {
            format!("{stem} ({}).genla", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match graphon_render::nla::NlaAsset::new_empty().to_genla_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::NlaComposition);
    session.browser.listing = None;
    log::info!("создана NLA-композиция: {rel}");
}

/// «Создать карту ввода» (ПКМ по пустому месту браузера): .geim-ассет/// дефолтного содержимого (бывший хардкод действий/осей) в показанной
/// папке + sidecar .meta с uid. Двойной клик открывает окно «Ввод».
fn new_input_map_file(session: &mut EditorSession, dir: &str) {
    let root = PathBuf::from(ROOT);
    let stem = "Новая карта ввода";
    let mut rel = String::new();
    for i in 0..1000 {
        let name = if i == 0 {
            format!("{stem}.geim")
        } else {
            format!("{stem} ({}).geim", i + 1)
        };
        let candidate = if dir.is_empty() {
            name
        } else {
            format!("{dir}/{name}")
        };
        if !root.join(&candidate).exists() {
            rel = candidate;
            break;
        }
    }
    if rel.is_empty() {
        return;
    }
    let path = root.join(&rel);
    let text = match crate::input_map::InputMapAsset::default_map().to_geim_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("создание {rel}: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("создание {rel}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::InputMap);
    session.browser.listing = None;
    log::info!("создана карта ввода: {rel}");
}

/// Контекст-меню тайла ассета: избранное, реимпорт, «используется в».
fn asset_context_menu(
    resp: &egui::Response,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
    kind: AssetKind,
) {
    resp.context_menu(|ui| {
        let favorite = session.browser.settings.is_asset_favorite(rel);
        if ui.button(if favorite { "Убрать из избранного" } else { "★ В избранное" }).clicked() {
            session.browser.settings.toggle_asset(rel);
            session.browser.settings.save();
            session.browser.listing = None;
            ui.close();
        }
        if ui.button("Переименовать").clicked() {
            session.browser.rename_file = Some(rel.to_string());
            session.browser.rename_buffer = last_seg(rel).to_string();
            session.browser.edit_focus_pending = true;
            ui.close();
        }
        // Безвозвратное удаление (файл + .meta + .paint): диалог
        // подтверждения применяет confirm_delete. Папки — свои меню
        // (дерево/тайл сетки).
        if kind != AssetKind::Folder
            && ui
                .button("🗑 Удалить")
                .on_hover_text("Безвозвратно удалить файл (+ .meta)")
                .clicked()
        {
            session.browser.delete_pending = Some(vec![(rel.to_string(), false)]);
            ui.close();
        }
        if matches!(
            kind,
            AssetKind::Mesh
                | AssetKind::Texture
                | AssetKind::Sound
                | AssetKind::Skeleton
                | AssetKind::Curve
                | AssetKind::NlaComposition
        ) && ui.button("⟳ Реимпорт").on_hover_text("Перечитать ассет с диска на месте").clicked()
        {
            match world.reimport_asset(rel) {
                Ok(()) => {
                    session.browser.invalidate_asset(rel);
                    ui.close();
                }
                Err(e) => log::warn!("{e}"),
            }
        }
        // Экспорт в нативный формат (этап 16c, воркфлоу Unigine): рядом с
        // source появляются <stem>.gem (+ .gesk при скине) и грузятся в
        // библиотеку. У самого .gem источника — не предлагается.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Экспорт в .gem")
                .on_hover_text("Конвертировать меши файла в нативный формат (.gem/.gesk)")
                .clicked()
        {
            export_to_gem(world, session, rel);
            ui.close();
        }
        // Создать инстанс (SG17c): соседний .gsm поверх .gsg —
        // переиспользуемый набор оверрайдов параметров.
        if kind == AssetKind::ShaderGraph
            && ui
                .button("Создать инстанс (.gsm)")
                .on_hover_text("Материал-инстанс: оверрайды параметров поверх графа")
                .clicked()
        {
            new_material_instance(world, session, rel);
            ui.close();
        }
        // Создать материал (43): .gmat с этим шейдером — полный материал
        // (текстура/PBR/параметры), назначаемый объектам и поверхностям.
        if matches!(kind, AssetKind::ShaderGraph | AssetKind::MaterialInstance)
            && ui
                .button("Создать материал (.gmat)")
                .on_hover_text("Материал-ассет: шейдер + текстура + PBR, назначается объектам")
                .clicked()
        {
            new_material_asset(world, session, rel);
            ui.close();
        }
        // Дублировать материал (SG22i) с СОБСТВЕННОЙ копией графа — как в
        // UE: копия материала независима, правки её графа не трогают
        // оригинал (два .gmat над одним .gsg делили бы граф).
        if kind == AssetKind::Material
            && ui
                .button("Дублировать (с копией графа)")
                .on_hover_text(
                    "Копия .gmat + копия .gsg рядом; шейдер копии ретаргнет на новый граф",
                )
                .clicked()
        {
            duplicate_material(world, session, rel);
            ui.close();
        }
        // Импорт как сцену (этапы 18b/18c): иерархия glTF → префаб .gesp
        // рядом с source, PBR-факторы материалов — в материалы нод.
        if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(rel))
            && ui
                .button("Импорт как сцену (.gesp)")
                .on_hover_text("Иерархия файла → префаб: ноды с мешами, материалы, спавн из браузера")
                .clicked()
        {
            import_scene_as_prefab(world, session, rel);
            ui.close();
        }
        // Импорт как граф (SG14b): .wgsl из кодогена → соседний .gsg и
        // сразу в редактор графа.
        if kind == AssetKind::ShaderCode
            && ui
                .button("Импорт как граф (.gsg)")
                .on_hover_text("Обратный разбор WGSL кодогена в узловой граф (SG14)")
                .clicked()
        {
            import_wgsl_as_graph(world, session, rel);
            ui.close();
        }
        // Рукописный шейдер (SG16): проверка договора, назначение, внешний
        // редактор. Двойной клик — импорт как граф (экспорты графа).
        if kind == AssetKind::ShaderCode
            && ui
                .button("Проверить")
                .on_hover_text("Валидация рукописного шейдера: класс, бинды, I/O")
                .clicked()
        {
            check_shader_code(world, session, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Назначить выделенному")
                .on_hover_text("Назначить материалом выделенного объекта (surface/glass)")
                .clicked()
        {
            assign_shader_code_to_selected(world, session, rel, rel);
            ui.close();
        }
        if kind == AssetKind::ShaderCode
            && ui
                .button("Открыть во внешнем редакторе")
                .on_hover_text("Редактировать файл приложением по умолчанию (.wgsl)")
                .clicked()
        {
            open_in_external_editor(rel);
            ui.close();
        }
        if ui.button("🔗 Используется в…").clicked() {
            session.browser.params_open = true;
            ui.close();
        }
        // Стек compute-графов (SG15): .gsg класса Compute заменяет
        // built-in GTAO (порядок стека — правкой .ges).
        if kind == AssetKind::ShaderGraph
            && ui
                .button("В стек compute (AO)")
                .on_hover_text("Добавить .gsg в стек compute-графов сцены (замена built-in GTAO; undo — Ctrl+Z)")
                .clicked()
        {
            session.add_compute_graph(world, rel);
            ui.close();
        }
        // Пост-цепочка (SG7c): .gsg класса Post — в fullscreen-стек сцены.
        if kind == AssetKind::ShaderGraph
            && ui
                .button("В цепочку пост-эффектов")
                .on_hover_text("Добавить .gsg в пост-стек сцены (до тонмапа; undo — Ctrl+Z)")
                .clicked()
        {
            session.add_post_graph(world, rel);
            ui.close();
        }
        if ui.button("Показать в проводнике").clicked() {
            // explorer /select требует канонический вид: без "\\?\…" от canonicalize
            // и с кавычками только вокруг пути (raw_arg) — иначе открывает Документы.
            let abs = std::env::current_dir().unwrap_or_default().join(ROOT).join(rel);
            let path = std::fs::canonicalize(&abs).unwrap_or(abs);
            let mut sel = path.display().to_string();
            if let Some(rest) = sel.strip_prefix(r"\\?\UNC\") {
                sel = format!(r"\\{}", rest);
            } else if let Some(rest) = sel.strip_prefix(r"\\?\") {
                sel = rest.to_string();
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let _ = std::process::Command::new("explorer")
                    .raw_arg(format!("/select,\"{}\"", sel))
                    .spawn();
            }
            #[cfg(not(windows))]
            {
                let _ = std::process::Command::new("xdg-open").arg(sel).spawn();
            }
            ui.close();
        }
    });
}

/// Панель параметров выделенного ассета (этап 15e, Unigine-стиль):
/// отпечаток из ассет-базы, реимпорт, каналы текстуры, «используется в».
fn params_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    ui.heading("Параметры");
    ui.separator();
    let Some(key) = session.browser.selected.clone() else {
        ui.label("Выберите ассет в сетке");
        return;
    };
    let Some(rel) = rel_from_key(&key) else {
        ui.label("Виртуальный объект — параметров нет");
        return;
    };
    let Some(kind) = kind_of_rel(&rel) else {
        ui.label(format!("{rel}: тип не распознан"));
        return;
    };

    // Заголовок + звезда избранного.
    ui.horizontal(|ui| {
        let fav = session.browser.settings.is_asset_favorite(&rel);
        let star_rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 14.0));
        paint_star(ui.painter(), star_rect, fav);
        ui.add_space(18.0);
        ui.strong(last_seg(&rel));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .button(if fav {
                    "Убрать"
                } else {
                    "★ В избранное"
                })
                .clicked()
            {
                session.browser.settings.toggle_asset(&rel);
                session.browser.settings.save();
                session.browser.listing = None;
            }
        });
    });

    // Отпечаток из ассет-базы (этап 15a).
    let entry = world.asset_db.entry_of_rel(&rel).cloned();
    egui::Grid::new("params_grid")
        .num_columns(2)
        .spacing([10.0, 3.0])
        .show(ui, |ui| {
            ui.label("Путь");
            ui.label(format!("{ROOT}/{rel}"));
            ui.end_row();
            ui.label("Тип");
            ui.label(kind_name(kind));
            ui.end_row();
            if let Some(e) = &entry {
                ui.label("uid");
                ui.monospace(format!("{:016x}", e.uid));
                ui.end_row();
                ui.label("Хэш");
                ui.monospace(format!("{:016x}", e.hash));
                ui.end_row();
                ui.label("Размер");
                ui.label(size_string(e.size));
                ui.end_row();
                ui.label("Изменён");
                ui.label(age_string(e.mtime));
                ui.end_row();
            } else {
                ui.label("База");
                ui.small("нет записи (файл вне скана?)");
                ui.end_row();
            }
            ui.label("Импорт");
            ui.label(match entry.as_ref().and_then(|e| e.settings.as_ref()) {
                Some(_) => "настроен",
                None => "по умолчанию",
            });
            ui.end_row();
        });

    // Настройки импорта (этап 18a): масштаб/UV для glTF/GLB/.blend.
    // Применение пишет .meta и реимпортирует — runtime-.gem
    // переконвертируется (отпечаток настроек в проверке свежести).
    if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(&rel)) {
        ui.add_space(4.0);
        ui.strong("Настройки импорта");
        let stored = entry
            .as_ref()
            .and_then(|e| e.settings.clone())
            .unwrap_or_default();
        // Черновик в сессии: правка виджета обязана переживать кадры
        // (значение из .meta перечитывается каждый кадр).
        let mut st = match &session.browser.mesh_draft {
            Some((cached_rel, draft)) if cached_rel == &rel => draft.clone(),
            _ => stored.clone(),
        };
        egui::Grid::new("import_settings_grid")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(ui, |ui| {
                ui.label("Масштаб");
                ui.add(
                    egui::DragValue::new(&mut st.scale)
                        .speed(0.01)
                        .range(0.001..=1000.0),
                );
                ui.end_row();
                ui.label("Перевернуть V (UV)");
                ui.checkbox(&mut st.flip_uv_v, "");
                ui.end_row();
                ui.label("Сгладить нормали");
                ui.checkbox(&mut st.smooth_normals, "");
                ui.end_row();
            });
        ui.horizontal(|ui| {
            let changed = st != stored;
            if ui
                .add_enabled(changed, egui::Button::new("Применить и реимпорт"))
                .clicked()
            {
                let path = PathBuf::from(ROOT).join(&rel);
                if crate::asset_ids::set_settings(&path, &st) {
                    match world.reimport_asset(&rel) {
                        Ok(()) => {
                            session.browser.invalidate_asset(&rel);
                            log::info!("настройки импорта применены: {rel}");
                        }
                        Err(e) => log::warn!("{e}"),
                    }
                } else {
                    log::warn!("настройки {rel}: .meta не записан");
                }
            }
            if changed && ui.small_button("Сбросить").clicked() {
                let path = PathBuf::from(ROOT).join(&rel);
                // Черновик ниже запишет дефолт: панель показывает его же.
                st = Default::default();
                if crate::asset_ids::set_settings(&path, &Default::default())
                    && world.reimport_asset(&rel).is_ok()
                {
                    session.browser.invalidate_asset(&rel);
                    log::info!("настройки импорта сброшены: {rel}");
                }
            }
        });
        // Виджеты выше мутируют локальный st — черновик переживает кадр
        // (та же схема, что у текстурного блока ниже).
        session.browser.mesh_draft = Some((rel.clone(), st));
    }

    // Материалы импорта: встроенный inline-PBR (как прежде) или отдельные
    // ассеты .gmat в assets/materials/<stem>/ (extract, дефолт) — правки
    // .gmat переживают реимпорт. Применяется при следующем «Импорт как
    // сцену»/спавне; список — уже созданные .gmat источника.
    if kind == AssetKind::Mesh && !is_gem(&PathBuf::from(ROOT).join(&rel)) {
        ui.add_space(4.0);
        ui.strong("Материалы импорта");
        let path = PathBuf::from(ROOT).join(&rel);
        let mut mode = crate::asset_ids::material_mode_of(&path);
        let current = match mode {
            crate::asset_ids::MaterialMode::Inline => "Встроенные",
            crate::asset_ids::MaterialMode::Extract => "Ассеты (.gmat)",
        };
        egui::ComboBox::from_id_salt("mesh_material_mode")
            .selected_text(current)
            .show_ui(ui, |ui| {
                ui.selectable_value(
                    &mut mode,
                    crate::asset_ids::MaterialMode::Inline,
                    "Встроенные",
                );
                ui.selectable_value(
                    &mut mode,
                    crate::asset_ids::MaterialMode::Extract,
                    "Ассеты (.gmat)",
                );
            });
        let path_mode = crate::asset_ids::material_mode_of(&path);
        if mode != path_mode {
            if crate::asset_ids::set_material_mode(&path, mode) {
                session.refs_dirty = true;
                session.browser.invalidate_asset(&rel);
                log::info!("режим материалов {rel}: {}", mode.as_str());
            } else {
                log::warn!("режим материалов {rel}: .meta не записан");
            }
        }
        if mode == crate::asset_ids::MaterialMode::Extract {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let dir = PathBuf::from(ROOT).join("materials").join(stem);
            let mats: Vec<String> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("gmat"))
                        .filter_map(|e| e.file_name().into_string().ok())
                        .collect()
                })
                .unwrap_or_default();
            if mats.is_empty() {
                ui.small("— .gmat создаются при импорте/спавне");
            } else {
                egui::ScrollArea::vertical()
                    .max_height(90.0)
                    .show(ui, |ui| {
                        for m in mats {
                            ui.label(format!("materials/{stem}/{m}"));
                        }
                    });
            }
        }
    }

    // Реимпорт (этап 15c) — для типов с загружаемым контентом.
    if matches!(
        kind,
        AssetKind::Mesh | AssetKind::Texture | AssetKind::Sound
    ) {
        if ui.button("⟳ Реимпорт с диска").clicked() {
            match world.reimport_asset(&rel) {
                Ok(()) => session.browser.invalidate_asset(&rel),
                Err(e) => log::warn!("{e}"),
            }
        }
    }

    // Настройки импорта текстуры (по образцу Unigine): пресет каналов,
    // мипмапы, POT, сжатие. Применение — аналог Convert To: .gtex
    // пересобирается по отпечатку настроек, uid и ссылки живут.
    if kind == AssetKind::Texture {
        ui.add_space(4.0);
        ui.strong("Настройки импорта");
        let path = PathBuf::from(ROOT).join(&rel);
        let stored = crate::texture_import::tex_settings_of(&path);
        // Черновик в сессии: правка виджета обязана переживать кадры
        // (значение из .meta перечитывается каждый кадр).
        let mut st = match &session.browser.tex_draft {
            Some((cached_rel, draft)) if cached_rel == &rel => draft.clone(),
            _ => stored.clone(),
        };
        egui::Grid::new("tex_import_settings_grid")
            .num_columns(2)
            .spacing([10.0, 3.0])
            .show(ui, |ui| {
                ui.label("Пресет");
                egui::ComboBox::from_id_salt("tex_preset")
                    .selected_text(tex_preset_label(&st.preset))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_PRESETS {
                            ui.selectable_value(&mut st.preset, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Мипмапы");
                egui::ComboBox::from_id_salt("tex_mipmap")
                    .selected_text(tex_option_label(&st.mipmap, &TEX_MIPMAPS))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_MIPMAPS {
                            ui.selectable_value(&mut st.mipmap, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Разрешение");
                egui::ComboBox::from_id_salt("tex_resolution")
                    .selected_text(tex_option_label(&st.resolution, &TEX_RESOLUTIONS))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_RESOLUTIONS {
                            ui.selectable_value(&mut st.resolution, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Сжатие");
                egui::ComboBox::from_id_salt("tex_quality")
                    .selected_text(tex_option_label(&st.quality, &TEX_QUALITIES))
                    .show_ui(ui, |ui| {
                        for (value, label) in TEX_QUALITIES {
                            ui.selectable_value(&mut st.quality, value.to_string(), label);
                        }
                    });
                ui.end_row();
                ui.label("Unchanged (как есть)");
                ui.checkbox(&mut st.unchanged, "");
                ui.end_row();
                ui.label("Инвертировать G (нормаль)");
                ui.add_enabled(
                    st.preset == "normal",
                    egui::Checkbox::new(&mut st.invert_g, ""),
                );
                ui.end_row();
                ui.label("Гамма-коррекция мипов");
                ui.add_enabled(
                    st.effective_srgb(),
                    egui::Checkbox::new(&mut st.gamma_mips, ""),
                );
                ui.end_row();
            });
        ui.horizontal(|ui| {
            let changed = st != stored;
            if ui
                .add_enabled(changed, egui::Button::new("Применить и реимпорт"))
                .clicked()
            {
                if crate::asset_ids::set_tex_settings(&path, &st) {
                    match world.reimport_asset(&rel) {
                        Ok(()) => {
                            session.browser.invalidate_asset(&rel);
                            log::info!("настройки импорта применены: {rel} (Convert To)");
                        }
                        Err(e) => log::warn!("{e}"),
                    }
                } else {
                    log::warn!("настройки {rel}: .meta не записан");
                }
            }
        });
        // Виджеты выше мутируют локальный st — записываем его в черновик
        // КАЖДЫЙ кадр, иначе правка умирает в конце кадра (перечитается
        // из .meta). Ключ rel сбрасывает черновик при смене выделения.
        session.browser.tex_draft = Some((rel.clone(), st));
    }

    // Каналы текстуры + крупное превью.
    if kind == AssetKind::Texture {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label("Каналы");
            for (i, name) in ["R", "G", "B", "A"].iter().enumerate() {
                if ui
                    .toggle_value(&mut session.browser.tex_channels[i], *name)
                    .changed()
                {
                    // Кэш превью перегенерируется по несовпадению маски.
                }
            }
        });
        texture_params_preview(ui, session, &rel);
    }

    // «Используется в…» (этап 15f): ленивая пересборка индекса.
    ui.add_space(6.0);
    ui.separator();
    ui.strong("Используется в");
    if session.refs_dirty {
        session.refs = crate::refs_index::RefsIndex::build(Path::new(ROOT));
        session.refs_dirty = false;
    }
    let users: Vec<String> = session.refs.users_of(&rel).to_vec();
    if users.is_empty() {
        ui.small("— ни одна сцена/префаб не использует");
    } else {
        egui::ScrollArea::vertical()
            .max_height(90.0)
            .show(ui, |ui| {
                for user in users {
                    ui.horizontal(|ui| {
                        let is_scene = user.ends_with(".ges");
                        let is_prefab = user.ends_with(".gesp");
                        if ui
                            .small_button(if is_scene {
                                "Открыть"
                            } else {
                                "Спавн"
                            })
                            .clicked()
                        {
                            if is_scene {
                                session.load_scene_from(world, &format!("{ROOT}/{user}"));
                            } else if is_prefab {
                                let (w, h) = session.browser.win_px;
                                session.spawn_prefab_at(
                                    world,
                                    (w * 0.5, h * 0.5),
                                    (w.max(1.0) as u32, h.max(1.0) as u32),
                                    &user,
                                );
                            }
                        }
                        ui.label(user);
                    });
                }
            });
    }
    let _ = previews; // 3D-превью меша уже видно в тайле сетки
}

/// Таблицы настроек импорта текстур: значение в .meta → подпись в UI.
const TEX_PRESETS: [(&str, &str); 11] = [
    ("albedo", "Albedo (альбедо)"),
    ("diffuse", "Diffuse (диффуз)"),
    ("normal", "Normal (нормаль)"),
    ("shading", "Shading (шейдинг)"),
    ("specular", "Specular (спекуляр)"),
    ("ao", "AO (затенение)"),
    ("emission", "Emission (свечение)"),
    ("parallax", "Parallax (высота)"),
    ("mask", "Маска"),
    ("lightmap", "Лайтмапа"),
    ("hdr", "HDR (float)"),
];
const TEX_MIPMAPS: [(&str, &str); 5] = [
    ("box", "Box"),
    ("point", "Point"),
    ("combine", "Combine"),
    ("sharpen", "Sharpen"),
    ("blur", "Blur"),
];
const TEX_RESOLUTIONS: [(&str, &str); 2] =
    [("auto", "Auto (степень двойки)"), ("original", "Original")];
const TEX_QUALITIES: [(&str, &str); 4] = [
    ("none", "Без сжатия"),
    ("low", "Низкое"),
    ("normal", "Обычное"),
    ("high", "Высокое"),
];

fn tex_preset_label(value: &str) -> &'static str {
    TEX_PRESETS
        .iter()
        .find(|(k, _)| *k == value)
        .map_or("albedo", |(_, label)| *label)
}

fn tex_option_label<'a>(value: &'a str, table: &'a [(&'a str, &'a str)]) -> &'a str {
    table
        .iter()
        .find(|(k, _)| *k == value)
        .map_or(value, |(_, label)| *label)
}

/// Крупное превью текстуры с маской каналов (кэш по rel+маске).
fn texture_params_preview(ui: &mut egui::Ui, session: &mut EditorSession, rel: &str) {
    let mask = session.browser.tex_channels;
    let cached = session
        .browser
        .params_tex
        .as_ref()
        .filter(|(cached_rel, cached_mask, _)| cached_rel == rel && *cached_mask == mask)
        .map(|(_, _, h)| (h.size()[0] as f32, h.size()[1] as f32, h.id()));
    let (w, h, tex_id) = match cached {
        Some(data) => data,
        None => {
            let image = crate::texture_import::load_texture_for_library(&format!("{ROOT}/{rel}"))
                .ok()
                .map(|(rgba, w, h, _)| {
                    let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 256);
                    let masked = apply_channel_mask(&bytes, mask);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &masked)
                })
                .unwrap_or_else(|| egui::ColorImage::new([8, 8], vec![Color32::DARK_GRAY; 64]));
            let handle = ui.ctx().load_texture(
                format!("params:{rel}"),
                image,
                egui::TextureOptions::NEAREST,
            );
            let (w, h) = (handle.size()[0] as f32, handle.size()[1] as f32);
            let tex_id = handle.id();
            session.browser.params_tex = Some((rel.to_string(), mask, handle));
            (w, h, tex_id)
        }
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 110.0), egui::Sense::hover());
    paint_image(ui.painter(), rect, tex_id, w, h);
}

/// Пятиконечная звезда (избранное) — рисованная, без глифов шрифта.
fn paint_star(p: &egui::Painter, rect: Rect, filled: bool) {
    let c = rect.center();
    let (ro, ri) = (rect.height() * 0.5, rect.height() * 0.2);
    let mut pts = Vec::with_capacity(10);
    for i in 0..10 {
        let angle = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 10.0;
        let r = if i % 2 == 0 { ro } else { ri };
        pts.push(egui::pos2(c.x + angle.cos() * r, c.y + angle.sin() * r));
    }
    let color = if filled { FOLDER_COLOR } else { GHOST };
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// Лупа (сохранённый поиск) — рисованная.
fn paint_magnifier(p: &egui::Painter, rect: Rect) {
    let c = egui::pos2(rect.left() + 5.0, rect.top() + 5.0);
    p.circle_stroke(c, 4.0, Stroke::new(1.5, GHOST));
    p.line_segment(
        [
            egui::pos2(c.x + 3.0, c.y + 3.0),
            egui::pos2(rect.right(), rect.bottom()),
        ],
        Stroke::new(1.5, GHOST),
    );
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// DnD текстуры в шейдер-граф: поверхность живого холста (окно/док),
    /// над которой drop_payload груз не съедает. Закрытый редактор, а также
    /// .gsm/.gmat (холста snarl там нет — груз отдаётся обычному пути).
    #[test]
    fn sg_canvas_surface_only_when_graph_editing() {
        let rect = egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(300.0, 200.0));
        let mut session = crate::editor::test_session();
        // Закрыт — нет поверхности.
        assert!(sg_canvas_surface(&session).is_none());
        // Док с .gsg — rect дока прошлого кадра.
        session.shader_editor_open = true;
        session.shader_editor_docked = true;
        session.shader_editing = Some("shader_graphs/tile_blend.gsg".into());
        session.shader_panel.dock_rect = Some(rect);
        assert_eq!(sg_canvas_surface(&session), Some(rect));
        // .gsm — редактора графа на экране нет.
        session.shader_editing = Some("materials/m.gsm".into());
        assert!(sg_canvas_surface(&session).is_none());
        // Плавающее окно — rect из настроек по заголовку «Шейдер-граф — имя».
        session.shader_editing = Some(String::new());
        session.shader_editor_docked = false;
        session.shader_panel.dock_rect = None;
        session.shader_panel.name = "blank".into();
        session.capture_float_rect(
            &format!("{} — {}", crate::editor::WIN_SHADER_GRAPH, "blank"),
            rect,
        );
        assert_eq!(sg_canvas_surface(&session), Some(rect));
    }

    /// Клик по тайлу: без модификаторов — одиночный выбор (мультиселект
    /// сбрасывается), Ctrl — тогл (якорь не трогаем), Shift — диапазон от
    /// якоря по `order` в обе стороны; ключ вне порядка — запасной
    /// одиночный выбор.
    #[test]
    fn click_select_plain_ctrl_shift() {
        let mut b = Browser::default();
        b.order = vec!["a".into(), "b".into(), "c".into(), "d".into()];

        b.click_select("b", false, false);
        assert_eq!(b.selected.as_deref(), Some("b"));
        assert!(b.selected_extra.is_empty());

        // Ctrl: тогл добавляет и снимает; якорь игнорируется.
        b.click_select("c", true, false);
        assert_eq!(b.selected_extra, vec!["c"]);
        b.click_select("b", true, false);
        assert_eq!(b.selected_extra, vec!["c"], "якорь не в extras");
        b.click_select("c", true, false);
        assert!(b.selected_extra.is_empty());

        // Shift: диапазон от якоря b до d → extras [c, d] (якорь не входит).
        b.click_select("d", false, true);
        assert_eq!(b.selected.as_deref(), Some("b"), "якорь прежний");
        assert_eq!(b.selected_extra, vec!["c", "d"]);

        // Обратный диапазон: обычный клик по d (новый якорь), затем
        // shift-клик на a → range [a..d] минус якорь = [a, b, c].
        b.click_select("d", false, false);
        b.click_select("a", false, true);
        assert_eq!(b.selected_extra, vec!["a", "b", "c"]);

        // Диапазон ЗАМЕНЯет extras, а не дополняет: якорь d → shift на c.
        b.click_select("c", false, true);
        assert_eq!(b.selected_extra, vec!["c"]);

        // Ключ вне порядка (протухший листинг) — запасной одиночный выбор.
        b.click_select("zzz", false, true);
        assert_eq!(b.selected.as_deref(), Some("zzz"));
        assert!(b.selected_extra.is_empty());
    }

    /// Порядок тайлов для Shift-диапазона: листинг как есть (папки/файлы
    /// уже отсортированы scan_dir), меш без кэша имён — один ключ
    /// «file:rel», «Встроенные» — три процедурных ключа.
    #[test]
    fn rebuild_order_listing_and_builtin() {
        let mut b = Browser::default();
        b.listing = Some(vec![
            AssetEntry::new("b".into(), "meshes/b.gltf".into(), AssetKind::Mesh, None),
            AssetEntry::new("a".into(), "textures/a.png".into(), AssetKind::Texture, None),
        ]);
        b.rebuild_order();
        // meshes/b.gltf нет на диске → имена пустые → один тайл-заглушка.
        assert_eq!(b.order, vec!["file:meshes/b.gltf", "textures/a.png"]);

        let mut b = Browser::default();
        b.cwd = BUILTIN_REL.to_string();
        b.rebuild_order();
        assert_eq!(b.order, vec!["plane", "cube", "sphere"]);
    }

    /// Предикат видимости LOD-линии (49b-UI): уровни 1..n скрыты свёрнутой
    /// группой, голова `_LOD0` и «немarked»-имена видны всегда. Тот же
    /// предикат качает и отрисовку, и rebuild_order.
    #[test]
    fn mesh_line_visible_lod_collapse() {
        let names = vec!["Rock_LOD0".to_string(), "Rock_LOD1".to_string(), "Tree".to_string()];
        let mut lod = std::collections::HashSet::new();
        assert!(mesh_line_visible(&names, "m.gltf", "Rock_LOD0", &lod));
        assert!(!mesh_line_visible(&names, "m.gltf", "Rock_LOD1", &lod));
        assert!(mesh_line_visible(&names, "m.gltf", "Tree", &lod));
        lod.insert("m.gltf#Rock".to_string());
        assert!(mesh_line_visible(&names, "m.gltf", "Rock_LOD1", &lod));
    }

    /// Драг тайла из выделения несёт всё выделение во вьюпорт: гружёный
    /// ключ первым, затем якорь и extras без дублей; драг тайла вне
    /// выделения — один ключ.
    #[test]
    fn spawn_drag_keys_from_selection() {
        let mut b = Browser::default();
        b.order = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        b.select_single("a");
        b.click_select("c", false, true);
        assert_eq!(b.selected_extra, vec!["b", "c"]);

        // Гружёный из extras: пачка = он, якорь, остальные extras.
        assert_eq!(b.spawn_drag_keys("b"), vec!["b", "a", "c"]);
        // Гружёный якорь: пачка = он + extras.
        assert_eq!(b.spawn_drag_keys("a"), vec!["a", "b", "c"]);
        // Вне выделения: один ключ.
        assert_eq!(b.spawn_drag_keys("zzz"), vec!["zzz"]);
    }

    /// delete_targets: дедуп «file:rel#имя» ↔ «file:rel», union якоря и
    /// extras, отсев встроенных примитивов и ключей, которых нет на диске;
    /// папка — голый rel без точки, is_dir по диску.
    #[test]
    fn delete_targets_rules() {
        let tmp = TempDir::new("del_targets");
        let root = tmp.0.clone();
        std::fs::create_dir_all(root.join("packs/deep")).unwrap();
        std::fs::write(root.join("packs/a.png"), b"x").unwrap();
        std::fs::write(root.join("b.png"), b"x").unwrap();

        let mut b = Browser::default();
        b.selected = Some("file:packs/a.png#Quad".to_string());
        b.selected_extra = vec![
            "file:packs/a.png".to_string(), // дубль после нормализации
            "b.png".to_string(),
            "cube".to_string(),      // встроенный примитив — нет на диске
            "ghost.png".to_string(), // протухший ключ
        ];
        let mut t = delete_targets(&b, &root);
        t.sort();
        assert_eq!(
            t,
            vec![
                ("b.png".to_string(), false),
                ("packs/a.png".to_string(), false),
            ]
        );
        // Папка: голый rel без точки — is_dir по диску.
        b.selected = Some("packs".to_string());
        b.selected_extra.clear();
        assert_eq!(delete_targets(&b, &root), vec![("packs".to_string(), true)]);
    }

    /// fs_delete_file: файл + .meta + .paint + runtime-файлы уходят с
    /// диска (чужой рантайм в той же корзине уцелевает, пустые корзина
    /// и .runtimes схлопываются); fs_delete_folder — рекурсивно, с .meta
    /// и вложенными .runtimes.
    #[test]
    fn fs_delete_removes_sidecars() {
        let tmp = TempDir::new("fs_delete");
        let root = tmp.0.clone();
        std::fs::create_dir_all(root.join("d/.runtimes/ab")).unwrap();
        std::fs::write(root.join("d/x.png"), b"x").unwrap();
        std::fs::write(root.join("d/x.png.meta"), b"m").unwrap();
        std::fs::write(root.join("d/.runtimes/ab/junk.gem"), b"r").unwrap();

        std::fs::write(root.join("y.png"), b"x").unwrap();
        crate::asset_ids::ensure_uid(&root.join("y.png"), crate::asset_ids::MetaKind::Texture);
        let uid = crate::asset_ids::read_meta(&root.join("y.png")).unwrap().uid;
        let bucket = root
            .join(".runtimes")
            .join(format!("{:02x}", (uid >> 56) as u8));
        std::fs::create_dir_all(&bucket).unwrap();
        std::fs::write(bucket.join(format!("{uid:016x}.gtex")), b"r").unwrap();
        std::fs::write(bucket.join(format!("{uid:016x}_deadbeef.gem")), b"r").unwrap();
        // Чужой рантайм (другой uid, соседняя корзина) — обязан уцелеть.
        let foreign_bucket = root.join(".runtimes").join("cd");
        std::fs::create_dir_all(&foreign_bucket).unwrap();
        std::fs::write(foreign_bucket.join("cd00000000000000_1.gem"), b"r").unwrap();
        std::fs::write(root.join("y.png.paint"), b"p").unwrap();

        fs_delete_file(&root, "y.png").unwrap();
        assert!(!root.join("y.png").exists());
        assert!(!root.join("y.png.meta").exists());
        assert!(!root.join("y.png.paint").exists());
        assert!(!bucket.join(format!("{uid:016x}.gtex")).exists());
        assert!(!bucket.join(format!("{uid:016x}_deadbeef.gem")).exists());
        assert!(!bucket.exists(), "наша корзина схлопнулась");
        assert!(
            foreign_bucket.join("cd00000000000000_1.gem").exists(),
            "чужой uid не трогаем"
        );
        assert!(
            root.join(".runtimes").exists(),
            "чужая корзина держит .runtimes"
        );

        fs_delete_folder(&root, "d").unwrap();
        assert!(!root.join("d").exists());
    }

    /// purge_deleted: выделение/раскрытие/избранное/cwd чистятся под
    /// удалённые файлы и папки (папки — с префиксом); вернул true —
    /// избранное менялось.
    #[test]
    fn purge_deleted_cleans_state() {
        let mut b = Browser::default();
        b.selected = Some("file:packs/a.png#Quad".to_string());
        b.selected_extra = vec!["packs/b.png".to_string(), "other.png".to_string()];
        b.expanded.insert("packs".to_string());
        b.expanded.insert("packs/deep".to_string());
        b.expanded.insert("keep".to_string());
        b.lod_expanded.insert("packs/a.png#Quad".to_string());
        b.lod_expanded.insert("keep.glb#Base".to_string());
        b.settings.favorite_folders = vec!["packs".to_string(), "keep".to_string()];
        b.settings.favorite_assets = vec!["packs/a.png".to_string(), "other.png".to_string()];
        b.cwd = "packs/deep".to_string();

        let changed = b.purge_deleted(&[("packs".to_string(), true), ("other.png".to_string(), false)]);

        assert!(changed, "избранное менялось — ждём true");
        assert_eq!(b.selected, None);
        assert!(b.selected_extra.is_empty());
        assert!(b.expanded.contains("keep"));
        assert!(!b.expanded.contains("packs") && !b.expanded.contains("packs/deep"));
        assert!(!b.lod_expanded.contains("packs/a.png#Quad"));
        assert!(b.lod_expanded.contains("keep.glb#Base"));
        assert_eq!(b.settings.favorite_folders, vec!["keep".to_string()]);
        assert!(b.settings.favorite_assets.is_empty());
        assert_eq!(b.cwd, "");
    }

    /// Страж раскладки: диалог подтверждения удаления виден целиком
    /// (вопрос, цели, кнопки) в доке и плавающем окне браузера.
    #[test]
    fn delete_popup_visible_headless() {
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let mut session = crate::editor::test_session();
        session.browser.open = true;
        session.browser.docked = true;
        session.browser.delete_pending = Some(vec![
            ("textures/grid.png".to_string(), false),
            ("packs".to_string(), true),
        ]);
        // RefsIndex::build не дёргаем (прогон по assets/ не нужен —
        // users_of пуст = «нигде не используется»).
        session.refs_dirty = false;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut run = |world: &mut crate::world::World,
                       session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if session.browser.docked {
                        let _ = super::browser_docked_ui(ui, world, session, &previews);
                    } else {
                        super::browser_float_ui(ui, world, session, &previews);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Док: тоже прогрев — новое egui::Window первым кадром делает
        // sizing-пасс без шейпов (ловушка №3 egui-layout-guard).
        let _ = run(&mut world, &mut session);
        for needle in ["Безвозвратно удалить", "grid.png", "packs", "Удалить", "Отмена"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Плавающее окно: первый прогон — sizing-пасс egui, проверяем второй.
        session.browser.docked = false;
        let _ = run(&mut world, &mut session);
        for needle in ["Безвозвратно удалить", "grid.png", "packs", "Удалить", "Отмена"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "float: «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// ЗОНД иконных режимов: подпись под иконкой во всех трёх видах значков;
    /// печать реального текста подписи (усечение длинных имён).
    #[test]
    fn icon_modes_label_under_icon() {
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        for mode in [ViewMode::LargeIcons, ViewMode::Icons, ViewMode::SmallIcons] {
            let mut session = crate::editor::test_session();
            session.browser.view = mode;
            let mut world = crate::world::World::new();
            let entries = vec![AssetEntry::new(
                "Sponza_очень_длинное_имя.gltf".into(),
                "meshes/Sponza".into(),
                AssetKind::Folder,
                None,
            )];
            let ctx = egui::Context::default();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 400.0),
            ));
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                listing_tiles(
                                    ui,
                                    &mut world,
                                    &mut session,
                                    &previews,
                                    &entries,
                                    false,
                                    "meshes",
                                );
                            });
                        });
                });
            });
            full.textures_delta.clear();
            let texts: Vec<(String, [f32; 2])> = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => {
                        Some((t.galley.job.text.clone(), [t.pos.x, t.pos.y]))
                    }
                    _ => None,
                })
                .collect();
            println!("{mode:?}: {texts:?}");
            let label = texts
                .iter()
                .find(|(t, _)| t.starts_with("Sponza"))
                .unwrap_or_else(|| panic!("{mode:?}: подписи нет: {texts:?}"));
            // Подпись ПОД квадратом иконки: ниже половины высоты ячейки.
            let tile_h = match mode {
                ViewMode::LargeIcons => 124.0,
                ViewMode::SmallIcons => 52.0,
                _ => 92.0,
            };
            assert!(
                label.1[1] >= tile_h - 4.0,
                "{mode:?}: подпись не под иконкой: {:?}",
                label.1
            );
        }
    }

    /// СТРАЖ переноса (сетка как в Godot): значки идут не одной
    /// горизонтальной лентой, а переносятся по строкам. Зонд — y-позиции
    /// подписей: у ленты все подписи делят один y, у переноса y раскладываются
    /// по нескольким строкам. Экран узкий (600px), тайлов больше, чем влезает
    /// в строку; высота экрана берётся с запасом, чтобы все строки попали
    /// в shapes (ниже валика скролла шейпы не обязаны присутствовать).
    /// Ловит оба регреса переноса: both-ScrollArea (ширина бесконечна) и
    /// дочерняя scope-ячейка в wrapped-ряду (wrap-проверку не проходит).
    #[test]
    fn icon_modes_wrap_into_rows_like_godot() {
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let entries: Vec<AssetEntry> = (0..20)
            .map(|i| {
                AssetEntry::new(
                    format!("Wrap_{i:02}.ges"),
                    format!("scenes/Wrap_{i:02}.ges"),
                    AssetKind::Scene,
                    None,
                )
            })
            .collect();
        for mode in [ViewMode::LargeIcons, ViewMode::Icons, ViewMode::SmallIcons] {
            let mut session = crate::editor::test_session();
            session.browser.view = mode;
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(600.0, 1200.0),
            ));
            let mut full = ctx.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .auto_shrink(false)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                listing_tiles(
                                    ui,
                                    &mut world,
                                    &mut session,
                                    &previews,
                                    &entries,
                                    false,
                                    "scenes",
                                );
                            });
                        });
                });
            });
            full.textures_delta.clear();
            let (texts, ys): (Vec<String>, std::collections::BTreeSet<i32>) = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) if t.galley.job.text.starts_with("Wrap_") => {
                        Some((t.galley.job.text.clone(), (t.pos.y * 2.0).round() as i32))
                    }
                    _ => None,
                })
                .fold(Default::default(), |mut acc, (t, y)| {
                    acc.0.push(t);
                    acc.1.insert(y);
                    acc
                });
            assert_eq!(
                texts.len(),
                entries.len(),
                "{mode:?}: не все тайлы в кадре (лента ушла за край?): {texts:?}"
            );
            assert!(
                ys.len() >= 3,
                "{mode:?}: переноса нет — все подписи в одной строке (y: {ys:?})"
            );
        }
    }

    /// Юнит LOD-свёртки (49b-UI): голова — только `_LOD0` с уровнями за
    /// спиной; прячется только член, чья голова есть в списке; регистр
    /// суффикса не важен.
    #[test]
    fn lod_group_helpers_split_heads_and_members() {
        let names: Vec<String> = vec![
            "Tree_LOD0".to_string(),
            "Tree_LOD1".to_string(),
            "Tree_LOD2".to_string(),
            "Rock".to_string(),
            "Bush_LOD1".to_string(),
            "Lone_LOD0".to_string(),
        ];
        assert_eq!(lod_group_head(&names, "Tree_LOD0").as_deref(), Some("Tree"));
        assert_eq!(lod_group_head(&names, "Tree_LOD1"), None);
        assert_eq!(lod_group_head(&names, "Rock"), None);
        assert_eq!(
            lod_group_head(&names, "Lone_LOD0"),
            None,
            "одинокий _LOD0 группы не составляет"
        );
        assert_eq!(
            lod_group_member(&names, "Tree_LOD2").as_deref(),
            Some("Tree")
        );
        assert_eq!(lod_group_member(&names, "Tree_LOD0"), None);
        assert_eq!(lod_group_member(&names, "Rock"), None);
        assert_eq!(
            lod_group_member(&names, "Bush_LOD1"),
            None,
            "уровень без головы не прячется"
        );
        let lower: Vec<String> = vec!["Oak_lod0".to_string(), "Oak_lod1".to_string()];
        assert_eq!(lod_group_head(&lower, "Oak_lod0").as_deref(), Some("Oak"));
        assert_eq!(lod_group_member(&lower, "Oak_lod1").as_deref(), Some("Oak"));
    }

    /// СТРАЖ LOD-свёртки (49b-UI): уровни 1..n группы скрыты по
    /// умолчанию (в кадре — голова `_LOD0` и прочие субмеши), после
    /// раскрытия группы — все уровни. Все шесть видов сетки: стрелка
    /// рисуется в каждом; обрезку клип-ректом ловит отсутствие подписей
    /// в shapes.
    #[test]
    fn lod_groups_collapsed_by_default() {
        let rel = "meshes/trees.gltf";
        let entries = vec![AssetEntry::new(
            "trees.gltf".into(),
            rel.into(),
            AssetKind::Mesh,
            None,
        )];
        let names: Vec<String> = ["Tree_LOD0", "Tree_LOD1", "Tree_LOD2", "Rock"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        for mode in [
            ViewMode::LargeIcons,
            ViewMode::Icons,
            ViewMode::SmallIcons,
            ViewMode::List,
            ViewMode::Tiles,
            ViewMode::Details,
        ] {
            let mut session = crate::editor::test_session();
            session.browser.view = mode;
            session
                .browser
                .mesh_names
                .insert(rel.to_string(), names.clone());
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            let run = |session: &mut crate::editor::EditorSession,
                       world: &mut crate::world::World|
             -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink(false)
                            .show(ui, |ui| match mode {
                                ViewMode::List | ViewMode::Details => {
                                    ui.vertical(|ui| {
                                        listing_tiles(
                                            ui, world, session, &previews, &entries, false,
                                            "meshes",
                                        )
                                    });
                                }
                                _ => {
                                    ui.horizontal_wrapped(|ui| {
                                        listing_tiles(
                                            ui, world, session, &previews, &entries, false,
                                            "meshes",
                                        )
                                    });
                                }
                            });
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };

            let texts = run(&mut session, &mut world);
            let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
            assert!(has("Tree_LOD0"), "{mode:?}: головы нет: {texts:?}");
            assert!(
                !has("Tree_LOD1"),
                "{mode:?}: LOD1 виден свёрнутым: {texts:?}"
            );
            assert!(
                !has("Tree_LOD2"),
                "{mode:?}: LOD2 виден свёрнутым: {texts:?}"
            );
            assert!(
                has("Rock"),
                "{mode:?}: посторонний субмеш пропал: {texts:?}"
            );

            session.browser.lod_expanded.insert(format!("{rel}#Tree"));
            let texts = run(&mut session, &mut world);
            let has = |needle: &str| texts.iter().any(|t| t.contains(needle));
            for needle in ["Tree_LOD0", "Tree_LOD1", "Tree_LOD2", "Rock"] {
                assert!(
                    has(needle),
                    "{mode:?}: после раскрытия нет «{needle}»: {texts:?}"
                );
            }
        }
    }

    /// СТРАЖ (импорт текстур): панель ⚙ у выделенной текстуры показывает
    /// «Настройки импорта» (пресет/мипы/сжатие). Файл-заглушка не существует
    /// — превью серое, но секция настроек от рендера превью не зависит.
    #[test]
    fn texture_params_show_import_settings() {
        let mut session = crate::editor::test_session();
        session.browser.params_open = true;
        session.browser.select_single("textures/нет_такой.png");
        let mut world = crate::world::World::new();
        let previews: PreviewStore =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(420.0, 1400.0),
        ));
        let mut full = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                params_ui(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t == "Настройки импорта"),
            "секции настроек импорта нет: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t.contains("Пресет")),
            "строки «Пресет» нет: {texts:?}"
        );
        assert!(
            texts.iter().any(|t| t == "Каналы"),
            "блока каналов нет: {texts:?}"
        );
        // КОНТРАКТ ЗАПИСИ: блок обязан перезаписать черновик сессии текущим
        // st каждый кадр — иначе правки виджетов умирают в конце кадра
        // (регрессия «в настройках ничего нельзя изменить»).
        let (draft_rel, draft) = session
            .browser
            .tex_draft
            .clone()
            .expect("черновик не записан после кадра");
        assert_eq!(draft_rel, "textures/нет_такой.png");
        assert_eq!(draft.preset(), crate::texture_import::TexPreset::Albedo);

        // Правка переживает кадры: виджеты пишут в черновик сессии —
        // на следующем кадре показан он, а не значение из .meta.
        session.browser.tex_draft = Some((
            "textures/нет_такой.png".into(),
            crate::texture_import::TextureSettings {
                preset: "normal".into(),
                ..Default::default()
            },
        ));
        let mut full = ctx.run_ui(raw.clone(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                params_ui(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
        let texts: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("Normal (нормаль)")),
            "черновик не пережил кадр (кнопки нельзя изменить): {texts:?}"
        );
    }

    /// Уникальная временная папка, удаляется при выходе (без внешних
    /// зависимостей).
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "graphon_cb_test_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Классификация: ассеты узнаваются, служебные файлы скрыты.
    #[test]
    fn classify_by_extension() {
        assert_eq!(classify("crystal.gltf"), Some(AssetKind::Mesh));
        assert_eq!(
            classify("w.wav"),
            Some(AssetKind::Sound),
            "WAV — звук (11d)"
        );
        // Сжатые форматы (37a) — тоже звук.
        assert_eq!(classify("s.ogg"), Some(AssetKind::Sound));
        assert_eq!(classify("s.mp3"), Some(AssetKind::Sound));
        assert_eq!(classify("s.flac"), Some(AssetKind::Sound));
        assert_eq!(subdir_of(AssetKind::Sound), "sounds");
        assert_eq!(classify("fade.gecv"), Some(AssetKind::Curve));
        assert_eq!(subdir_of(AssetKind::Curve), "curves");
        assert_eq!(classify("default.geim"), Some(AssetKind::InputMap));
        assert_eq!(subdir_of(AssetKind::InputMap), "input");
        assert_eq!(classify("idle.genla"), Some(AssetKind::NlaComposition));
        assert_eq!(subdir_of(AssetKind::NlaComposition), "anims");
        assert_eq!(classify("MODEL.GLB"), Some(AssetKind::Mesh));
        assert_eq!(classify("run.gean"), Some(AssetKind::AnimationClip));
        assert_eq!(
            classify("scene.blend"),
            Some(AssetKind::Mesh),
            ".blend — меш (7c)"
        );
        assert_eq!(classify("Scene.BLEND"), Some(AssetKind::Mesh));
        assert_eq!(classify("grid.png"), Some(AssetKind::Texture));
        assert_eq!(classify("demo.ges"), Some(AssetKind::Scene));
        assert_eq!(
            classify("box.gesp"),
            Some(AssetKind::Prefab),
            "префаб — свой тип (14b спавн)"
        );
        assert_eq!(
            classify("fox.gem"),
            Some(AssetKind::Mesh),
            "нативный меш — тайл без раскрытия"
        );
        assert_eq!(classify("FOX.GEM"), Some(AssetKind::Mesh));
        assert_eq!(
            classify("fox.gesk"),
            Some(AssetKind::Skeleton),
            "скелет — свой тип (16c)"
        );
        assert_eq!(
            subdir_of(AssetKind::Skeleton),
            "meshes",
            ".gesk живёт рядом с мешами"
        );
        assert_eq!(
            classify("my.wgsl"),
            Some(AssetKind::ShaderCode),
            "исходник шейдера — «Импорт как граф» (SG14b)"
        );
        assert_eq!(subdir_of(AssetKind::ShaderCode), "shader_graphs");
        assert_eq!(classify("demo.ron"), None, "формат RON выведен (14a)");
        assert_eq!(classify("box.ges.meta"), None, "sidecar реестра скрыт");
        assert_eq!(classify("crystal.bin"), None);
        assert_eq!(classify("notes.txt"), None);
        assert_eq!(classify("noext"), None);
    }

    /// Определение .blend по расширению (диспетчер импорта).
    #[test]
    fn blend_detection_by_extension() {
        assert!(is_blend(Path::new("a/x.blend")));
        assert!(is_blend(Path::new("x.BLEND")));
        assert!(!is_blend(Path::new("x.glb")));
        assert!(!is_blend(Path::new("x.gltf")));
        assert!(!is_blend(Path::new("noext")));
    }

    /// Подкаталог импорта по типу.
    #[test]
    fn subdir_matches_kind() {
        assert_eq!(subdir_of(AssetKind::Mesh), "meshes");
        assert_eq!(subdir_of(AssetKind::Texture), "textures");
        assert_eq!(subdir_of(AssetKind::Scene), "scenes");
        assert_eq!(subdir_of(AssetKind::Prefab), "prefabs");
    }

    /// Листинг: папки перед файлами, алфавит, служебные скрыты, пути rel.
    #[test]
    fn scan_dir_sorts_and_hides() {
        let t = TempDir::new("scan");
        let root = t.0.clone();
        std::fs::write(root.join("b_texture.png"), b"x").unwrap();
        std::fs::write(root.join("a_scene.ges"), b"x").unwrap();
        std::fs::write(root.join("mesh.bin"), b"x").unwrap();
        std::fs::write(root.join(".hidden.png"), b"x").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();

        let entries = scan_dir(&root, "");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        // Папка первая, затем файлы по алфавиту; .bin и .hidden не видны.
        assert_eq!(names, vec!["sub", "a_scene.ges", "b_texture.png"]);
        assert_eq!(entries[0].kind, AssetKind::Folder);
        assert_eq!(entries[1].kind, AssetKind::Scene);
        assert_eq!(entries[2].rel, "b_texture.png");
    }

    /// Поиск: рекурсивный, без папок, по подстроке без регистра.
    #[test]
    fn search_walks_tree() {
        let t = TempDir::new("search");
        let root = t.0.clone();
        std::fs::create_dir_all(root.join("meshes")).unwrap();
        std::fs::write(root.join("meshes/Crystal.glb"), b"x").unwrap();
        std::fs::write(root.join("grid.png"), b"x").unwrap();
        std::fs::write(root.join("other.ges"), b"x").unwrap();

        let hit = search_all(&root, "crys");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].rel, "meshes/Crystal.glb");
        assert_eq!(search_all(&root, "PNG").len(), 1);
        assert_eq!(search_all(&root, "нет_такого").len(), 0);
    }

    /// Родитель/последний сегмент rel-пути.
    #[test]
    fn rel_path_segments() {
        assert_eq!(parent_of("meshes/crystal.gltf"), "meshes");
        assert_eq!(parent_of("meshes/nested/c.glb"), "meshes/nested");
        assert_eq!(parent_of("top.ges"), "");
        assert_eq!(last_seg("meshes/crystal.gltf"), "crystal.gltf");
        assert_eq!(last_seg("top.ges"), "top.ges");
    }

    /// Имена мешей glTF: тестовый кристалл (бин glbin) — один меш «Crystal»;
    /// нечитаемый файл даёт пустой список.
    #[test]
    fn mesh_names_of_gltf() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let crystal = repo.join(ROOT).join("meshes/crystal.gltf");
        if crystal.exists() {
            assert_eq!(read_mesh_names(&crystal), vec!["Crystal"]);
        }
        assert!(read_mesh_names(&repo.join("нет_такого_файла.gltf")).is_empty());
    }

    /// Даунсемпл: малые изображения не трогаются, большие вписываются в
    /// квадрат с сохранением пропорций; значения сэмплов предсказуемы.
    #[test]
    fn downsample_fits_and_preserves_aspect() {
        let (bytes, w, h) = downsample_rgba(&[10u8; 16], 2, 2, 128);
        assert_eq!((w, h, bytes.len()), (2, 2, 16)); // малое — как было

        // 512×256 → вписывается в 128: 128×64.
        let src = vec![200u8; 512 * 256 * 4];
        let (bytes, w, h) = downsample_rgba(&src, 512, 256, 128);
        assert_eq!((w, h), (128, 64));
        assert_eq!(bytes.len(), 128 * 64 * 4);
        assert!(bytes.iter().all(|&b| b == 200));

        // Портретная ориентация: 256×512 → 64×128.
        let src = vec![7u8; 256 * 512 * 4];
        assert_eq!(
            downsample_rgba(&src, 256, 512, 128),
            (vec![7u8; 64 * 128 * 4], 64, 128)
        );

        // Значения: 4×4 → 2×2 (scale 0.5) сэмплит пиксели (1|3, 1|3).
        // Красим квадранты 2×2: R, G / B, W — сэмплы попадают в центр.
        let mut px = vec![0u8; 4 * 4 * 4];
        let put = |px: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
            px[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].copy_from_slice(&c);
        };
        let fill = |px: &mut [u8], qx: usize, qy: usize, c: [u8; 4]| {
            for y in qy * 2..qy * 2 + 2 {
                for x in qx * 2..qx * 2 + 2 {
                    put(px, x, y, c);
                }
            }
        };
        fill(&mut px, 0, 0, [255, 0, 0, 255]);
        fill(&mut px, 1, 0, [0, 255, 0, 255]);
        fill(&mut px, 0, 1, [0, 0, 255, 255]);
        fill(&mut px, 1, 1, [255, 255, 255, 255]);
        let (bytes, w, h) = downsample_rgba(&px, 4, 4, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);
        assert_eq!(&bytes[4..8], &[0, 255, 0, 255]);
        assert_eq!(&bytes[8..12], &[0, 0, 255, 255]);
        assert_eq!(&bytes[12..16], &[255, 255, 255, 255]);
    }

    /// unique_dest не затирает: вторая копия получает суффикс _1.
    #[test]
    fn unique_dest_avoids_clobber() {
        let t = TempDir::new("dest");
        let dir = t.0.clone();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a.png"));
        std::fs::write(dir.join("a.png"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a_1.png"));
        std::fs::write(dir.join("a_1.png"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a_2.png"));
        assert_eq!(unique_dest(&dir, "b.ges"), dir.join("b.ges"));
    }

    /// Фильтр типов (этап 15e): default пропускает всё, выключение типа
    /// режет только его; сериализация имён туда-обратно.
    #[test]
    fn kind_filters_round_trip() {
        let mut f = KindFilters::default();
        assert!(!f.any_off());
        assert!(f.allows(AssetKind::Mesh) && f.allows(AssetKind::Sound));
        f.mesh = false;
        assert!(f.any_off());
        assert!(!f.allows(AssetKind::Mesh));
        assert!(f.allows(AssetKind::Folder), "папки не фильтруются");

        let names = f.enabled_names();
        assert!(!names.contains(&"Mesh".to_string()));
        let mut restored = KindFilters::default();
        restored.set_from_names(&names);
        assert_eq!(
            restored.mesh, f.mesh,
            "выключенный тип восстановлен выключенным"
        );
        assert!(restored.texture && !restored.mesh);
        // Пустой список = все типы.
        let mut all = KindFilters::default();
        all.mesh = false;
        all.set_from_names(&[]);
        assert!(all.mesh, "пустой список имён включает всё");
    }

    /// Маска каналов (этап 15e): один канал — grayscale, выключенный RGB —
    /// ноль, выключенная альфа — 255, всё выключено — тёмная заглушка.
    #[test]
    fn channel_mask_semantics() {
        let px = [10u8, 200, 30, 128];
        // Только R: серый из R, непрозрачно.
        assert_eq!(
            apply_channel_mask(&px, [true, false, false, false]),
            vec![10, 10, 10, 255]
        );
        // Только A: серый из альфы.
        assert_eq!(
            apply_channel_mask(&px, [false, false, false, true]),
            vec![128, 128, 128, 255]
        );
        // R+B, альфа выключена: каналы G=0, альфа 255.
        assert_eq!(
            apply_channel_mask(&px, [true, false, true, false]),
            vec![10, 0, 30, 255]
        );
        // Всё выключено: заглушка.
        assert_eq!(apply_channel_mask(&px, [false; 4]), vec![40, 40, 40, 255]);
        // Всё включено: без изменений.
        assert_eq!(apply_channel_mask(&px, [true; 4]), vec![10, 200, 30, 128]);
    }

    /// rel из ключа выделения: file-ключи и голые пути — да, процедурные
    /// и папки — нет.
    #[test]
    fn rel_from_key_rules() {
        assert_eq!(
            rel_from_key("file:meshes/x.glb#Body"),
            Some("meshes/x.glb".into())
        );
        assert_eq!(rel_from_key("meshes/x.glb"), Some("meshes/x.glb".into()));
        assert_eq!(
            rel_from_key("textures/grid.png"),
            Some("textures/grid.png".into())
        );
        assert_eq!(rel_from_key("cube"), None, "процедурный меш");
        assert_eq!(rel_from_key("meshes"), None, "папка без расширения");
    }

    /// Возраст и размер — человекочитаемые строки без паники.
    #[test]
    fn human_strings() {
        assert_eq!(age_string(0).contains("дн"), true, "давно — дни");
        assert_eq!(size_string(500), "500 Б");
        assert_eq!(size_string(2048), "2.0 КБ");
        assert_eq!(size_string(3 * 1024 * 1024), "3.0 МБ");
    }

    /// Дата из секунд эпохи (UTC-часть конверсии, без зоны).
    #[test]
    fn civil_parts_known_moments() {
        assert_eq!(civil_parts(0), (1970, 1, 1, 0, 0), "начало эпохи");
        assert_eq!(civil_parts(1_700_000_000), (2023, 11, 14, 22, 13));
        assert_eq!(civil_parts(951_782_400), (2000, 2, 29, 0, 0), "високос");
        assert_eq!(
            civil_parts(86_399),
            (1970, 1, 1, 23, 59),
            "конец первых суток"
        );
    }

    /// Режимы отображения: ключ стабилен, неизвестный ключ — обычные значки.
    #[test]
    fn view_mode_keys_round_trip() {
        for m in ViewMode::ALL {
            assert_eq!(ViewMode::from_key(m.key()), m, "{}", m.key());
        }
        assert_eq!(ViewMode::from_key(""), ViewMode::Icons, "пустой ключ");
        assert_eq!(ViewMode::from_key("мусор"), ViewMode::Icons);
    }

    /// Конвенция имён текстур библиотеки (import_one использует
    /// «assets/<путь>» — как ссылки в сценах .ges).
    #[test]
    fn texture_library_naming_convention() {
        let mut lib = graphon_render::textures::TextureLibrary::with_white_layer();
        let white = [255u8; 2 * 2 * 4];
        let layer = lib.push("assets/textures/test_grid.png".into(), &white, 2, 2);
        assert_eq!(layer, 1, "слой 0 — зарезервированный белый");
        assert_eq!(lib.id_of("assets/textures/test_grid.png"), Some(layer));
        assert_eq!(lib.name_of(layer), "assets/textures/test_grid.png");
    }

    // ─── Перенос и переименование (DB1/DB2) ───────────────────────────

    /// Файл-заглушка с родительскими папками.
    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"data").unwrap();
    }

    /// Перенос файла: файл и sidecar .meta переезжают, uid сохраняется.
    #[test]
    fn fs_move_moves_file_and_meta() {
        let t = TempDir::new("mv_file");
        let root = t.0.clone();
        let src = root.join("meshes/a.glb");
        touch(&src);
        let uid = crate::asset_ids::ensure_uid(&src, crate::asset_ids::MetaKind::Mesh).unwrap();
        let new_rel = fs_move(&root, "meshes/a.glb", "textures").unwrap();
        assert_eq!(new_rel, "textures/a.glb");
        assert!(root.join("textures/a.glb").is_file());
        assert!(!src.exists(), "старый файл ушёл");
        assert!(
            !crate::asset_ids::meta_path_of(&src).exists(),
            "старый .meta ушёл"
        );
        assert_eq!(
            crate::asset_ids::read_meta(&root.join("textures/a.glb"))
                .unwrap()
                .uid,
            uid,
            "uid пережил перенос"
        );
    }

    /// Перенос поверх существующего — ошибка, никто не пострадал.
    #[test]
    fn fs_move_rejects_collision() {
        let t = TempDir::new("mv_clash");
        let root = t.0.clone();
        touch(&root.join("meshes/a.glb"));
        touch(&root.join("textures/a.glb"));
        let err = fs_move(&root, "meshes/a.glb", "textures").unwrap_err();
        assert!(err.contains("уже существует"));
        assert!(root.join("meshes/a.glb").is_file(), "исходник на месте");
        assert!(root.join("textures/a.glb").is_file(), "цель не тронута");
    }

    /// Перенос в свою же папку — no-op.
    #[test]
    fn fs_move_same_dir_is_noop() {
        let t = TempDir::new("mv_noop");
        let root = t.0.clone();
        touch(&root.join("meshes/a.glb"));
        assert_eq!(
            fs_move(&root, "meshes/a.glb", "meshes").unwrap(),
            "meshes/a.glb"
        );
        assert!(root.join("meshes/a.glb").is_file());
    }

    /// Переименование файла в той же папке, .meta следует за файлом;
    /// плохие имена отвергаются.
    #[test]
    fn fs_rename_file_keeps_meta() {
        let t = TempDir::new("ren_file");
        let root = t.0.clone();
        let src = root.join("meshes/a.glb");
        touch(&src);
        let uid = crate::asset_ids::ensure_uid(&src, crate::asset_ids::MetaKind::Mesh).unwrap();
        assert_eq!(
            fs_rename(&root, "meshes/a.glb", "b.glb").unwrap(),
            "meshes/b.glb"
        );
        assert!(root.join("meshes/b.glb").is_file());
        assert_eq!(
            crate::asset_ids::read_meta(&root.join("meshes/b.glb"))
                .unwrap()
                .uid,
            uid
        );
        assert!(!crate::asset_ids::meta_path_of(&src).exists());
        assert!(
            fs_rename(&root, "meshes/b.glb", "sub/b.glb").is_err(),
            "слэш в имени"
        );
        assert!(
            fs_rename(&root, "meshes/b.glb", ".meta").is_err(),
            "скрытое имя"
        );
        assert!(fs_rename(&root, "meshes/b.glb", "").is_err(), "пустое имя");
    }

    /// Переименование папки: дети (и их .meta) уезжают вместе с каталогом.
    #[test]
    fn fs_rename_dir_moves_children() {
        let t = TempDir::new("ren_dir");
        let root = t.0.clone();
        let child = root.join("pack/x.glb");
        touch(&child);
        crate::asset_ids::ensure_uid(&child, crate::asset_ids::MetaKind::Mesh);
        touch(&root.join("pack/sub/y.png"));
        assert_eq!(fs_rename_dir(&root, "pack", "bag").unwrap(), "bag");
        assert!(root.join("bag/x.glb").is_file());
        assert!(root.join("bag/sub/y.png").is_file());
        assert!(
            crate::asset_ids::meta_path_of(&root.join("bag/x.glb")).is_file(),
            ".meta уехал вместе с папкой"
        );
        assert!(!root.join("pack").exists());
        // Занятое имя и плохое имя — ошибки.
        touch(&root.join("bag2/f.txt"));
        assert!(fs_rename_dir(&root, "bag", "bag2").is_err());
        assert!(fs_rename_dir(&root, "bag", "..").is_err());
    }

    /// Свежий runtime-GLB конверсии .blend переезжает вместе с source
    /// (иначе .blend конвертировался бы заново).
    #[test]
    fn fs_move_relocates_fresh_runtime_glb() {
        let t = TempDir::new("mv_runtime");
        let root = t.0.clone();
        let src = root.join("meshes/x.blend");
        touch(&src);
        let rec = crate::asset_ids::refresh_meta(&src, crate::asset_ids::MetaKind::Mesh)
            .unwrap()
            .record;
        crate::asset_ids::set_runtime_hash(&src, rec.hash.unwrap());
        // Путь runtime-кэша (blend.rs): <папка>/.runtimes/<2hex uid>/<uid>.glb.
        let rt_dir = src
            .parent()
            .unwrap()
            .join(".runtimes")
            .join(format!("{:02x}", (rec.uid >> 56) as u8));
        std::fs::create_dir_all(&rt_dir).unwrap();
        let rt = rt_dir.join(format!("{:016x}.glb", rec.uid));
        std::fs::write(&rt, b"glb").unwrap();
        assert_eq!(
            crate::blend::fresh_runtime_glb(&src).map(|p| p == rt),
            Some(true),
            "runtime свежий до переноса"
        );
        let new_src = root.join(fs_move(&root, "meshes/x.blend", "packs").unwrap());
        let new_rt =
            crate::blend::fresh_runtime_glb(&new_src).expect("runtime свеж и на новом месте");
        assert!(new_rt.starts_with(new_src.parent().unwrap().join(".runtimes")));
        assert_eq!(
            new_rt.file_name(),
            rt.file_name(),
            "тот же файл кэша, в .runtimes новой папки"
        );
    }

    /// «Новая папка»: свободное имя с суффиксом, вложенность.
    #[test]
    fn new_folder_picks_free_name() {
        let t = TempDir::new("new_dir");
        let root = t.0.clone();
        assert_eq!(new_folder_at(&root, ""), "Новая папка");
        assert!(root.join("Новая папка").is_dir());
        assert_eq!(new_folder_at(&root, ""), "Новая папка (2)");
        assert_eq!(
            new_folder_at(&root, "Новая папка"),
            "Новая папка/Новая папка"
        );
    }

    /// Копия импорта в указанную папку (дроп из проводника): файл + .meta,
    /// коллизия → уникальный суффикс, нераспознанный тип — None.
    #[test]
    fn import_copy_into_given_folder() {
        let t = TempDir::new("imp_copy");
        let root = t.0.clone();
        let src = t.0.join("good.png");
        std::fs::write(&src, b"png").unwrap();
        let (dest, rel, kind) = import_copy(&root, &src, Some("custom")).unwrap();
        assert_eq!(rel, "custom/good.png");
        assert_eq!(kind, AssetKind::Texture);
        assert!(dest.is_file());
        assert!(crate::asset_ids::read_meta(&dest).is_some(), ".meta создан");
        let (_, rel2, _) = import_copy(&root, &src, Some("custom")).unwrap();
        assert_eq!(rel2, "custom/good_1.png", "коллизия — суффикс");
        let txt = t.0.join("note.txt");
        std::fs::write(&txt, b"x").unwrap();
        assert!(
            import_copy(&root, &txt, Some("custom")).is_none(),
            "тип не распознан"
        );
    }
}

#[cfg(test)]
pub(crate) mod sg22i_material_files {
    use super::*;

    /// Сериализация cwd-тестов: with_cwd меняет каталог ПРОЦЕССА — без
    /// замка параллельные тесты (в т.ч. GUI с World::new) ловят чужой cwd.
    pub(crate) static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    struct Cwd(PathBuf);
    impl Drop for Cwd {
        fn drop(&mut self) {
            let _ = std::env::set_current_dir(&self.0);
        }
    }

    fn with_cwd<T>(root: &Path, f: impl FnOnce() -> T) -> T {
        // Замок (заявлен выше): параллельные cwd-тесты ловили бы чужой
        // cwd; отравление не каскадим — упавший тест не ломает соседей.
        // Вложенных with_cwd нет: каждый тест входит один раз, внешние
        // _serial на этот замок не берутся (нереентерабельно).
        let _lock = CWD_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(root).unwrap();
        let _guard = Cwd(prev);
        f()
    }

    /// SG22i: дублирование материала копирует .gsg и ретаргнет шейдер
    /// копии на новый граф (как в UE копия материала независима).
    #[test]
    fn sg22i_duplicate_material_copies_graph() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_dup_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // ROOT браузера — «assets» от cwd: макет <temp>/assets/…
        std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
        let gsg_rel = "shader_graphs/rust.gsg";
        let gmat_rel = "shader_graphs/rust.gmat";
        let g = graphon_render::ShaderGraph::new_surface("rust");
        std::fs::write(
            root.join("assets").join(gsg_rel),
            g.to_gsg_string().unwrap(),
        )
        .unwrap();
        let mut mat = crate::graphon_material::GraphonMaterial::new("rust");
        mat.shader = Some(crate::scene::GesRef {
            uid: 0,
            path: gsg_rel.into(),
        });
        mat.roughness = 0.4;
        std::fs::write(
            root.join("assets").join(gmat_rel),
            mat.to_gmat_string().unwrap(),
        )
        .unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            world.load_shader_graph(gsg_rel).unwrap();
            world.load_material_asset(gmat_rel).unwrap();

            let new_rel = duplicate_material(&mut world, &mut session, gmat_rel);
            assert_eq!(new_rel, "shader_graphs/rust_copy.gmat");
            // Копия графа на диске и в мире (новый uid).
            assert!(PathBuf::from(ROOT)
                .join("shader_graphs/rust_copy.gsg")
                .exists());
            let new_gsg_uid = world.shader_uid_of("shader_graphs/rust_copy.gsg");
            assert!(new_gsg_uid.is_some(), "копия .gsg не в мире");
            assert_ne!(
                new_gsg_uid,
                world.shader_uid_of(gsg_rel),
                "uid должен отличаться"
            );
            // Копия .gmat: шейдер → новый граф, имя «… копия», PBR перенесён.
            let text = std::fs::read_to_string(PathBuf::from(ROOT).join(&new_rel)).unwrap();
            let copy = crate::graphon_material::GraphonMaterial::from_gmat_str(&text).unwrap();
            assert_eq!(
                copy.shader.as_ref().unwrap().path,
                "shader_graphs/rust_copy.gsg"
            );
            assert!(copy.name.contains("копия"));
            assert!((copy.roughness - 0.4).abs() < 1e-5);
            // И в мире.
            let new_uid = world
                .material_asset_uid_of(&new_rel)
                .expect("копия .gmat в мире");
            assert!(world.materials.contains_key(&new_uid));
            // Оригинал не тронут: шейдер по-прежнему rust.gsg.
            let orig_text = std::fs::read_to_string(PathBuf::from(ROOT).join(gmat_rel)).unwrap();
            let orig = crate::graphon_material::GraphonMaterial::from_gmat_str(&orig_text).unwrap();
            assert_eq!(orig.shader.as_ref().unwrap().path, gsg_rel);
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    /// SG22i: «Создать материал» в папке — пара .gsg+.gmat, загруженная
    /// в мир; повторный вызов не конфликтует по имени.
    #[test]
    fn sg22i_create_material_pair_in_folder() {
        let root = std::env::temp_dir().join(format!("ge_sg22i_new_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("assets/materials")).unwrap();

        with_cwd(&root, || {
            let mut world = crate::world::World::new();
            let mut session = crate::editor::test_session();
            new_material_pair(
                &mut world,
                &mut session,
                "materials",
                MaterialPreset::Surface,
            );
            let gsg = PathBuf::from(ROOT).join("materials/Новый материал.gsg");
            let gmat = PathBuf::from(ROOT).join("materials/Новый материал.gmat");
            assert!(gsg.exists(), "нет .gsg пары");
            assert!(gmat.exists(), "нет .gmat пары");
            let text = std::fs::read_to_string(&gmat).unwrap();
            let mat = crate::graphon_material::GraphonMaterial::from_gmat_str(&text).unwrap();
            assert_eq!(
                mat.shader.as_ref().unwrap().path,
                "materials/Новый материал.gsg"
            );
            assert!(world
                .material_asset_uid_of("materials/Новый материал.gmat")
                .is_some());
            // Второй вызов — имя (2), без перезаписи.
            new_material_pair(
                &mut world,
                &mut session,
                "materials",
                MaterialPreset::Surface,
            );
            assert!(PathBuf::from(ROOT)
                .join("materials/Новый материал (2).gsg")
                .exists());
        });
        let _ = std::fs::remove_dir_all(&root);
    }
    /// SG17c-хвост: перенос/переименование родительского .gsg переписывает
    /// parent.path в ссылающихся .gsm (файл и мир), резолв по uid цел.
    #[test]
    fn gsm_parent_retargeted_on_parent_rename() {
        use std::path::Path;
        let sandbox =
            std::env::temp_dir().join(format!("graphon_sg17_retarget_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&sandbox);
        std::fs::create_dir_all(sandbox.join("assets/shader_graphs")).unwrap();
        with_cwd(&sandbox, || {
            // Родитель: surface-граф с параметром (как в SG17-инстансах).
            let mut g = graphon_render::ShaderGraph::new_surface("корень");
            use graphon_render::shader_graph::SgParamValue;
            g.params.push(graphon_render::shader_graph::SgParam {
                name: "tint".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
            });
            let parent_rel = "shader_graphs/parent.gsg";
            std::fs::write(format!("assets/{parent_rel}"), g.to_gsg_string().unwrap()).unwrap();
            let mut world = crate::world::World::new();
            let root_uid = world
                .load_shader_graph(parent_rel)
                .expect("родитель грузится");
            // Инстанс-потомок.
            let inst = crate::material_instance::MaterialInstance::new("child", 0, parent_rel);
            let child_rel = "shader_graphs/child.gsm";
            std::fs::write(format!("assets/{child_rel}"), inst.to_gsm_string().unwrap()).unwrap();
            let child_uid = world
                .load_material_instance(child_rel)
                .expect("инстанс грузится");

            // Переименование родителя на диске + ретаргет (индекс строится
            // лениво внутри — как в проде после fs-операции). Sidecar .meta
            // переезжает вместе с файлом — контракт fs_move_rel (14a):
            // uid родителя переживает переименование.
            std::fs::rename(
                format!("assets/{parent_rel}"),
                format!("assets/shader_graphs/moved.gsg"),
            )
            .unwrap();
            std::fs::rename(
                format!("assets/{parent_rel}.meta"),
                format!("assets/shader_graphs/moved.gsg.meta"),
            )
            .unwrap();
            let mut session = crate::editor::test_session();
            session.refs_dirty = true;
            // Файл переписан, мир перезагружен, резолв по uid жив.
            // Свежезаписанные файлы на Windows AV может секунду держать
            // (чтение ловит os error 5 → перезагрузка инстанса warn-ится и
            // в мире остаётся старая запись) — блок повторяется: ретаргет
            // и рескан идемпотентны, перезагрузка доезжает на ретрае.
            let mut failure = String::new();
            for attempt in 0..5 {
                crate::content_browser::retarget_instance_parents_in(
                    Path::new("assets"),
                    &mut world,
                    &mut session,
                    parent_rel,
                    "shader_graphs/moved.gsg",
                    false,
                );
                // Реестр — как в проде: after_fs_change ресканит после
                // ретаргета.
                world.rescan_assets();
                let text = std::fs::read_to_string(format!("assets/{child_rel}")).unwrap();
                let file_ok = text.contains("shader_graphs/moved.gsg");
                if file_ok {
                    // Явная перезагрузка — ретрай того, что в проде делает
                    // вотчер, если ретаргетова перезагрузка не дошла.
                    let _ = world.load_material_instance(child_rel);
                }
                let path_ok = world
                    .material_instances
                    .get(&child_uid)
                    .is_some_and(|inst| inst.parent.path == "shader_graphs/moved.gsg");
                let root_ok = world
                    .resolve_material(child_uid)
                    .is_some_and(|r| r.root_uid == root_uid);
                if file_ok && path_ok && root_ok {
                    failure.clear();
                    break;
                }
                failure =
                    format!("попытка {attempt}: file={file_ok} path={path_ok} root_ok={root_ok}");
                std::thread::sleep(std::time::Duration::from_millis(25 * (attempt + 1)));
            }
            assert!(failure.is_empty(), "{failure}");
        });
    }
}

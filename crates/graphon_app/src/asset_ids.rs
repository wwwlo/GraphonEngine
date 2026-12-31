//! Реестр идентификаторов ассетов (этап 14a) — аналог Godot: у каждого
//! файла ассета есть стабильный 64-битный uid; сцены ссылаются на ассеты
//! парой «uid + путь». Источник истины — sidecar-файл `<файл>.meta`
//! (YAML: uid + тип + отпечаток содержимого) рядом с ассетом, в git он
//! попадает вместе с ассетом. Переименование/перемещение файла не ломает
//! ссылки: uid переживает, устаревший путь в сцене — лишь фолбэк с
//! предупреждением.
//!
//! Этап 15a (ассет-система в духе Unigine): `.meta` дополнен отпечатком
//! содержимого (fnv1a-хэш + размер + mtime) — по нему стартовый скан
//! ([`crate::asset_db`]) и вотчер ловят внешние правки ассетов, а runtime-
//! конверсии (.blend → GLB) проверяют свежесть без запуска Blender. Все
//! новые поля — serde-default: .meta старого формата (только uid) остаётся
//! валидным и добирает поля при первом скане.
//!
//! [`AssetRegistry`] — rebuildable-кэш в памяти: скан дерева assets/ на
//! старте и после импорта (аналог guids.db Unigine, только без бинарного
//! файла — дерево маленькое; бинарный кэш появится, когда скан станет
//! заметным).
//!
//! uid — splitmix64 от наносекунд времени, счётчика и pid: сцене таких id
//! нужно немного, коллизии на практике невозможны (загрузчик сцены всё
//! равно ребиндит дубли).

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::texture_import::TextureSettings;

/// Корень ассетов на диске (единая точка с Content Browser).
pub const ASSETS_ROOT: &str = "assets";

/// Папка runtime-файлов (этап 15b, аналог data/.runtimes Unigine):
/// конверсии source-ассетов (.blend → GLB) с именами-uid. Скрыта точкой
/// в начале имени и исключена изо всех сканов/реестра/браузера.
pub const RUNTIMES_DIR: &str = ".runtimes";

/// Filesystem asset-scan/mutation boundary. Windows junctions/mount points are reparse
/// points even when FileType::is_symlink() is false.
pub(crate) fn is_redirected(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Reject symlinks, Windows reparse points, and special files during scans.
pub(crate) fn asset_scan_metadata(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    (!is_redirected(&meta) && (meta.is_file() || meta.is_dir())).then_some(meta)
}

/// Permission-denied and transient I/O errors are not deletion evidence.
pub(crate) fn asset_file_gone(root: &Path, rel: &str) -> bool {
    match fs::metadata(root.join(rel)) {
        Ok(metadata) => {
            !metadata.is_file() || actual_asset_rel(root, rel).is_some_and(|actual| actual != rel)
        }
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// On case-insensitive NTFS an obsolete spelling still opens the renamed
/// file. The case-preserving final path gives the real directory entries
/// without conflating distinct names on a case-sensitive filesystem.
/// None is not evidence that the file is gone (e.g. transient I/O failure).
pub(crate) fn actual_asset_rel(root: &Path, rel: &str) -> Option<String> {
    #[cfg(windows)]
    {
        let path = checked_index_path(root, rel)?;
        let base = root.canonicalize().ok()?;
        let actual = path.canonicalize().ok()?;
        let actual_rel = actual.strip_prefix(base).ok()?.to_str()?.replace('\\', "/");
        Some(actual_rel)
    }
    #[cfg(not(windows))]
    {
        let _ = root;
        Some(rel.to_string())
    }
}

/// Accept only root-relative regular asset paths. Check every existing component
/// so a direct watcher update cannot enter a junction skipped by the full scan.
/// Missing components are valid because a notification may describe a removal.
pub(crate) fn checked_index_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if !asset_scan_metadata(root)?.is_dir() || rel.is_empty() || rel.contains('\\') {
        return None;
    }
    let mut path = root.to_path_buf();
    for part in rel.split('/') {
        if part.is_empty()
            || part == "."
            || part == ".."
            || part.contains(':')
            || part.eq_ignore_ascii_case(RUNTIMES_DIR)
            || part.eq_ignore_ascii_case(".graphon")
        {
            return None;
        }
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if is_redirected(&meta) || !(meta.is_dir() || meta.is_file()) => return None,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(path)
}

/// Тип ассета в .meta (диагностика и фильтры браузера; резолв не смотрит).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MetaKind {
    Mesh,
    /// Скелет + клипы (.gesk, этап 16c) — ассет-данные без меша.
    Skeleton,
    /// Набор анимационных клипов (.gean, AN1): привязан к скелету ПО ИМЕНИ,
    /// при загрузке скиновых мешей догружается в их SkinAsset. Файл собирает
    /// клипы + события + секции-монтажи + теги + кривые как `Unity .anim`
    /// / `UE5 AnimSequence`.
    AnimationClip,
    Texture,
    Scene,
    Prefab,
    Sound,
    /// Шейдер-граф (.gsg, этап SG5): узловый граф → WGSL.
    ShaderGraph,
    /// Материал-ассет (.gmat, этап 43): полный материал — шейдер
    /// (опционален) + текстура + PBR + параметры; назначается объекту
    /// ссылкой и обновляет всех пользователей.
    Material,
    /// Материал декали (.gdm, этап 50b): текстуры (альбедо/normal/MR) +
    /// параметры блендинга каналов; назначается декали ссылкой.
    DecalMaterial,
    /// Визуальный скрипт (.geb, этап 23b): узловой граф поведения.
    BehaviorGraph,
    GameplaySchema,
    GameplayProfile,
    /// Игровой UI (.gui, Этап 2 docs/ui.md): дерево элементов + компоненты
    /// (LyShine-модель); дизайнер — панель «Интерфейс», рантайм — UiRuntime.
    UiDocument,
    /// Исходник шейдера (.wgsl, SG14b): источник «Импорта как граф»;
    /// вотчер перегенерирует соседний .gsg при правке.
    ShaderCode,
    /// Граф-функция (.gsf, SG19): тело `fn sg_fn_*` для вызовов FunctionCall.
    ShaderFunction,
    /// Кривая/градиент (.gecv): разделяемый MinMaxCurve/ColorGradient —
    /// частицы ссылаются на ассет вместо inline-ключей.
    Curve,
    /// Карта ввода (.geim): действия → привязки (клавиши/кнопки/колесо),
    /// оси → пары «плюс/минус». Активная карта назначается в project.gproj.
    InputMap,
    /// Навигационная сетка (.genav): запечённые Recast-стилем проходимые
    /// ячейки уровня (этап 55). Сцена ссылается rel-путём (navmesh_rel).
    NavMesh,
    /// Запечённый объём световых проб (.gepv, APV этап 1): SH L2 + маска
    /// валидности. Сцена ссылается rel-путём (probe_volume_rel).
    LightProbeVolume,
    /// Immutable, scene-referenced density field (.gefog).
    FogDensityField,
    /// NLA-композиция (.genla): дорожки со стрипами под кости (клип/ключи/
    /// шум, режимы rep/add/sub) — монтаж поверх клипов скина, как Maya
    /// Anim Layers / Blender NLA. Биндинг к скелету по имени (как .gean);
    /// назначается аниматору объекта, сама в скин не вливается.
    NlaComposition,
    /// Запечённая кубмапа reflection-пробы (.gecube, этап В плана
    /// «отражения объектами сцены»): 6 граней × 8 мипов RGBA16F 128².
    /// Нода пробы ссылается rel-путём (baked_rel).
    ReflectionProbeCubemap,
    /// Анимационная машина (.geam): пассивный список записей на скелет —
    /// клип + свои кривые входа/выхода. Переходы гоняет behavior-граф
    /// («Машина: играть»): цель входит по своей кривой, остальные активные
    /// гаснут каждый по своей кривой fade_out. Назначается аниматору.
    AnimMachine,
    /// Постановочная последовательность (.geseq): треки камеры, объектов,
    /// света/поста, анимации и событий. Сцена ссылается uid-ом в
    /// `settings.sequence`; Play разыгрывает таймлайн.
    Sequence,
    /// Reusable deformable mesh (.gdf).
    DeformableAsset,
    /// Shared deformable physical material (.gdfm).
    DeformableMaterial,
    /// Baked 3D SDF collider (.gsdf).
    SdfCollider,
    /// A bounded 3D color-grading table; not a material texture.
    ColorLut,
}

/// Тип ассета по расширению имени (None — не ассет, .meta не заводим).
/// Служебные .meta сами мимо этой функции: расширение «meta».
pub fn meta_kind_of(file_name: &str) -> Option<MetaKind> {
    let ext = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" | "blend" | "gem" => Some(MetaKind::Mesh),
        // SpeedTree raw XML: источник растительности, при импорте
        // материализует первоклассный .gem (см. speedtree).
        "xml" => Some(MetaKind::Mesh),
        "gesk" | "gskel" => Some(MetaKind::Skeleton),
        // Анимационные клипы отдельным файлом (AN1).
        "gean" => Some(MetaKind::AnimationClip),
        // Текстуры (импорт по образцу Unigine): png/exr как прежде,
        // jpg/tga — источники импорта текстур (`texture_import`);
        // exr/hdr — ещё и HDRI-небо (sky_env).
        "ggrass" | "png" | "ktx2" | "exr" | "hdr" | "jpg" | "jpeg" | "tga" => {
            Some(MetaKind::Texture)
        }
        "ges" => Some(MetaKind::Scene),
        "gesp" => Some(MetaKind::Prefab),
        // Звук (37a): wav + сжатые (symphonia декодирует по контенту).
        "wav" | "ogg" | "mp3" | "flac" => Some(MetaKind::Sound),
        "gsg" => Some(MetaKind::ShaderGraph),
        "gmat" => Some(MetaKind::Material),
        "gdm" => Some(MetaKind::DecalMaterial),
        "geb" => Some(MetaKind::BehaviorGraph),
        "gcs" => Some(MetaKind::GameplaySchema),
        "gcp" => Some(MetaKind::GameplayProfile),
        "gui" => Some(MetaKind::UiDocument),
        "wgsl" => Some(MetaKind::ShaderCode),
        "gsf" => Some(MetaKind::ShaderFunction),
        "gecv" => Some(MetaKind::Curve),
        "geim" => Some(MetaKind::InputMap),
        "genav" => Some(MetaKind::NavMesh),
        "gepv" => Some(MetaKind::LightProbeVolume),
        "gefog" => Some(MetaKind::FogDensityField),
        "gecube" => Some(MetaKind::ReflectionProbeCubemap),
        "genla" => Some(MetaKind::NlaComposition),
        "geam" => Some(MetaKind::AnimMachine),
        "geseq" => Some(MetaKind::Sequence),
        "gdf" => Some(MetaKind::DeformableAsset),
        "gdfm" => Some(MetaKind::DeformableMaterial),
        "gsdf" => Some(MetaKind::SdfCollider),
        "cube" => Some(MetaKind::ColorLut),
        _ => None,
    }
}

/// Путь sidecar-файла: `meshes/x.glb` → `meshes/x.glb.meta`.
pub fn meta_path_of(file: &Path) -> PathBuf {
    let mut s = file.as_os_str().to_owned();
    s.push(".meta");
    PathBuf::from(s)
}

/// Под cargo test запись в живую .meta репозитория глушится: сканы
/// валидации (scene.rs) и cwd-тесты с загрузкой реальных сцен проходят
/// refresh_meta/ensure_uid по всему дереву assets/ — backfill mtime/hash
/// даёт вечный git-дифф, а минт на транзиентном сбое чтения перегенерирует
/// uid и рассинхроняет сцены (батчи 2f544ff/c0e51c2). Минт для отсутствующих
/// мет не глушится: NLA-тесты кладут пробные ассеты в реальный assets/ и
/// требуют стабильности uid между перезагрузками (world/nla.rs). Песочницы
/// (TempDir, TempAssets) не под корнем репо и пишут как раньше.
#[cfg(test)]
fn suppress_live_repo_meta_write(file: &Path) -> bool {
    static REPO_ROOT: OnceLock<Option<PathBuf>> = OnceLock::new();
    let root = REPO_ROOT.get_or_init(|| {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .map(Path::to_path_buf)
    });
    let Some(root) = root.as_ref() else {
        return false;
    };
    // Меты нет — это минт нового ассета, пишем (см. выше).
    if !meta_path_of(file).exists() {
        return false;
    }
    // file бывает относительным (cwd-тесты) — канонизация резолвит от cwd.
    let Ok(path) = file.canonicalize() else {
        return false;
    };
    let Ok(root) = root.canonicalize() else {
        return false;
    };
    path.starts_with(&root)
}

/// Атомарная запись .meta (tmp+rename): параллельный читатель (скан сцены
/// в тестах, watcher/скан живого редактора) обязан видеть либо старое,
/// либо новое содержимое целиком — половинная запись не парсится, и минт
/// нового uid рассинхроняет потребителей (батчи 173b751/89f28f5).
fn write_meta_body(file: &Path, body: &str) -> Option<()> {
    #[cfg(test)]
    if suppress_live_repo_meta_write(file) {
        // «Успех» без записи: in-memory поток (реестр, uid) живёт как раньше.
        return Some(());
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let path = meta_path_of(file);
    let tmp = path.with_extension(format!("meta-tmp{}", SEQ.fetch_add(1, Ordering::Relaxed)));
    let written = fs::write(&tmp, body).is_ok() && fs::rename(&tmp, &path).is_ok();
    if !written {
        let _ = fs::remove_file(&tmp);
    }
    written.then_some(())
}

/// FNV-1a 64: стабильный хэш без зависимостей (DefaultHasher не даёт
/// гарантии между версиями Rust, а отпечаток переживает перезапуски).
/// Каноничная реализация — [`graphon_render::hash::fnv1a`]; имя
/// ре-экспортируется, чтобы callers `asset_ids::fnv1a` не менялись.
pub use graphon_render::hash::fnv1a;

/// Настройки импорта ассета (этап 18a): расширяемый контейнер — поля
/// добавляются serde-default'ом, старые .meta остаются валидными. Живут в
/// `.meta` source-ассета и применяются при загрузке glTF/GLB/.blend
/// (масштаб вершин; скелет/клипы масштабируются вместе с мешем).
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct ImportSettings {
    /// Равномерный масштаб геометрии (positions и дельты морфов).
    #[serde(default = "default_import_scale", skip_serializing_if = "is_scale_one")]
    pub scale: f32,
    /// Перевернуть V текстурных координат (v' = 1 − v): источник с
    /// противоположной конвенцией origin'а UV.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flip_uv_v: bool,
    /// Сгладить нормали при импорте: усреднение по совпадающим позициям +
    /// пересчёт тангентов. Для источников с запечённым flat-shading'ом
    /// (фасеты на ткани, скалах).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub smooth_normals: bool,
}

fn default_import_scale() -> f32 {
    1.0
}

fn is_scale_one(v: &f32) -> bool {
    *v == 1.0
}

impl Default for ImportSettings {
    fn default() -> Self {
        Self {
            scale: 1.0,
            flip_uv_v: false,
            smooth_normals: false,
        }
    }
}

impl ImportSettings {
    /// Все поля по умолчанию — применять нечего.
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Отпечаток настроек импорта: входит в проверку свежести runtime-конверсии
/// (.gem) — смена настроек делает конверсию устаревшей без правки source.
/// Сериализация не участвует (семантика полей, не их YAML-вид).
pub fn settings_fingerprint(s: &ImportSettings) -> u64 {
    let mut bytes = Vec::with_capacity(10);
    bytes.extend_from_slice(&s.scale.to_bits().to_le_bytes());
    bytes.push(u8::from(s.flip_uv_v));
    bytes.push(u8::from(s.smooth_normals));
    // Older flipped-V conversions kept the original tangent handedness.
    // Smoothed normals already regenerate Mikk after the flip; keep their keys
    // and all non-flipped runtime meshes valid.
    if s.flip_uv_v && !s.smooth_normals {
        bytes.extend_from_slice(b"flip-v-tangent-v2");
    }
    fnv1a(&bytes)
}

/// Отпечаток runtime-конверсии в .meta source-ассета: хэш source на момент
/// последней успешной конверсии + отпечаток настроек импорта, с которыми
/// она сделана (этап 18a: смена настроек устаревает конверсию). Две версии
/// конвертера — у слоёв своя: `conv` — экспортный скрипт .blend → GLB,
/// `conv_gem` — правила glTF → .gem/.gesk поверх GLB (запись одного слоя
/// не должна «благословлять» файлы другого).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct RuntimeInfo {
    pub hash: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<u64>,
    /// Версия скрипта экспорта .blend → GLB (BL1): правка скрипта устаревает
    /// старые GLB без правки source. Записи без версии (до BL1) устарели.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv: Option<u64>,
    /// Версия gem-конвертера (.gem/.gesk поверх GLB/glTF); запись фиксирует
    /// [`set_runtime_info`], слой GLB её не трогает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conv_gem: Option<u64>,
    /// Отпечаток source-GLB (размер+mtime), с которого снят .gem (BL2):
    /// GLB-слой перегенерировался (правка скрипта .blend) — .gem, снятый со
    /// старого GLB, устаревает, хотя хэш source не менялся.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glb: Option<u64>,
    /// Отпечаток sidecar-покраски source (П5a, `fnv1a` содержимого
    /// `<source>.paint`): правка/создание sidecar устаревает конверсию,
    /// цвет пользователя не теряется на реимпорте source. None — sidecar
    /// не читался (покраски нет или до П5a).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<u64>,
    /// Версия tex-конверсии (`texture_import::CONV_TEX_VERSION`): у
    /// текстур свой слой конверсии (.gtex), версии мешей не трогаются.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tex: Option<u64>,
}

/// Версия экспортного скрипта .blend → GLB. Изменение скрипта — bump:
/// `blend::ensure_glb`/`fresh_runtime_glb` требуют совпадения, старые GLB
/// перегенерируются сами. История: 1 — до BL1; 2 — скины без запекания
/// трансформов, явные опции анимаций; 3 — без transform_apply (узлы glTF
/// несут реальные TRS, мировая матрица компонуется движком); 4 —
/// материалы EXPORT + текстуры PNG (BL3); 5 — vertex color ACTIVE
/// (дефолт MATERIAL у Blender 4.2+/5.x кладёт фейковый белый COLOR_0,
/// если материал не ссылается на атрибут, настоящий цвет уходит в
/// COLOR_1, движок читает только COLOR_0).
pub const CONV_VERSION: u64 = 5;

/// Версия правил gem-конверсии (чтение glTF → .gem/.gesk). История: 1 —
/// до BL1; 2 — фикс ремапа IBM (позиция в skin.joints) и обхода леса
/// джойнтов; 3 — тангенты в вершине ([f32;11], SG18a); 4 — поверхности
/// (SURF-блок, диапазоны glTF-примитивов, этап 41a); 5 — коллизии из
/// source (COLS-блок, П3); 6 — цвета вершин (COLV-блок + LODV 60 Б, П4
/// vertex paint); 7 — сглаживание нормалей с выравниванием знака
/// (двусторонняя ткань, 48); 8 — сглаживание с сохранением острых рёбер
/// (кластеры по углу 60°) — сплошное усреднение мяло архитектурные грани;
/// 9 — пивот прямой ссылки в нуле (трансляция узла не запекается в
/// вершины, расстановка — дело сцены); 10 — LOD-группы (49b) пекутся
/// одним .gem: уровни 1..n — блоками LODS/LODV/LODI в файле LOD0, члены
/// группы отдельными runtime-.gem больше не пишутся.
pub const CONV_GEM_VERSION: u64 = 10;

/// Содержимое .meta. Незнакомые поля при разборе пропускаются — формат
/// расширяем вперёд.
#[derive(Serialize, Deserialize)]
struct MetaFile {
    uid: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<MetaKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hash: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mtime: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    settings: Option<ImportSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    runtime: Option<RuntimeInfo>,
    /// Режим материалов импорта меша (строкой — незнакомое значение не
    /// роняет весь .meta, читается фолбэком на дефолт). См. [`MaterialMode`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    material_mode: Option<String>,
    /// Настройки импорта текстуры (`texture_import::TextureSettings`):
    /// пресет, мипы, POT, сжатие — дефолт ставится при первом импорте.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tex: Option<TextureSettings>,
}

/// Режим материалов импорта меша-источника: встроенный inline-PBR в
/// .gesp/объекте (как до extract) или отдельные ассеты .gmat в
/// Рядом с мешем-источником (как UE Interchange). Extract — дефолт:
/// существующий .gmat реимпорт не перезаписывает, правки материала
/// переживают переимпорт меша. На геометрию (.gem) не влияет — в
/// `settings_fingerprint` не входит.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MaterialMode {
    Inline,
    Extract,
}

impl MaterialMode {
    pub fn as_str(self) -> &'static str {
        match self {
            MaterialMode::Inline => "inline",
            MaterialMode::Extract => "extract",
        }
    }

    /// Незнакомая строка (будущие режимы старым редактором) — дефолт.
    fn parse(s: &str) -> Self {
        if s == "inline" {
            MaterialMode::Inline
        } else {
            MaterialMode::Extract
        }
    }
}

/// Режим материалов меша-источника из .meta. Нет файла/поля — Extract
/// (дефолт нового импорта; `"inline"` в .meta сохраняет прежнее поведение).
pub fn material_mode_of(file: &Path) -> MaterialMode {
    read_meta(file)
        .and_then(|m| m.material_mode)
        .unwrap_or(MaterialMode::Extract)
}

/// Записать режим материалов в .meta (read-modify-write, остальные поля
/// переживают). false — не записать.
pub fn set_material_mode(file: &Path, mode: MaterialMode) -> bool {
    set_material_mode_impl(file, Some(mode))
}

fn set_material_mode_impl(file: &Path, mode: Option<MaterialMode>) -> bool {
    let meta = match read_meta_stable(file) {
        Some(m) => MetaFile {
            uid: m.uid,
            kind: m.kind,
            hash: m.hash,
            size: m.size,
            mtime: m.mtime,
            settings: m.settings,
            tex: m.tex,
            runtime: m.runtime_hash.map(|hash| RuntimeInfo {
                hash,
                settings: m.runtime_settings,
                conv: m.runtime_conv,
                conv_gem: m.runtime_conv_gem,
                glb: m.runtime_glb,
                paint: m.runtime_paint,
                tex: m.runtime_tex,
            }),
            material_mode: mode.map(MaterialMode::as_str).map(str::to_string),
        },
        None => MetaFile {
            uid: salvaged_uid(file).unwrap_or_else(new_uid),
            kind: meta_kind_of(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ),
            hash: None,
            size: None,
            mtime: None,
            settings: None,
            tex: None,
            runtime: None,
            material_mode: mode.map(MaterialMode::as_str).map(str::to_string),
        },
    };
    match serde_yaml_ng::to_string(&meta) {
        Ok(body) => write_meta_body(file, &body).is_some(),
        Err(_) => false,
    }
}

/// Прочитанная запись .meta (публичный вид для asset_db / blend / UI).
#[derive(Clone, Debug)]
pub struct MetaRecord {
    pub uid: u64,
    pub kind: Option<MetaKind>,
    pub hash: Option<u64>,
    pub size: Option<u64>,
    pub mtime: Option<u64>,
    pub settings: Option<ImportSettings>,
    /// Хэш source на момент последней конверсии (.blend, glTF → .gem).
    pub runtime_hash: Option<u64>,
    /// Отпечаток настроек, с которыми конверсия сделана (этап 18a).
    pub runtime_settings: Option<u64>,
    /// Версия скрипта .blend → GLB (BL1); None — конверсия до BL1.
    pub runtime_conv: Option<u64>,
    /// Версия gem-конвертера (BL1); None — .gem ещё не писался или до BL1.
    pub runtime_conv_gem: Option<u64>,
    /// Отпечаток source-GLB, с которого снят .gem (BL2); None — старая запись.
    pub runtime_glb: Option<u64>,
    /// Отпечаток sidecar-покраски source (П5a); None — sidecar нет или
    /// конверсия до П5а.
    pub runtime_paint: Option<u64>,
    /// Режим материалов импорта (extract по умолчанию); None — поле не
    /// задано, трактуется как [`MaterialMode::Extract`].
    pub material_mode: Option<MaterialMode>,
    /// Настройки импорта текстуры (пресет/мипы/POT/сжатие); None —
    /// текстура ещё не импортировалась, дефолт по постфиксу/расширению.
    pub tex: Option<TextureSettings>,
    /// Версия tex-конверсии (.gtex); None — текстура не конвертировалась.
    pub runtime_tex: Option<u64>,
}

impl MetaRecord {
    /// Свежа ли gem-конверсия для текущих настроек: совпадают хэш source,
    /// отпечаток настроек и версия gem-конвертера. Запись без отпечатка
    /// настроек считается конверсией «по умолчанию» — старые .meta не
    /// переконвертируются зря; запись без версии конвертера (до BL1)
    /// наоборот устарела всегда — файлы могли выпустить старые правила.
    pub fn runtime_fresh(&self, settings: &ImportSettings) -> bool {
        if self.runtime_hash.is_none() || self.runtime_conv_gem != Some(CONV_GEM_VERSION) {
            return false;
        }
        match self.runtime_settings {
            Some(fp) => fp == settings_fingerprint(settings),
            None => settings.is_default(),
        }
    }
}

/// Результат обновления .meta: свежая запись + признак того, что хэш
/// содержимого изменился относительно записанного (внешняя правка).
#[derive(Clone, Debug)]
pub struct MetaRefresh {
    pub record: MetaRecord,
    pub hash_changed: bool,
}

/// Новый uid: splitmix64-финализатор над (время ^ счётчик ^ pid).
pub fn new_uid() -> u64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = t
        ^ n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32)
        ^ ((std::process::id() as u64) << 32);
    let z = (seed ^ (seed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    let z = z ^ (z >> 31);
    if z == 0 {
        1
    } else {
        z
    }
}

/// Чтение .meta без записи (UI, проверка свежести runtime). None — файла
/// нет или он битый.
pub fn read_meta(file: &Path) -> Option<MetaRecord> {
    let text = fs::read_to_string(meta_path_of(file)).ok()?;
    let m: MetaFile = serde_yaml_ng::from_str(&text).ok()?;
    if m.uid == 0 {
        return None;
    }
    Some(MetaRecord {
        uid: m.uid,
        kind: m.kind,
        hash: m.hash,
        size: m.size,
        mtime: m.mtime,
        settings: m.settings,
        runtime_hash: m.runtime.map(|r| r.hash),
        runtime_settings: m.runtime.and_then(|r| r.settings),
        runtime_conv: m.runtime.and_then(|r| r.conv),
        runtime_conv_gem: m.runtime.and_then(|r| r.conv_gem),
        runtime_glb: m.runtime.and_then(|r| r.glb),
        runtime_paint: m.runtime.and_then(|r| r.paint),
        runtime_tex: m.runtime.and_then(|r| r.tex),
        material_mode: m.material_mode.map(|s| MaterialMode::parse(&s)),
        tex: m.tex,
    })
}

/// Authoring provenance for editable generated textures, kept in the existing .meta.
pub fn blue_noise_parameters_of(file: &Path) -> Option<crate::blue_noise::Parameters> {
    read_meta(file)?.tex?.blue_noise
}

/// Save the generator settings without replacing the UID or other asset metadata.
pub fn set_blue_noise_parameters(file: &Path, parameters: &crate::blue_noise::Parameters) -> bool {
    let mut texture = crate::texture_import::tex_settings_of(file);
    texture.blue_noise = Some(parameters.clone());
    texture.preset = crate::texture_import::TexPreset::Mask.as_str().to_string();
    texture.srgb = Some(false);
    texture.unchanged = true;
    texture.quality = "none".into();
    texture.mipmap = "point".into();
    texture.resolution = "original".into();
    set_tex_settings(file, &texture)
}

/// uid из сырого текста .meta, когда структурный разбор упал (порча,
/// миграция формата): uid — ключ, на который ссылаются сцены и .gproj,
/// минт нового рассинхроняет всех потребителей (батчи 89f28f5/173b751).
/// Ретраи как у read_meta_stable — salvage стоит последним перед минтом,
/// трансиентный сбой чтения живой меты здесь выглядел бы как «меты нет».
/// Успешное чтение без «uid:» не ретраится — перечитать его не поможет.
/// None — файла нет, «uid:» в тексте нет или там 0.
fn salvaged_uid(file: &Path) -> Option<u64> {
    for attempt in 0..4 {
        if attempt > 0 {
            if !meta_path_of(file).exists() {
                return None;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let Ok(text) = fs::read_to_string(meta_path_of(file)) else {
            continue;
        };
        let line = text.lines().find(|l| l.trim_start().starts_with("uid:"))?;
        let uid: u64 = line.trim_start()["uid:".len()..].trim().parse().ok()?;
        return (uid != 0).then_some(uid);
    }
    None
}

/// Прочитать существующую .meta с ретраями: трансиентная блокировка
/// (параллельный скан/запись, окно tmp+rename, антивирус) не должна
/// выглядеть как «меты нет» — минт нового uid на живом файле рассинхроняет
/// потребителей. None — меты нет или она стабильно не читается.
fn read_meta_stable(file: &Path) -> Option<MetaRecord> {
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        match read_meta(file) {
            Some(m) => return Some(m),
            None if meta_path_of(file).exists() => continue,
            None => return None,
        }
    }
    None
}

/// Хэш содержимого файла. None — файл не читается.
fn hash_file(file: &Path) -> Option<u64> {
    let bytes = fs::read(file).ok()?;
    Some(fnv1a(&bytes))
}

/// Публичный хэш содержимого (П2): проверки свежести поверх mtime/размера
/// — mtime шумит (копирование, git, откат часов), контент — нет.
pub fn content_hash(file: &Path) -> Option<u64> {
    hash_file(file)
}

/// Контент файла совпадает с записанным в .meta хэшем (П2): guard
/// реимпорта — вотчер зовёт его на любое событие, правки без изменения
/// содержимого отсеиваются чтением файла. false — meta/hash нет или
/// контент другой.
pub fn content_matches_meta(file: &Path) -> bool {
    let Some(meta) = read_meta(file) else {
        return false;
    };
    let Some(recorded) = meta.hash else {
        return false;
    };
    content_hash(file) == Some(recorded)
}

/// Секунды mtime + размер файла (быстрый путь свежести).
pub fn size_mtime(file: &Path) -> Option<(u64, u64)> {
    let meta = file.metadata().ok()?;
    let mtime = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some((meta.len(), mtime))
}

/// Отпечаток файла (размер+mtime) для отслеживания перегенераций
/// промежуточных слоёв (.gem снимается с GLB). None — файл не читается.
pub fn file_fingerprint(file: &Path) -> Option<u64> {
    let (size, mtime) = size_mtime(file)?;
    Some(fnv1a(format!("{size}:{mtime}").as_bytes()))
}

/// Обновить .meta ассета: прочитать (или завести uid), сверить отпечаток
/// содержимого, при изменении — дописать новые поля. Хэш пересчитывается
/// только когда mtime/размер не совпали с записанными (быстрый путь
/// стартового скана). `hash_changed = true` — содержимое изменилось
/// относительно записанного хэша (внешняя правка), первое индексирование
/// свежего ассета её не ставит. None — файл не читается.
pub fn refresh_meta(file: &Path, kind: MetaKind) -> Option<MetaRefresh> {
    refresh_meta_hashed(file, kind, None)
}

/// Watchers that have already read the file must not lose equal-size edits
/// within the sidecar's one-second mtime resolution. Startup keeps the fast path.
pub(crate) fn refresh_meta_hashed(
    file: &Path,
    kind: MetaKind,
    verified: Option<u64>,
) -> Option<MetaRefresh> {
    let existing = read_meta_stable(file);
    let uid = existing
        .as_ref()
        .map_or_else(|| salvaged_uid(file).unwrap_or_else(new_uid), |m| m.uid);
    let (size, mtime) = size_mtime(file)?;
    // Быстрый путь: mtime+size совпали — хэш из записи, файл не читаем.
    let fast_hash = existing
        .as_ref()
        .and_then(|m| match (m.hash, m.size, m.mtime) {
            (Some(h), Some(s), Some(t)) if s == size && t == mtime => Some(h),
            _ => None,
        });
    let (hash, hash_changed) = if let Some(h) = fast_hash.filter(|_| verified.is_none()) {
        (h, false)
    } else {
        let h = verified.or_else(|| hash_file(file))?;
        let changed = existing
            .as_ref()
            .and_then(|m| m.hash)
            .is_some_and(|old| old != h);
        (h, changed)
    };
    let needs_write = match &existing {
        None => true,
        Some(m) => {
            m.hash != Some(hash)
                || m.size != Some(size)
                || m.mtime != Some(mtime)
                || m.kind != Some(kind)
        }
    };
    if needs_write {
        let body = serde_yaml_ng::to_string(&MetaFile {
            uid,
            kind: Some(kind),
            hash: Some(hash),
            size: Some(size),
            mtime: Some(mtime),
            settings: existing.as_ref().and_then(|m| m.settings.clone()),
            tex: existing.as_ref().and_then(|m| m.tex.clone()),
            runtime: existing.as_ref().and_then(|m| {
                m.runtime_hash.map(|hash| RuntimeInfo {
                    hash,
                    settings: m.runtime_settings,
                    conv: m.runtime_conv,
                    conv_gem: m.runtime_conv_gem,
                    glb: m.runtime_glb,
                    paint: m.runtime_paint,
                    tex: m.runtime_tex,
                })
            }),
            material_mode: existing
                .as_ref()
                .and_then(|m| m.material_mode)
                .map(MaterialMode::as_str)
                .map(str::to_string),
        })
        .ok()?;
        write_meta_body(file, &body)?;
    }
    Some(MetaRefresh {
        record: MetaRecord {
            uid,
            kind: Some(kind),
            hash: Some(hash),
            size: Some(size),
            mtime: Some(mtime),
            settings: existing.as_ref().and_then(|m| m.settings.clone()),
            runtime_hash: existing.as_ref().and_then(|m| m.runtime_hash),
            runtime_settings: existing.as_ref().and_then(|m| m.runtime_settings),
            runtime_conv: existing.as_ref().and_then(|m| m.runtime_conv),
            runtime_conv_gem: existing.as_ref().and_then(|m| m.runtime_conv_gem),
            runtime_glb: existing.as_ref().and_then(|m| m.runtime_glb),
            runtime_paint: existing.as_ref().and_then(|m| m.runtime_paint),
            runtime_tex: existing.as_ref().and_then(|m| m.runtime_tex),
            material_mode: existing.as_ref().and_then(|m| m.material_mode),
            tex: existing.as_ref().and_then(|m| m.tex.clone()),
        },
        hash_changed,
    })
}

/// Записать в .meta отпечаток успешной конверсии GLB-слоя (этап 15b,
/// .blend → GLB) БЕЗ настроек: Blender-вывод от настроек импорта не
/// зависит. Версия скрипта ([`CONV_VERSION`]) пишется автоматически,
/// gem-версия переживает. .meta нет — заводится. false — не записать.
pub fn set_runtime_hash(file: &Path, hash: u64) -> bool {
    set_runtime_impl(file, hash, None, false, None, None)
}

/// Отпечаток gem-конверсии С настройками (этап 18a): runtime-.gem пайплайн
/// — смена настроек импорта должна устаревать конверсию. `glb_fp` —
/// отпечаток source-GLB ([`file_fingerprint`]), с которого снят .gem (BL2):
/// перегенерация GLB устаревает .gem без правки source.
pub fn set_runtime_info(file: &Path, hash: u64, settings: Option<u64>) -> bool {
    set_runtime_impl(file, hash, settings, true, None, None)
}

/// То же с явным отпечатком промежуточного GLB (пишет convert_all).
/// `paint_fp` — отпечаток sidecar-покраски (П5а, fnv1a содержимого
/// `<source>.paint` из graphon_render::paint): правка sidecar устаревает
/// конверсию.
pub fn set_runtime_info_with_glb(
    file: &Path,
    hash: u64,
    settings: Option<u64>,
    glb_fp: u64,
    paint_fp: Option<u64>,
) -> bool {
    set_runtime_impl(file, hash, settings, true, Some(glb_fp), paint_fp)
}

/// Общая запись runtime-отпечатка: `gem = true` — пишет gem-слой (настройки
/// + [`CONV_GEM_VERSION`] + отпечаток GLB, GLB-версия переживает), иначе
/// GLB-слой ([`CONV_VERSION`], gem-поля переживают).
fn set_runtime_impl(
    file: &Path,
    hash: u64,
    settings: Option<u64>,
    gem: bool,
    glb_fp: Option<u64>,
    paint_fp: Option<u64>,
) -> bool {
    let existing = read_meta_stable(file);
    let mut meta = existing.as_ref().map_or_else(
        || MetaFile {
            uid: salvaged_uid(file).unwrap_or_else(new_uid),
            kind: meta_kind_of(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ),
            hash: None,
            size: None,
            mtime: None,
            settings: None,
            tex: None,
            runtime: None,
            material_mode: None,
        },
        |m| MetaFile {
            uid: m.uid,
            kind: m.kind,
            hash: m.hash,
            size: m.size,
            mtime: m.mtime,
            settings: m.settings.clone(),
            tex: m.tex.clone(),
            runtime: m.runtime_hash.map(|hash| RuntimeInfo {
                hash,
                settings: m.runtime_settings,
                conv: m.runtime_conv,
                conv_gem: m.runtime_conv_gem,
                glb: m.runtime_glb,
                paint: m.runtime_paint,
                tex: m.runtime_tex,
            }),
            material_mode: m
                .material_mode
                .map(MaterialMode::as_str)
                .map(str::to_string),
        },
    );
    let prev = existing.as_ref();
    meta.runtime = Some(RuntimeInfo {
        hash,
        settings: if gem {
            settings
        } else {
            prev.and_then(|m| m.runtime_settings)
        },
        conv: if gem {
            prev.and_then(|m| m.runtime_conv)
        } else {
            Some(CONV_VERSION)
        },
        conv_gem: if gem {
            Some(CONV_GEM_VERSION)
        } else {
            prev.and_then(|m| m.runtime_conv_gem)
        },
        glb: if gem {
            glb_fp.or_else(|| prev.and_then(|m| m.runtime_glb))
        } else {
            prev.and_then(|m| m.runtime_glb)
        },
        paint: if gem {
            // Отсутствие sidecar — легитимное состояние (пользователь
            // стёр .paint): пишем как есть, prev не поднимаем.
            paint_fp
        } else {
            prev.and_then(|m| m.runtime_paint)
        },
        tex: prev.and_then(|m| m.runtime_tex),
    });
    match serde_yaml_ng::to_string(&meta) {
        Ok(body) => write_meta_body(file, &body).is_some(),
        Err(_) => false,
    }
}

/// Записать настройки импорта в .meta (этап 18a): read-modify-write,
/// остальные поля (uid/отпечаток/runtime) переживают. false — не записать.
pub fn set_settings(file: &Path, settings: &ImportSettings) -> bool {
    let meta = match read_meta_stable(file) {
        Some(m) => MetaFile {
            uid: m.uid,
            kind: m.kind,
            hash: m.hash,
            size: m.size,
            mtime: m.mtime,
            settings: Some(settings.clone()),
            tex: m.tex,
            runtime: m.runtime_hash.map(|hash| RuntimeInfo {
                hash,
                settings: m.runtime_settings,
                conv: m.runtime_conv,
                conv_gem: m.runtime_conv_gem,
                glb: m.runtime_glb,
                paint: m.runtime_paint,
                tex: m.runtime_tex,
            }),
            material_mode: m
                .material_mode
                .map(MaterialMode::as_str)
                .map(str::to_string),
        },
        None => MetaFile {
            uid: salvaged_uid(file).unwrap_or_else(new_uid),
            kind: meta_kind_of(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ),
            hash: None,
            size: None,
            mtime: None,
            settings: Some(settings.clone()),
            tex: None,
            runtime: None,
            material_mode: None,
        },
    };
    match serde_yaml_ng::to_string(&meta) {
        Ok(body) => write_meta_body(file, &body).is_some(),
        Err(_) => false,
    }
}

/// Записать настройки импорта текстуры в .meta (read-modify-write,
/// остальные поля переживают). false — не записать.
pub fn set_tex_settings(file: &Path, settings: &TextureSettings) -> bool {
    let meta = match read_meta_stable(file) {
        Some(m) => MetaFile {
            uid: m.uid,
            kind: m.kind,
            hash: m.hash,
            size: m.size,
            mtime: m.mtime,
            settings: m.settings,
            tex: Some(settings.clone()),
            runtime: m.runtime_hash.map(|hash| RuntimeInfo {
                hash,
                settings: m.runtime_settings,
                conv: m.runtime_conv,
                conv_gem: m.runtime_conv_gem,
                glb: m.runtime_glb,
                paint: m.runtime_paint,
                tex: m.runtime_tex,
            }),
            material_mode: m
                .material_mode
                .map(MaterialMode::as_str)
                .map(str::to_string),
        },
        None => MetaFile {
            uid: salvaged_uid(file).unwrap_or_else(new_uid),
            kind: meta_kind_of(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ),
            hash: None,
            size: None,
            mtime: None,
            settings: None,
            tex: Some(settings.clone()),
            runtime: None,
            material_mode: None,
        },
    };
    match serde_yaml_ng::to_string(&meta) {
        Ok(body) => write_meta_body(file, &body).is_some(),
        Err(_) => false,
    }
}

/// Записать отпечаток успешной tex-конверсии (.gtex, импорт текстур):
/// хэш source, отпечаток настроек и версия конвертера. Слои мешей
/// (.gem/.glb) и остальные поля переживают.
pub fn set_tex_runtime(file: &Path, hash: u64, settings_fp: u64, version: u64) -> bool {
    let existing = read_meta_stable(file);
    let mut meta = existing.as_ref().map_or_else(
        || MetaFile {
            uid: salvaged_uid(file).unwrap_or_else(new_uid),
            kind: meta_kind_of(
                file.file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or_default(),
            ),
            hash: None,
            size: None,
            mtime: None,
            settings: None,
            tex: None,
            runtime: None,
            material_mode: None,
        },
        |m| MetaFile {
            uid: m.uid,
            kind: m.kind,
            hash: m.hash,
            size: m.size,
            mtime: m.mtime,
            settings: m.settings.clone(),
            tex: m.tex.clone(),
            runtime: m.runtime_hash.map(|hash| RuntimeInfo {
                hash,
                settings: m.runtime_settings,
                conv: m.runtime_conv,
                conv_gem: m.runtime_conv_gem,
                glb: m.runtime_glb,
                paint: m.runtime_paint,
                tex: m.runtime_tex,
            }),
            material_mode: m
                .material_mode
                .map(MaterialMode::as_str)
                .map(str::to_string),
        },
    );
    meta.runtime = Some(RuntimeInfo {
        hash,
        settings: Some(settings_fp),
        conv: existing.as_ref().and_then(|m| m.runtime_conv),
        conv_gem: existing.as_ref().and_then(|m| m.runtime_conv_gem),
        glb: existing.as_ref().and_then(|m| m.runtime_glb),
        paint: existing.as_ref().and_then(|m| m.runtime_paint),
        tex: Some(version),
    });
    match serde_yaml_ng::to_string(&meta) {
        Ok(body) => write_meta_body(file, &body).is_some(),
        Err(_) => false,
    }
}

/// .meta для копии ассета (DnD «копировать»): НОВЫЙ uid, сохранённые
/// настройки импорта/текстуры и режим материалов источника, отпечаток
/// содержимого считается по самой копии, runtime-слой сброшен (кэш
/// конверсии копии не принадлежит и будет создан заново). `.meta`
/// источника отсутствует или не читается — обычный [`ensure_uid`] копии.
/// None — копия не читается или у неё нет ассетного расширения.
pub fn copy_meta_fresh_uid(src: &Path, dst: &Path) -> Option<u64> {
    let dst_kind = meta_kind_of(dst.file_name().and_then(|n| n.to_str()).unwrap_or_default());
    let Some(existing) = read_meta_stable(src) else {
        return ensure_uid(dst, dst_kind?);
    };
    let (size, mtime) = size_mtime(dst)?;
    let hash = hash_file(dst)?;
    let uid = new_uid();
    let meta = MetaFile {
        uid,
        kind: dst_kind.or(existing.kind),
        hash: Some(hash),
        size: Some(size),
        mtime: Some(mtime),
        settings: existing.settings,
        tex: existing.tex,
        runtime: None,
        material_mode: existing
            .material_mode
            .map(MaterialMode::as_str)
            .map(str::to_string),
    };
    serde_yaml_ng::to_string(&meta)
        .ok()
        .and_then(|body| write_meta_body(dst, &body))?;
    Some(uid)
}

/// Гарантировать .meta для файла: прочитать существующий или сгенерировать
/// и записать новый. None — файл исчез/запись не удалась (не фатально:
/// ассет живёт по пути, uid просто не выдаётся).
pub fn ensure_uid(file: &Path, kind: MetaKind) -> Option<u64> {
    // uids.map (Б6): в плеере uid известен из карты — .meta в билде нет,
    // и ничего на диске писать нельзя (read-only установка).
    if let Some(uid) = global_uid_of(file) {
        return Some(uid);
    }
    refresh_meta(file, kind).map(|r| r.record.uid)
}

// ─── uids.map (Б6): реестр плеера одним файлом ─────────────────────────────

/// Глобальная карта плеера: заполняется один раз при старте из
/// `data/uids.map` (см. World::new). В редакторе пустая — все пути идут
/// через .meta-скан, как раньше.
static GLOBAL_UIDS: OnceLock<AssetRegistry> = OnceLock::new();

/// Установить глобальную карту плеера (идемпотентно — первый вызов живёт).
pub fn set_global_uids(reg: AssetRegistry) {
    let _ = GLOBAL_UIDS.set(reg);
}

/// uid по полному/относительному пути из глобальной карты (None — карты
/// нет или пути в ней нет).
pub fn global_uid_of(path: &Path) -> Option<u64> {
    let reg = GLOBAL_UIDS.get()?;
    reg.uid_of(&rel_from_path(path))
}

/// Путь → rel относительно assets/ (нормализация «\» → «/», срез
/// «.../assets/» или «assets/»).
fn rel_from_path(path: &Path) -> String {
    let s = path.to_string_lossy().replace('\\', "/");
    if let Some(i) = s.find("/assets/") {
        return s[i + "/assets/".len()..].to_string();
    }
    s.strip_prefix("assets/").unwrap_or(&s).to_string()
}

/// Результат домешивания uid-карты мода.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UidMergeReport {
    /// Новых uid → rel добавлено.
    pub added: usize,
    /// Rel уже был с другим uid (override мода).
    pub rel_overrides: usize,
    /// Uid уже занят другим rel — запись пропущена.
    pub uid_conflicts: usize,
}

fn parse_uids_rows(yaml: &str) -> Result<Vec<(String, u64)>, String> {
    #[derive(serde::Deserialize)]
    struct Row {
        rel: String,
        uid: u64,
    }
    #[derive(serde::Deserialize)]
    struct File {
        entries: Vec<Row>,
    }
    let f: File = serde_yaml_ng::from_str(yaml).map_err(|e| e.to_string())?;
    Ok(f.entries.into_iter().map(|r| (r.rel, r.uid)).collect())
}

/// Реестр uid ↔ путь (относительно корня ассетов, с «/»).
#[derive(Default, Clone, Debug)]
pub struct AssetRegistry {
    /// UIDs originating in a Player/mod uids.map; scans never authorize sidecar-free assets.
    mapped_uids: std::collections::HashSet<u64>,
    by_uid: HashMap<u64, String>,
    by_path: HashMap<String, u64>,
}

impl AssetRegistry {
    /// Пустой реестр (тесты): резолв по uid не срабатывает, работает
    /// фолбэк на путь.
    pub fn empty() -> Self {
        Self::default()
    }

    /// Скан дерева корня: .meta читаются, недостающие — генерируются
    /// (backfill старых ассетов, как .uid-файлы Godot). Корня нет — пусто.
    pub fn scan(root: &Path) -> Self {
        let mut reg = Self::default();
        reg.rescan(root);
        reg
    }

    /// Свежий скан с записью недостающих .meta (после импорта/переименований).
    pub fn rescan(&mut self, root: &Path) {
        self.mapped_uids.clear();
        self.by_uid.clear();
        self.by_path.clear();
        if !root.is_dir() {
            return;
        }
        self.walk(root, root, true);
    }

    /// Keep the runtime UID resolver synchronized with an incremental
    /// AssetDatabase update. A surviving old path indicates a duplicate UID:
    /// keep the existing canonical resolution and leave diagnostics to the DB.
    pub fn upsert_record(&mut self, root: &Path, rel: &str, uid: u64) {
        if uid == 0 {
            return;
        }
        if self.by_path.get(rel).is_some_and(|&old_uid| old_uid != uid) {
            self.remove_record(rel);
        }
        match self.by_uid.get(&uid).cloned() {
            Some(old_rel) if old_rel != rel => {
                if !asset_file_gone(root, &old_rel) {
                    log::warn!("duplicate asset UID {uid}: {old_rel} and {rel}");
                    self.by_path.insert(rel.to_string(), uid);
                    return;
                }
                self.by_path.remove(&old_rel);
            }
            _ => {}
        }
        self.by_uid.insert(uid, rel.to_string());
        self.by_path.insert(rel.to_string(), uid);
    }

    /// Remove a deleted asset without rescanning the entire asset tree.
    pub fn remove_record(&mut self, rel: &str) {
        let Some(uid) = self.by_path.remove(rel) else {
            return;
        };
        if self.by_uid.get(&uid).is_some_and(|p| p == rel) {
            self.by_uid.remove(&uid);
            // Only a duplicate-UID project can have another path for this UID.
            if let Some(other) = self
                .by_path
                .iter()
                .filter_map(|(path, &candidate)| (candidate == uid).then_some(path))
                .min()
                .cloned()
            {
                self.by_uid.insert(uid, other);
            }
        }
    }

    /// Build a diagnostic index from existing metadata without importing or repairing assets.
    pub fn scan_read_only(root: &Path) -> Self {
        let mut registry = Self::default();
        registry.walk(root, root, false);
        registry
    }

    fn walk(&mut self, root: &Path, dir: &Path, refresh: bool) {
        if !asset_scan_metadata(dir).is_some_and(|meta| meta.is_dir()) {
            return;
        }
        let Ok(read) = fs::read_dir(dir) else { return };
        for e in read.flatten() {
            let Some(name) = e.file_name().into_string().ok() else {
                continue;
            };
            let path = e.path();
            let Some(meta) = asset_scan_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                // Runtime-конверсии — служебная папка, в реестр не попадают.
                if name == RUNTIMES_DIR {
                    continue;
                }
                self.walk(root, &path, refresh);
                continue;
            }
            let Some(kind) = meta_kind_of(&name) else {
                continue;
            };
            let uid = if refresh {
                refresh_meta(&path, kind).map(|result| result.record.uid)
            } else {
                read_meta(&path).map(|record| record.uid)
            };
            let Some(uid) = uid else { continue };
            let rel = match path.strip_prefix(root) {
                Ok(p) => p.to_string_lossy().replace('\\', "/"),
                Err(_) => continue,
            };
            self.by_uid.insert(uid, rel.clone());
            self.by_path.insert(rel, uid);
        }
    }

    /// Путь ассета по uid (None — не найден).
    pub(crate) fn ambiguous_uids(&self) -> std::collections::HashSet<u64> {
        let mut seen = std::collections::HashSet::with_capacity(self.by_path.len());
        self.by_path.values().copied().filter(|uid| !seen.insert(*uid)).collect()
    }

    pub fn path_of(&self, uid: u64) -> Option<&str> {
        self.by_uid.get(&uid).map(String::as_str)
    }

    /// Реестр из uids.map плеера (Б6): YAML со списком {rel, uid}.
    /// Err — битый YAML (вызывающий решает фолбэк: скан с backfill).
    pub fn from_uids(yaml: &str) -> Result<Self, String> {
        let mut reg = Self::default();
        reg.merge_uids(yaml, "base")?;
        Ok(reg)
    }

    /// Домерить uid-карту мода в существующий реестр. `uid → rel` не
    /// перезаписывается (конфликт uid — warning), а `rel → uid` сохраняет
    /// базовый uid: override мода с новым uid всё равно резолвится в тот же
    /// rel, а mounts отдаёт файл мода. Новый uid при этом добавляется в
    /// `by_uid`, чтобы ссылки мода на свой uid работали.
    pub fn merge_uids(&mut self, yaml: &str, origin: &str) -> Result<UidMergeReport, String> {
        let rows = parse_uids_rows(yaml)?;
        let mut report = UidMergeReport::default();
        for (rel, uid) in rows {
            if self.merge_row(rel, uid, origin, &mut report) {
                self.mapped_uids.insert(uid);
            }
        }
        Ok(report)
    }

    /// Домерить уже разобранный реестр (мод без uids.map: скан `.meta`).
    pub fn merge_from(&mut self, other: &AssetRegistry, origin: &str) -> UidMergeReport {
        let mut rows: Vec<(u64, String)> = other
            .by_uid
            .iter()
            .map(|(uid, rel)| (*uid, rel.clone()))
            .collect();
        rows.sort_by_key(|(uid, _)| *uid);
        let mut report = UidMergeReport::default();
        for (uid, rel) in rows {
            if self.merge_row(rel, uid, origin, &mut report) && other.mapped_uids.contains(&uid) {
                self.mapped_uids.insert(uid);
            }
        }
        report
    }

    fn merge_row(
        &mut self,
        rel: String,
        uid: u64,
        origin: &str,
        report: &mut UidMergeReport,
    ) -> bool {
        if uid == 0 || rel.is_empty() {
            return false;
        }
        let mut uid_ok = true;
        match self.by_uid.get(&uid) {
            Some(existing) if existing != &rel => {
                report.uid_conflicts += 1;
                log::warn!("uids: {origin}: uid {uid} уже занят «{existing}», «{rel}» пропущен");
                uid_ok = false;
            }
            Some(_) => {}
            None => {
                self.by_uid.insert(uid, rel.clone());
                report.added += 1;
            }
        }
        if !uid_ok {
            return false;
        }
        match self.by_path.get(&rel) {
            Some(existing) if existing != &uid => {
                report.rel_overrides += 1;
                log::info!(
                    "uids: {origin}: «{rel}» переопределён uid {uid} (базовый uid {existing})"
                );
            }
            Some(_) => {}
            None => {
                self.by_path.insert(rel, uid);
            }
        }
        true
    }

    /// Register a just-published editor asset. Does not mark it as a packaged UID
    /// and never replaces an existing identity. Avoid a full project rescan per bake.
    pub(crate) fn register_generated(&mut self, uid: u64, rel: &str) -> bool {
        if self.uid_of(rel).is_some_and(|old| old != uid) {
            return false;
        }
        self.merge_row(
            rel.to_owned(),
            uid,
            "generated",
            &mut UidMergeReport::default(),
        )
    }

    /// The absence of a local .meta is legitimate only for entries explicitly loaded from a map.
    pub(crate) fn packaged_uid_of(&self, rel: &str) -> Option<u64> {
        self.uid_of(rel)
            .filter(|uid| self.mapped_uids.contains(uid))
    }

    /// uid ассета по пути относительно корня (None — не найден).
    pub fn uid_of(&self, rel: &str) -> Option<u64> {
        self.by_path.get(rel).copied()
    }

    pub fn len(&self) -> usize {
        self.by_uid.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_uid.is_empty()
    }
}

#[cfg(test)]
impl AssetRegistry {
    /// Прямая вставка записи uid↔путь: тесты графов эмулируют реестр,
    /// просканированный по временному каталогу (rescan даёт пути относительно
    /// него, которые от CWD процесса не резолвятся — вставляем как есть).
    pub(crate) fn insert_test(&mut self, uid: u64, rel: impl Into<String>) {
        let rel = rel.into();
        self.by_uid.insert(uid, rel.clone());
        self.by_path.insert(rel, uid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!("graphon_ids_{}_{tag}", std::process::id()));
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

    #[test]
    fn only_flipped_v_without_tangent_rebuild_invalidates_old_runtime_key() {
        for flip_uv_v in [false, true] {
            for smooth_normals in [false, true] {
                let s = ImportSettings {
                    flip_uv_v,
                    smooth_normals,
                    ..Default::default()
                };
                let mut old = s.scale.to_bits().to_le_bytes().to_vec();
                old.extend([u8::from(flip_uv_v), u8::from(smooth_normals)]);
                assert_eq!(
                    settings_fingerprint(&s) != fnv1a(&old),
                    flip_uv_v && !smooth_normals
                );
            }
        }
    }

    /// Мод-карта: override rel с новым uid сохраняет базовый uid в
    /// by_path, но добавляет новый uid → rel; конфликт uid не перезаписывает
    /// базовую запись.
    #[test]
    fn merge_uids_keeps_base_uid_and_adds_mod_uid() {
        let mut reg = AssetRegistry::from_uids(
            "entries:\n  - rel: scenes/demo.ges\n    uid: 1\n  - rel: scenes/base.ges\n    uid: 2\n",
        )
        .unwrap();
        let report = reg
            .merge_uids(
                "entries:\n  - rel: scenes/demo.ges\n    uid: 10\n  - rel: scenes/mod.ges\n    uid: 11\n",
                "mod",
            )
            .unwrap();
        assert_eq!(report.rel_overrides, 1);
        assert_eq!(report.added, 2, "новый uid override и новый ассет");
        assert_eq!(reg.path_of(1), Some("scenes/demo.ges"));
        assert_eq!(reg.path_of(10), Some("scenes/demo.ges"));
        assert_eq!(
            reg.uid_of("scenes/demo.ges"),
            Some(1),
            "базовый uid сохранён"
        );
        assert_eq!(reg.uid_of("scenes/mod.ges"), Some(11));

        let report = reg
            .merge_uids("entries:\n  - rel: scenes/other.ges\n    uid: 2\n", "bad")
            .unwrap();
        assert_eq!(report.uid_conflicts, 1);
        assert_eq!(reg.path_of(2), Some("scenes/base.ges"));
        assert_eq!(reg.uid_of("scenes/other.ges"), None);
    }

    /// ensure_uid выдаёт стабильный uid: повторный вызов читает тот же
    /// .meta, а не генерирует новый.
    #[test]
    fn ensure_uid_is_stable() {
        let t = TempDir::new("stable");
        let file = t.0.join("crate.glb");
        std::fs::write(&file, b"x").unwrap();
        let a = ensure_uid(&file, MetaKind::Mesh).expect("uid выдан");
        let b = ensure_uid(&file, MetaKind::Mesh).expect("uid прочитан");
        assert_eq!(a, b, "второй вызов читает тот же uid");
        assert_ne!(a, 0);
        assert!(meta_path_of(&file).is_file(), ".meta записан рядом");
    }

    #[test]
    fn changing_one_duplicate_uid_preserves_the_surviving_resolution() {
        let t = TempDir::new("registry_uid_replaced");
        for name in ["a.png", "b.png"] {
            std::fs::write(t.0.join(name), b"content").unwrap();
        }
        let mut registry = AssetRegistry::default();
        registry.upsert_record(&t.0, "a.png", 11);
        registry.upsert_record(&t.0, "b.png", 11);
        registry.upsert_record(&t.0, "a.png", 12);
        assert_eq!(registry.path_of(11), Some("b.png"));
        assert_eq!(registry.path_of(12), Some("a.png"));
        assert_eq!(registry.uid_of("a.png"), Some(12));
        assert_eq!(registry.uid_of("b.png"), Some(11));
    }

    #[test]
    fn registry_incremental_move_and_delete_preserve_uid() {
        let t = TempDir::new("registry_move");
        let old = t.0.join("old.png");
        let new = t.0.join("new.png");
        std::fs::write(&old, b"content").unwrap();
        let mut registry = AssetRegistry::scan(&t.0);
        let uid = registry.uid_of("old.png").unwrap();

        std::fs::rename(&old, &new).unwrap();
        std::fs::rename(meta_path_of(&old), meta_path_of(&new)).unwrap();
        registry.upsert_record(&t.0, "new.png", uid);
        assert_eq!(registry.path_of(uid), Some("new.png"));
        assert_eq!(registry.uid_of("old.png"), None);
        registry.remove_record("new.png");
        assert_eq!(registry.path_of(uid), None);
        assert_eq!(registry.uid_of("new.png"), None);
    }

    /// Битый .meta не роняет ensure_uid — генерируется новый.
    #[test]
    fn broken_meta_is_regenerated() {
        let t = TempDir::new("broken");
        let file = t.0.join("crate.png");
        std::fs::write(&file, b"x").unwrap();
        std::fs::write(meta_path_of(&file), "{ не yaml").unwrap();
        let uid = ensure_uid(&file, MetaKind::Texture).expect("uid после битого meta");
        assert_ne!(uid, 0);
        assert_eq!(ensure_uid(&file, MetaKind::Texture), Some(uid));
    }

    /// Страж гейта записи (suppress_live_repo_meta_write): cargo test не
    /// переписывает живые .meta репозитория (backfill mtime/hash давал
    /// вечный git-дифф, минт на сбое чтения — перегенерацию uid), но минт
    /// для отсутствующей меты работает — на нём держатся NLA-пробы.
    #[test]
    fn live_repo_meta_is_not_rewritten_under_test() {
        // Проба в assets/anims: там уже живут NLA-пробы, тестов,
        // перечисляющих папку, нет.
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/anims");
        std::fs::create_dir_all(&dir).unwrap();
        let asset = dir.join("__uid_gate_live.genla");
        std::fs::write(&asset, "fps: 24\nlength_frames: 48\n").unwrap();
        let uid = ensure_uid(&asset, MetaKind::NlaComposition).expect("минт новой меты репо");
        assert_ne!(uid, 0);
        let on_disk = std::fs::read(meta_path_of(&asset)).unwrap();
        // Перезапись поверх живой меты гейтится: «успех», но байты на диске
        // не тронуты.
        assert_eq!(write_meta_body(&asset, "uid: 12345\n"), Some(()));
        assert_eq!(
            std::fs::read(meta_path_of(&asset)).unwrap(),
            on_disk,
            "тестовая запись переписала живую .meta репозитория"
        );
        let _ = std::fs::remove_file(meta_path_of(&asset));
        let _ = std::fs::remove_file(&asset);
    }

    #[test]
    fn diagnostic_scan_leaves_stale_and_missing_metadata_alone() {
        let dir = TempDir::new("readonly_scan");
        let known = dir.0.join("known.png");
        let new = dir.0.join("new.png");
        std::fs::write(&known, b"x").unwrap();
        let initial = AssetRegistry::scan(&dir.0);
        let before = std::fs::read(meta_path_of(&known)).unwrap();
        std::fs::write(&known, b"changed").unwrap();
        std::fs::write(&new, b"x").unwrap();
        let registry = AssetRegistry::scan_read_only(&dir.0);
        assert_eq!(registry.len(), 1);
        assert_eq!(initial.uid_of("known.png"), registry.uid_of("known.png"));
        assert_eq!(std::fs::read(meta_path_of(&known)).unwrap(), before);
        assert!(!meta_path_of(&new).exists());
    }

    /// Скан собирает карту uid→путь с «/»-разделителями и отдаёт обе
    /// стороны (path_of/uid_of); папка .runtimes исключена из скана.
    #[test]
    fn scan_maps_uids_to_root_relative_paths() {
        let t = TempDir::new("scan");
        std::fs::create_dir_all(t.0.join("meshes")).unwrap();
        let glb = t.0.join("meshes/crate.glb");
        let png = t.0.join("crate.png");
        std::fs::write(&glb, b"x").unwrap();
        std::fs::write(&png, b"x").unwrap();
        // Runtime-папка с мешем: в реестр попасть не должна.
        std::fs::create_dir_all(t.0.join(RUNTIMES_DIR).join("ab")).unwrap();
        std::fs::write(t.0.join(RUNTIMES_DIR).join("ab/0123.glb"), b"x").unwrap();

        let reg = AssetRegistry::scan(&t.0);
        assert_eq!(reg.len(), 2, "два ассета, .meta и .runtimes не считаются");
        let glb_uid = reg.uid_of("meshes/crate.glb").expect("glb в реестре");
        assert_eq!(reg.path_of(glb_uid), Some("meshes/crate.glb"));
        assert_ne!(reg.uid_of("crate.png"), Some(glb_uid), "у ассетов свои uid");

        // Второй скан стабилен: те же uid (читаются из записанных .meta).
        let reg2 = AssetRegistry::scan(&t.0);
        assert_eq!(reg2.uid_of("meshes/crate.glb"), Some(glb_uid));
    }

    /// Битая .meta (структурный разбор падает, «uid:» в тексте читается):
    /// перегенерация сохраняет старый uid вместо минта нового — на uid
    /// ссылаются сцены и .gproj, минт рассинхроняет всех потребителей.
    #[test]
    fn broken_meta_keeps_uid_from_raw_text() {
        let t = TempDir::new("salvage");
        std::fs::create_dir_all(t.0.join("meshes")).unwrap();
        let file = t.0.join("meshes/crate.glb");
        std::fs::write(&file, b"x").unwrap();
        let old_uid: u64 = 12_375_831_310_596_043_364;
        std::fs::write(
            meta_path_of(&file),
            format!("uid: {old_uid}\nkind: [unclosed\n  hash: oops"),
        )
        .unwrap();
        assert!(read_meta(&file).is_none(), "структурный разбор упал");

        let rec = refresh_meta(&file, MetaKind::Mesh).expect("refresh");
        assert_eq!(rec.record.uid, old_uid, "uid восстановлен из текста");
        // Мета снова валидна, uid тот же — второй refresh не меняет его.
        assert_eq!(read_meta(&file).expect("мета валидна").uid, old_uid);
        let again = refresh_meta(&file, MetaKind::Mesh).expect("refresh 2");
        assert_eq!(again.record.uid, old_uid);
    }

    /// new_uid: тысяча вызовов — тысяча разных значений, нуля не бывает.
    #[test]
    fn new_uid_never_repeats_or_zero() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1000 {
            let uid = new_uid();
            assert_ne!(uid, 0);
            assert!(seen.insert(uid), "дубль uid в быстрой последовательности");
        }
    }

    /// Не-ассетные расширения мимо meta_kind_of (включая сами .meta).
    #[test]
    fn component_assets_have_distinct_indexed_browser_kinds() {
        use crate::content_browser::{classify, AssetKind};
        for (name, meta, kind) in [
            ("Door.GCS", MetaKind::GameplaySchema, AssetKind::GameplaySchema),
            ("SteelDoor.gcp", MetaKind::GameplayProfile, AssetKind::GameplayProfile),
        ] {
            assert_eq!(meta_kind_of(name), Some(meta));
            assert_eq!(classify(name), Some(kind));
        }
    }

    #[test]
    fn meta_kind_by_extension() {
        assert_eq!(meta_kind_of("x.glb"), Some(MetaKind::Mesh));
        assert_eq!(meta_kind_of("X.BLEND"), Some(MetaKind::Mesh));
        assert_eq!(meta_kind_of("scene.ges"), Some(MetaKind::Scene));
        assert_eq!(meta_kind_of("box.gesp"), Some(MetaKind::Prefab));
        assert_eq!(meta_kind_of("x.png"), Some(MetaKind::Texture));
        assert_eq!(meta_kind_of("x.wav"), Some(MetaKind::Sound));
        assert_eq!(
            meta_kind_of("x.gem"),
            Some(MetaKind::Mesh),
            "нативный меш — Mesh (16c)"
        );
        assert_eq!(meta_kind_of("x.gesk"), Some(MetaKind::Skeleton));
        assert_eq!(meta_kind_of("fade.gecv"), Some(MetaKind::Curve));
        assert_eq!(meta_kind_of("rig.geam"), Some(MetaKind::AnimMachine));
        assert_eq!(meta_kind_of("default.geim"), Some(MetaKind::InputMap));
        assert_eq!(meta_kind_of("x.glb.meta"), None, "sidecar не ассет");
        assert_eq!(meta_kind_of("x.bin"), None);
    }

    /// FNV-1a 64 — известные векторы (спецификация хэша); переехал из
    /// blend.rs (этап 15a: хэш теперь общий — им живёт .meta).
    #[test]
    fn fnv1a_known_vectors() {
        assert_eq!(fnv1a(b""), 0xcbf29ce484222325);
        assert_eq!(fnv1a(b"a"), 0xaf63dc4c8601ec8c);
        assert_eq!(fnv1a(b"foobar"), 0x85944171f73967e8);
    }

    /// .meta старого формата (только uid) дополняется отпечатком при
    /// первом refresh: uid переживает, hash_changed не ставится (это
    /// индексирование, а не правка).
    #[test]
    fn legacy_meta_is_backfilled_without_stale() {
        let t = TempDir::new("legacy");
        let file = t.0.join("model.glb");
        std::fs::write(&file, b"content-v1").unwrap();
        std::fs::write(meta_path_of(&file), "uid: 1234567890\nkind: Mesh\n").unwrap();

        let r = refresh_meta(&file, MetaKind::Mesh).expect("refresh");
        assert_eq!(r.record.uid, 1234567890, "uid сохранён");
        assert!(!r.hash_changed, "первое индексирование — не правка");
        assert_eq!(r.record.hash, Some(fnv1a(b"content-v1")));

        // Файл не менялся — повторный refresh по mtime-быстрому пути,
        // hash_changed по-прежнему false.
        let r2 = refresh_meta(&file, MetaKind::Mesh).expect("refresh 2");
        assert!(!r2.hash_changed);
        assert_eq!(r2.record.hash, r.record.hash);
    }

    /// Внешняя правка файла: hash_changed = true, новый хэш записан,
    /// settings переживают обновление.
    #[test]
    fn refresh_detects_external_edit() {
        let t = TempDir::new("edit");
        let file = t.0.join("model.glb");
        std::fs::write(&file, b"content-v1").unwrap();
        let first = refresh_meta(&file, MetaKind::Mesh).expect("первый");
        assert!(!first.hash_changed);

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&file, b"content-v2-longer").unwrap();
        let second = refresh_meta(&file, MetaKind::Mesh).expect("второй");
        assert!(second.hash_changed, "правка поймана");
        assert_eq!(second.record.hash, Some(fnv1a(b"content-v2-longer")));
        assert_ne!(first.record.hash, second.record.hash);
    }

    /// Guard реимпорта (П2): контент, совпадающий с .meta-хэшем, — true;
    /// после правки — false; без .meta — false.
    #[test]
    fn content_matches_meta_guard() {
        let t = TempDir::new("guard");
        let file = t.0.join("model.glb");
        assert!(!content_matches_meta(&file), ".meta нет — false");
        std::fs::write(&file, b"content-v1").unwrap();
        refresh_meta(&file, MetaKind::Mesh).expect("meta заведена");
        assert!(content_matches_meta(&file), "контент совпадает");

        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&file, b"content-v2").unwrap();
        assert!(!content_matches_meta(&file), "правка поймана хэшем");
    }

    /// set_runtime_hash записывает отпечаток конверсии и переживает
    /// последующий refresh (runtime-поля не теряются).
    #[test]
    fn runtime_hash_round_trip() {
        let t = TempDir::new("runtime");
        let file = t.0.join("scene.blend");
        std::fs::write(&file, b"blend").unwrap();
        let r = refresh_meta(&file, MetaKind::Mesh).expect("refresh");
        assert!(set_runtime_hash(&file, r.record.hash.unwrap()), "запись");
        let meta = read_meta(&file).expect("чтение");
        assert_eq!(meta.runtime_hash, r.record.hash, "runtime-хэш записан");
        let again = refresh_meta(&file, MetaKind::Mesh).expect("refresh после");
        assert_eq!(again.record.runtime_hash, r.record.hash, "поле пережило");
    }

    /// Настройки импорта (18a): set_settings пишет в .meta, refresh и
    /// set_runtime_info их переживают; отпечаток различает настройки.
    #[test]
    fn import_settings_round_trip() {
        let t = TempDir::new("settings");
        let file = t.0.join("model.glb");
        std::fs::write(&file, b"mesh").unwrap();
        let r = refresh_meta(&file, MetaKind::Mesh).expect("refresh");
        let hash = r.record.hash.unwrap();
        assert!(set_runtime_info(&file, hash, Some(7)));

        let st = ImportSettings {
            scale: 2.5,
            flip_uv_v: true,
            smooth_normals: false,
        };
        assert!(set_settings(&file, &st), "запись настроек");
        let meta = read_meta(&file).expect("чтение");
        assert_eq!(meta.settings, Some(st.clone()));
        assert_eq!(
            meta.runtime_hash,
            Some(hash),
            "runtime пережил set_settings"
        );

        // refresh не теряет ни настройки, ни runtime-отпечаток.
        let again = refresh_meta(&file, MetaKind::Mesh).expect("refresh после");
        assert_eq!(again.record.settings.as_ref(), Some(&st));
        assert_eq!(again.record.runtime_settings, Some(7));

        // Отпечаток: равные настройки равны, разные различны; дефолт —
        // валидное значение (не 0-заглушка).
        assert_eq!(settings_fingerprint(&st), settings_fingerprint(&st));
        assert_ne!(
            settings_fingerprint(&st),
            settings_fingerprint(&Default::default())
        );
        assert_ne!(
            settings_fingerprint(&ImportSettings {
                scale: 2.5,
                flip_uv_v: false,
                smooth_normals: false
            }),
            settings_fingerprint(&st)
        );
    }

    /// Режим материалов импорта (extract/inline): дефолт Extract, запись
    /// переживает set_settings/refresh/set_runtime — поле не теряется
    /// другими писателями .meta.
    #[test]
    fn material_mode_round_trip() {
        let t = TempDir::new("mat_mode");
        let file = t.0.join("hero.glb");
        std::fs::write(&file, b"mesh").unwrap();

        // Нет .meta и поле не задано — дефолт Extract.
        assert_eq!(material_mode_of(&file), MaterialMode::Extract);

        assert!(set_material_mode(&file, MaterialMode::Inline), "запись");
        assert_eq!(material_mode_of(&file), MaterialMode::Inline);
        let uid = read_meta(&file).expect("чтение").uid;

        // set_settings/refresh/set_runtime не теряют режим.
        assert!(set_settings(
            &file,
            &ImportSettings {
                scale: 2.0,
                flip_uv_v: false,
                smooth_normals: false,
            }
        ));
        assert!(refresh_meta(&file, MetaKind::Mesh).is_some());
        assert!(set_runtime_hash(&file, 7));
        let meta = read_meta(&file).expect("чтение после писателей");
        assert_eq!(meta.material_mode, Some(MaterialMode::Inline));
        assert_eq!(meta.uid, uid, "uid пережил смену режима");

        assert!(set_material_mode(&file, MaterialMode::Extract));
        assert_eq!(material_mode_of(&file), MaterialMode::Extract);

        // Незнакомая строка (будущий режим старым редактором) — дефолт,
        // .meta целиком не роняется (uid читается).
        let meta_path = meta_path_of(&file);
        let body = std::fs::read_to_string(&meta_path)
            .unwrap()
            .replace("material_mode: extract", "material_mode: hybrid");
        std::fs::write(&meta_path, body).unwrap();
        assert_eq!(material_mode_of(&file), MaterialMode::Extract);
        assert_eq!(read_meta(&file).expect("meta жив").uid, uid);
    }

    /// Отпечаток sidecar-покраски в runtime (П5a): пишется с gem-слоем,
    /// переживает refresh/set_settings/read/write; GLB-слой paint не
    /// трогает.
    #[test]
    fn runtime_paint_round_trip() {
        let t = TempDir::new("runtime_paint");
        let file = t.0.join("hero.gem");
        std::fs::write(&file, b"mesh").unwrap();
        let r = refresh_meta(&file, MetaKind::Mesh).expect("refresh");
        let hash = r.record.hash.unwrap();

        assert!(
            set_runtime_info_with_glb(&file, hash, None, 99, Some(42)),
            "запись"
        );
        let meta = read_meta(&file).expect("чтение");
        assert_eq!(meta.runtime_paint, Some(42), "отпечаток записан");

        let again = refresh_meta(&file, MetaKind::Mesh).expect("refresh после");
        assert_eq!(
            again.record.runtime_paint,
            Some(42),
            "поле пережило refresh"
        );

        // GLB-слой (set_runtime_hash) paint не трогает.
        assert!(set_runtime_hash(&file, hash + 1), "GLB-слой");
        let meta = read_meta(&file).expect("чтение после GLB-слоя");
        assert_eq!(meta.runtime_paint, Some(42), "paint пережил GLB-слой");

        // Повторная gem-конверсия БЕЗ sidecar (польз. удалил .paint).
        assert!(set_runtime_info_with_glb(&file, hash + 2, None, 99, None));
        let meta = read_meta(&file).expect("чтение после gem-слоя");
        assert_eq!(meta.runtime_paint, None, "нет sidecar — чисто");
    }

    /// Свежесть gem-конверсии по настройкам (18a) и версии gem-конвертера
    /// (BL1): без runtime — не свеж; без версии (до BL1) — не свеж всегда;
    /// с версией — по совпадению отпечатка настроек. GLB-версия (conv)
    /// gem-свежесть не трогает — слои независимы.
    #[test]
    fn runtime_fresh_by_settings() {
        let custom = ImportSettings {
            scale: 0.5,
            flip_uv_v: false,
            smooth_normals: false,
        };
        let mut rec = MetaRecord {
            uid: 1,
            kind: Some(MetaKind::Mesh),
            hash: Some(10),
            size: None,
            mtime: None,
            settings: None,
            runtime_hash: None,
            runtime_settings: None,
            runtime_conv: None,
            runtime_conv_gem: None,
            runtime_glb: None,
            runtime_paint: None,
            runtime_tex: None,
            material_mode: None,
            tex: None,
        };
        assert!(
            !rec.runtime_fresh(&ImportSettings::default()),
            "runtime нет — не свеж"
        );
        rec.runtime_hash = Some(10);
        assert!(
            !rec.runtime_fresh(&ImportSettings::default()),
            "конверсия до BL1 (без версии) устарела всегда"
        );
        rec.runtime_conv_gem = Some(CONV_GEM_VERSION);
        assert!(
            rec.runtime_fresh(&ImportSettings::default()),
            "дефолт: свежо"
        );
        assert!(
            !rec.runtime_fresh(&custom),
            "старая конверсия не знает настройку"
        );
        rec.runtime_settings = Some(settings_fingerprint(&custom));
        assert!(rec.runtime_fresh(&custom), "отпечаток совпал");
        assert!(
            !rec.runtime_fresh(&ImportSettings::default()),
            "дефолт больше не свеж"
        );
        // Устаревшая версия gem-конвертера: файлы прошлых правил не
        // переиспользуются; версия GLB-слоя на gem-свежесть не влияет.
        rec.runtime_conv_gem = Some(CONV_GEM_VERSION - 1);
        assert!(
            !rec.runtime_fresh(&custom),
            "чужая версия gem-конвертера — не свеж"
        );
        rec.runtime_conv_gem = Some(CONV_GEM_VERSION);
        rec.runtime_conv = Some(CONV_VERSION + 7);
        assert!(
            rec.runtime_fresh(&custom),
            "GLB-версия не участвует в gem-свежести"
        );
    }
}

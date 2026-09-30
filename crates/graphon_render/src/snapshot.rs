//! Снапшот кадра — единственное, что рендер знает о сцене (урок Bevy:
//! extract-снапшот из игрового мира). Симуляция и рендер разделены типами;
//! рендер-поток и double-buffer миров добавятся в фазе 4 без смены контракта.

use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::debug_view::DebugView;
use crate::mesh::{MeshId, MeshLibrary};
use crate::shader_graph::ShaderGraph;
use crate::textures::TextureLibrary;

/// Камера на момент кадра (все матрицы предвычислены — рендер не считает).
pub struct CameraSnapshot {
    pub position: Vec3,
    pub view: Mat4,
    pub inv_view: Mat4,
    pub proj: Mat4,
    pub view_proj: Mat4,
    pub inv_view_proj: Mat4,
    pub near: f32,
    pub far: f32,
}

/// PBR-материал инстанса (фаза 1 — упрощённо, без карты).
#[derive(Clone, Copy, Debug)]
pub struct MaterialSnapshot {
    pub albedo: Vec3,
    pub roughness: f32,
    pub metalness: f32,
    /// Emissive = albedo × интенсивность (пишется в LightBuffer прямо в GBuffer-пассе).
    pub emissive_intensity: f32,
    /// Процедурная шахматка по world XZ (для земли).
    pub checker: bool,
    /// Доля пропуска (webray диэлектрик): >0.5 — луч преломляется, не красится.
    pub transmission: f32,
    /// Показатель преломления (относительный на границе воздух→материал).
    pub ior: f32,
    /// Слой альбедо-текстуры в material-массиве (этап 7b); 0 — без текстуры
    /// (белый слой: albedo × 1).
    pub texture: u32,
    /// Шейдер-граф поверхности (этап SG2): uid ассета .gsg, 0 — дефолтный
    /// PBR-путь. CPU-поле: вариант пайплайна выбирает draw-группировка,
    /// GPU-запись Object не меняется (флаг в params2.z ставит stage).
    pub shader: u64,
}

impl Default for MaterialSnapshot {
    fn default() -> Self {
        MaterialSnapshot {
            albedo: Vec3::ONE,
            roughness: 1.0,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
            transmission: 0.0,
            ior: 1.5,
            texture: 0,
            shader: 0,
        }
    }
}

/// Один отрисовываемый объект сцены.
#[derive(Clone, Copy, Debug)]
pub struct InstanceSnapshot {
    pub mesh: MeshId,
    pub model: Mat4,
    /// Трансформация прошлого кадра (velocity для TAA; у статики = model).
    pub prev_model: Mat4,
    pub material: MaterialSnapshot,
    /// Прозрачный (стекло): уходит в forward-списки куллинга, GBuffer не пишет.
    pub transparent: bool,
    /// База блока палитры скиннинга в skin_palette (этап 13c), 0 = не скин
    /// (нескин-меши никогда не читают палитру — пайплайн статичный).
    /// Скин-инстансы всегда имеют блок (бинд-поза минимум).
    pub skin_base: u32,
}

/// Deferred-декаль: проецируется вдоль локальной Y на геометрию (пятно).
#[derive(Clone, Copy, Debug)]
pub struct DecalSnapshot {
    /// Мировая трансформация объёма декали.
    pub model: Mat4,
    /// Обратная (для проецирования мировых точек в локаль декали).
    pub inv_model: Mat4,
    pub color: Vec3,
    /// Пиковая непрозрачность в центре пятна.
    pub alpha: f32,
    /// Override шероховатости (blend в канал B GBuffer1).
    pub roughness: f32,
}

/// Направленный свет (солнце).
#[derive(Clone, Copy, Debug)]
pub struct DirectionalSnapshot {
    /// Нормализованное направление ОТ сцены К солнцу.
    pub dir_to_light: Vec3,
    pub color: Vec3,
    pub intensity: f32,
}

/// Данные одного точечного источника.
#[derive(Clone, Copy, Debug)]
pub struct LightSnapshot {
    pub position: Vec3,
    /// Цвет, уже умноженный на интенсивность.
    pub color: Vec3,
    pub radius: f32,
}

/// Immutable-вход рендера на кадр.
pub struct RenderSnapshot {
    pub time_s: f32,
    pub camera: CameraSnapshot,
    /// Библиотека мешей сцены (этап 7): Arc — клонирование дешёвое, рендер
    /// лениво заливает GPU-буферы новых мешей.
    pub meshes: Arc<MeshLibrary>,
    /// Библиотека текстур материалов (этап 7b): декодированные RGBA, рендер
    /// лениво заливает слои массива.
    pub textures: Arc<TextureLibrary>,
    pub instances: Vec<InstanceSnapshot>,
    /// Палитра скиннинга кадра (этап 13c): плоский массив joint-матриц,
    /// блоки адресуются Object.info.y (= InstanceSnapshot.skin_base).
    pub skin_palette: Vec<Mat4>,
    /// Частицы кадра (этап 17): записи билбордов + дро-батчи систем.
    /// Мир симулирует на CPU, рендер только рисует буфер (GPU-путь позже
    /// заменит писателя буфера, контракт не меняется).
    pub particles: ParticleFrame,
    /// Частицы включены (A/B-фототесты GRAPHON_PARTICLES=0).
    pub particles_enabled: bool,
    pub decals: Vec<DecalSnapshot>,
    pub sun: Option<DirectionalSnapshot>,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub lights: Vec<LightSnapshot>,
    pub debug_view: DebugView,
    /// Диагностика: LightBuffer = карта видимости CSM (значение теней).
    pub shadow_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 каскадный z, 3 uv/каскад).
    pub shadow_debug_level: f32,
    /// Тени от солнца (фототест A/B: выкл = shadow-фактор 1, свет тот же).
    pub shadows_enabled: bool,
    /// TAA включён (первый кадр и диагностика выключают).
    pub taa_enabled: bool,
    /// Froxel-туман включён.
    pub fog_enabled: bool,
    /// SSR включён (фаза 3).
    pub ssr_enabled: bool,
    /// CAS-шарпенинг включён (фаза 3).
    pub cas_enabled: bool,
    /// SSRTGI включён (фаза 3).
    pub gi_enabled: bool,
    /// Webray-непрямое освещение (фаза 5e, path tracing по прокси-BVH).
    /// Взаимоисключимо с SSRTGI: когда включено, gi_trace/gi_apply
    /// пропускаются (анти-двойной-учёт).
    pub indirect_enabled: bool,
    /// Реалтайм-стекло (forward-пасс прозрачных, webray-диэлектрик).
    pub glass_enabled: bool,
    /// Temporal-накопление webray (структура Unigine: эффект → свой
    /// накопитель с репроекцией). Выключено → история сбрасывается при
    /// движении камеры (поведение до фикса 2026-09-24).
    pub pt_temporal_enabled: bool,
    /// Пространственный денойз свежего сэмпла (à-trous перед накопителем,
    /// порядок Unigine «денойз → temporal»). Выключено → identity-копия,
    /// σ-детектор истории при этом тоже гасится (см. build_frame_uniform).
    pub pt_denoise_enabled: bool,
    /// Счётчик мутаций контента (редактор, этап 3): входит в ключ сброса
    /// PT/GI-накопления — правки сцены не оставляют гостинг.
    pub scene_version: u64,
    /// Выделенные объекты редактора (инверсный хулл поверх кадра; этап 25c
    /// — мультиподсветка). Пусто — выделения нет, стадия editor_outline не
    /// рисует. Индексы инстансов: якорь, затем мультиселект.
    pub selected: Vec<u32>,
    /// Сетка земли редактора (этап 24a). None — не рисовать (Play,
    /// скриншотный бин, скрытая сетка). Инжектирует App — как selected.
    pub editor_grid: Option<EditorGrid>,
    /// Экспозиция композита (этап 24d, настройка сцены; дефолт 1.0).
    pub exposure: f32,
    /// Плотность тумана у земли (этап 24d, настройка сцены; дефолт 0.004).
    /// Выключенный туман stage зануляет сам.
    pub fog_density: f32,
    /// Шейдер-графы кадра (этап SG2): (uid, граф) для всех использованных
    /// материалами инстансов. Рендер лениво компилирует варианты пайплайнов
    /// (кэш по uid+hash графа — правки графа перекомпилируются).
    pub surface_graphs: Vec<(u64, ShaderGraph)>,
    /// Пост-графы кадра (SG4): цепочка по порядку, последний пишет
    /// light_buffer (composite ниже не меняется).
    pub post_graphs: Vec<(u64, ShaderGraph)>,
}

/// Параметры сетки редактора (этап 24a): линии в плоскости y=0 вокруг
/// центра (цель камеры), шаг = шаг снапа переноса.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EditorGrid {
    /// Центр в XZ (мировые).
    pub center: [f32; 2],
    /// Шаг линий (м) — он же шаг снапа гизмо переноса.
    pub spacing: f32,
    /// Полуразмер квадрата сетки (м).
    pub half_extent: f32,
}

/// Максимум одновременных точечных света. Кластеризация (фаза 3, приём
/// Bevy) снимает старый кап в 8: каждый пиксель шейдит только свет своего
/// кластера (битовая маска 32 огня на кластер 16×16×16).
pub const MAX_POINT_LIGHTS: usize = 32;

/// Максимум инстансов (storage-буфер фазы 5; GPU-куллинг снимает смысл капа,
/// размер буфера — единственное ограничение).
pub const MAX_INSTANCES: usize = 4096;

/// Максимум декалей (тот же пул uniform-буферов).
pub const MAX_DECALS: usize = 16;

/// Максимум партикл-систем в сцене (этап 17): per-system uniform-буферы
/// в стиле декалей + пулы CPU-симуляции.
pub const MAX_PARTICLE_SYSTEMS: usize = 16;

// ─── Частицы (этап 17) ───────────────────────────────────────────────────

/// Число f32 на частицу в буфере рендера (зеркало Particle в
/// shaders/particles.wgsl: 3 × vec4).
pub const PARTICLE_RECORD_FLOATS: usize = 12;

/// Запись частицы для рендера (48 байт): билборд строит VS.
#[derive(Clone, Copy, Debug)]
pub struct ParticleRecord {
    pub pos: Vec3,
    pub size: f32,
    /// RGBA в линейном пространстве.
    pub color: [f32; 4],
    /// Угол в плоскости экрана (радианы).
    pub rot: f32,
    /// Растяжка по скорости (множитель длины; 0 — круглый билборд).
    pub stretch: f32,
    /// Скорость в VIEW-пространстве (xy; длина = скорость — по ней
    /// растягивается квад).
    pub vel_view: [f32; 2],
}

impl ParticleRecord {
    /// Плоская запись (порядок зеркалит shaders/particles.wgsl).
    pub fn write(&self, out: &mut Vec<f32>) {
        out.extend_from_slice(&[self.pos.x, self.pos.y, self.pos.z, self.size]);
        out.extend_from_slice(&self.color);
        out.extend_from_slice(&[self.rot, self.stretch, self.vel_view[0], self.vel_view[1]]);
    }
}

/// Один дро-батч системы: диапазон записей + состояние пайплайна.
#[derive(Clone, Debug)]
pub struct ParticleDraw {
    /// Индекс первой записи в общем буфере.
    pub first: u32,
    pub count: u32,
    /// Слой текстуры в material-массиве (0 — белый).
    pub texture_layer: u32,
    /// Additive-блендинг (иначе alpha).
    pub additive: bool,
    /// Глубина fade мягких частиц (0 — выкл).
    pub soft: f32,
}

/// Кадр частиц: единственное, что уходит в рендер (как skin_palette).
#[derive(Clone, Default, Debug)]
pub struct ParticleFrame {
    /// Плоский массив записей (12 f32 на частицу).
    pub records: Vec<f32>,
    pub draws: Vec<ParticleDraw>,
}

impl ParticleFrame {
    pub fn is_empty(&self) -> bool {
        self.draws.iter().all(|d| d.count == 0)
    }
}

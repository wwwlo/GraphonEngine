//! Снапшот кадра — единственное, что рендер знает о сцене (урок Bevy:
//! extract-снапшот из игрового мира). Симуляция и рендер разделены типами;
//! рендер-поток и double-buffer миров добавятся в фазе 4 без смены контракта.

use std::sync::Arc;

use glam::{Mat4, Vec3};

use crate::debug_view::DebugView;
use crate::mesh::{MeshId, MeshLibrary};
use crate::shader_graph::ShaderGraph;
use crate::textures::TextureLibrary;

/// Transparent compositing policy selected in the editor render preferences.
/// Replace/refraction requires sorted rendering even when OIT is requested.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransparencyMode {
    WeightedOit,
    Sorted,
    Hybrid,
    #[default]
    #[serde(other)]
    Auto,
}

impl TransparencyMode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Hybrid, Self::WeightedOit, Self::Sorted];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::WeightedOit => "Weighted OIT",
            Self::Sorted => "Sorted",
            Self::Hybrid => "Hybrid Layered",
        }
    }

    pub const fn uses_hybrid(self, has_draws: bool, has_refraction: bool) -> bool {
        has_draws
            && (matches!(self, Self::Hybrid) || (matches!(self, Self::Auto) && has_refraction))
    }

    pub const fn uses_weighted_oit(self, has_transparent: bool, all_compatible: bool) -> bool {
        match self {
            Self::Sorted | Self::Hybrid => false,
            Self::Auto | Self::WeightedOit => has_transparent && all_compatible,
        }
    }
}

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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MaterialSnapshot {
    /// Stock opaque raster culling. Shader graphs own their render state;
    /// transparent stock materials retain their two-sided optical contract.
    pub cull: crate::shader_graph::SgCull,
    pub albedo: Vec3,
    pub roughness: f32,
    pub metalness: f32,
    /// Emissive = albedo × интенсивность (пишется в LightBuffer прямо в GBuffer-пассе).
    pub emissive_intensity: f32,
    /// Процедурная шахматка по world XZ (для земли).
    pub checker: bool,
    /// Доля пропуска (webray диэлектрик): >0.5 — луч преломляется, не красится.
    pub transmission: f32,
    /// Сила просвета (backlight, ткань): множитель маски SSS при записи
    /// инстанса (transmission × sss_gain → params2.x); 1.0 — максимум
    /// (SSS_GAIN в light.wgsl). Webray не читает — стекло не задевает.
    pub sss_gain: f32,
    /// Показатель преломления (относительный на границе воздух→материал).
    pub ior: f32,
    pub glass_depth: bool,
    /// Слой альбедо-текстуры в material-массиве (этап 7b); 0 — без текстуры
    /// (белый слой: albedo × 1).
    pub texture: u32,
    /// Слой карты нормалей в ЛИНЕЙНОМ data-массиве (этап 44b); 0 — нет
    /// (гладкая поверхность). Тангент-пространство, RGB = тангент-нормаль.
    pub texture_normal: u32,
    /// Слой металл-шероховатости в data-массиве (44b); 0 — нет. Конвенция
    /// glTF: G = шероховатость, B = металличность; скаляры — множители.
    pub texture_mr: u32,
    /// Слой emissive-карты в material-массиве (44b, цветной sRGB); 0 — нет
    /// (свечение = albedo × интенсивность, как раньше).
    pub texture_emissive: u32,
    /// Порог среза альфы (листва): фрагмент с альбедо-альфой ниже порога
    /// отбрасывается (discard) в GBuffer и тенях. 0 — выключен; альфа
    /// берётся из альфа-канала альбедо-текстуры. Едет в Object.params3.w.
    pub alpha_cutoff: f32,
    /// Рендер-путь материала: false — deferred (gbuffer), true — forward
    /// (пасс forward_lit: shading поверх gi_applied; инстанс компактится
    /// cs_cull в третий регион списков, gbuffer рисует его masked-заливкой
    /// depth/velocity/mask). Едет в Object.params6.x.
    pub forward: bool,
    /// Режим альфа-среза: false — жёсткий порог alpha_cutoff, true — hashed
    /// alpha test (Wyman'17 scaled, хэш-порог из alpha_hash.wgsl; под TAA).
    /// Едет в Object.params6.y. Действует на обоих рендер-путях: deferred
    /// (mesh.wgsl) и forward (mesh_forward.wgsl); тени честат тот же флаг
    /// (shadow.wgsl/sg_shadow.wgsl) — силуэт совпадает бит-в-бит.
    pub alpha_hashed: bool,
    /// Mesh blend (depth fade): дистанция в метрах, на которой покрытие
    /// альфы гасится у пересечения с чужой геометрией (растворение через
    /// hashed-альфу; рекомендован режим alpha_hashed). 0 — выключен.
    /// Едет в Object.params6.z. В обоих opaque-путях инстанс исключается из
    /// Z-prepass (fs_prepass discard), а fill/gbuffer сэмплирует копию
    /// prepass-глубины (стадия fade_depth_copy). Тени фейд НЕ повторяют
    /// (силуэт тени полный) — принятое ограничение.
    pub fade_distance: f32,
    /// Шейдер-граф поверхности (этап SG2): uid ассета .gsg, 0 — дефолтный
    /// PBR-путь. CPU-поле: вариант пайплайна выбирает draw-группировка,
    /// GPU-запись Object не меняется (флаг в params2.z ставит stage).
    pub shader: u64,
    /// Ключ значений параметров граф-материала (SG8): группирует дро-слоты —
    /// одинаковые значения → один draw с одной uniform-страницей. Заполняет
    /// extract; 0 — у графа нет параметров.
    pub sg_params_key: u64,
    /// Хэш РЕЗОЛВНУТЫХ статических значений (SG11b): выбирает вариант
    /// пайплайна. 0 — статы по дефолтам.
    pub sg_statics_key: u64,
    /// Тесселяция (материал): подразделение + выдавливание по текстуре
    /// высот; None — выключена. Рендер строит план на меш из материалов
    /// инстансов (первый подходящий выигрывает — меш целиком).
    pub tess: Option<crate::tess::TessSettings>,
    /// Слой текстуры высот в ЛИНЕЙНОМ data-массиве (как normal/MR); 0 — нет
    /// (тесселяция без текстуры не планируется — высоту неоткуда взять).
    pub texture_height: u32,
    /// uid `.gmat` — ключ pass-chain материала; 0 — материал inline.
    pub material_asset: u64,
    /// Scene-owned reflection-plane binding; absent uses the legacy capture.
    pub planar_plane_id: Option<u64>,
    /// false — базовый шейдер не рисуется (материал целиком из pass-list).
    pub base_pass: bool,
}

impl Default for MaterialSnapshot {
    fn default() -> Self {
        MaterialSnapshot {
            cull: crate::shader_graph::SgCull::Off,
            albedo: Vec3::ONE,
            roughness: 1.0,
            metalness: 0.0,
            emissive_intensity: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            texture: 0,
            texture_normal: 0,
            texture_mr: 0,
            texture_emissive: 0,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            shader: 0,
            sg_params_key: 0,
            sg_statics_key: 0,
            tess: None,
            texture_height: 0,
            material_asset: 0,
            planar_plane_id: None,
            base_pass: true,
        }
    }
}

impl MaterialSnapshot {
    /// Материал «ассет потерян» (маджента, как missing-shader в Unity/UE):
    /// ссылка на .gmat задана, но не резолвится — рисуем заметную заглушку
    /// вместо тихого отката на inline-факторы объекта.
    pub fn missing_asset() -> Self {
        MaterialSnapshot {
            albedo: Vec3::new(1.0, 0.0, 1.0),
            ..Default::default()
        }
    }
}

/// Один отрисовываемый объект сцены.
#[derive(Clone, Debug, PartialEq)]
pub struct InstanceSnapshot {
    pub mesh: MeshId,
    pub model: Mat4,
    /// Трансформация прошлого кадра (velocity для TAA; у статики = model).
    pub prev_model: Mat4,
    pub material: MaterialSnapshot,
    /// Прозрачный (стекло): уходит в forward-списки куллинга, GBuffer не пишет.
    pub transparent: bool,
    /// Отбрасывает тени (этап 38a): false — объект исключён из теневых
    /// пассов («исключение из shadow map» — легитимная оптимизация NFS 2015).
    pub cast_shadows: bool,
    /// Tagged address in skin_palette. Dense base zero is valid for the first
    /// actor; an unskinned mesh never reads this field. Use SkinPaletteView
    /// rather than slicing by the source skeleton's joint count.
    pub skin_base: u32,
    /// Поверхность меша (41c): 0 у не-секционных; секционный снапшот — один
    /// на поверхность, рисуется диапазоном индексов (SURF-блок .gem).
    pub section: u32,
    /// Рисуется через CPU-бакеты (41c): шейдер-граф ИЛИ секционные материалы.
    /// cull исключает такой инстанс из indirect-списков (params2.z), тени
    /// несёт только section 0.
    pub sectioned: bool,
    /// Стабильный id объекта (49c): ключ гистерезиса выбора LOD в рендере.
    pub object_id: u64,
    /// Принудительный уровень (49c): Some(k) — всегда уровень k (пин ссылки
    /// `#base_LODk` или ручной оверрайд инспектора); None — авто-выбор.
    pub lod_override: Option<u8>,
    /// Incoming coverage in (0,1), negative on the complementary outgoing draw.
    /// Zero is a single opaque draw. Both streams share object_id and skin_base.
    pub lod_fade: f32,
    /// Морф-веса (51d): слитые аниматором веса по морфам меша [0..1];
    /// пусто — обычный draw без морф-данных. Доставка до draw — будущий
    /// этап (flags/buffer по аналогии с CPU-бейком GRAPHON_MORPH).
    pub morph_weights: Vec<f32>,
    /// Код reflection-пробы (этап Г плана «отражения объектами сцены»;
    /// едет в mask GBuffer биты 25..29 через params6.w): 0 — Blend (авто,
    /// перебор по весу), 1 — Off (пробы выключены на объекте),
    /// 2+n — Simple (только слот n активного списка кадра).
    pub refl_probe: u8,
}

impl InstanceSnapshot {
    /// Explicit depth/color/shadow routing, independent of model winding.
    /// Even singular models remain grouped, with a conservative Off PSO.
    pub(crate) fn uses_sided_pbr(&self) -> bool {
        self.material.shader == 0
            && self.material.cull != crate::shader_graph::SgCull::Off
            && !self.transparent
    }
}

/// Deferred-декаль: проецируется вдоль локальной Y на геометрию (пятно).
/// Текстурные каналы берутся из пулов кадра `material_tex`/`material_data_tex`
/// по индексам слоёв (слой 0 = «нет», конвенция пула).
#[derive(Clone, Copy, Debug)]
pub struct DecalSnapshot {
    /// Stable scene entity ID; zero denotes an anonymous transient projector.
    pub id: u64,
    /// Decal Shader Graph UID (0 = fixed-function material).
    pub shader: u64,
    /// Compiled graph identity (including static parameter choices).
    pub sg_identity_hash: u64,
    /// Dynamic parameter page key, independent of the compiled variant.
    pub sg_params_key: u64,
    /// Мировая трансформация объёма декали (Y бокса — нормаль поверхности).
    pub model: Mat4,
    /// Обратная (для проецирования мировых точек в локаль декали).
    pub inv_model: Mat4,
    /// Tint: с albedo-текстурой — множитель, без неё — сам цвет пятна.
    pub color: Vec3,
    /// Пиковая непрозрачность в центре пятна.
    pub alpha: f32,
    /// Override шероховатости (множится на G-канал MR-карты).
    pub roughness: f32,
    /// Металличность при отсутствии MR-карты (lerp в GBuffer2.r).
    pub metal: f32,
    /// Слой альбедо в `material_tex` (0 = нет).
    pub albedo_layer: u32,
    /// Слой normal-карты в `material_data_tex` (0 = нет).
    pub normal_layer: u32,
    /// Слой MR-карты в `material_data_tex` (0 = нет; G — множитель
    /// шероховатости, B — металл, как у мешей 44b).
    pub mr_layer: u32,
    /// Что блендить: биты [`decal_blend`].
    pub blend: u32,
}

/// Флаги каналов декали ([`DecalSnapshot::blend`]): что лерпится в GBuffer.
/// Пасс читает копии GBuffer0/1/2 и смешивает сам — у пайплайна blend
/// выключен, поэтому флаг честно «канал не трогаем», а не подменяет значение.
pub mod decal_blend {
    /// Альбедо (RGB GBuffer0).
    pub const ALBEDO: u32 = 1 << 0;
    /// Нормаль (RG GBuffer1); без normal-карты — «мокрое пятно» к вертикали.
    pub const NORMAL: u32 = 1 << 1;
    /// Шероховатость (B GBuffer1).
    pub const ROUGH: u32 = 1 << 2;
    /// Металличность (R GBuffer2).
    pub const METAL: u32 = 1 << 3;
    /// Поведение прежнего «пятна» без материала: цвет + мокрые нормали +
    /// шероховатость.
    pub const WET_STAIN: u32 = ALBEDO | NORMAL | ROUGH;
}

/// Направленный свет (солнце).
#[derive(Clone, Copy, Debug)]
pub struct DirectionalSnapshot {
    /// Нормализованное направление ОТ сцены К солнцу.
    pub dir_to_light: Vec3,
    pub color: Vec3,
    pub intensity: f32,
    /// Размер источника для PCSS — tan углового радиуса солнечного диска.
    /// 0 — жёсткие тени; дефолт 0.14 (прежняя константа SOFT марча).
    pub sun_size: f32,
}

/// Дефолт радиуса GTAO, м (масштаб щелей/стыков). Подобран на глаз —
/// бывшая константа GTAO_RADIUS в gtao.wgsl.
pub const DEFAULT_GTAO_RADIUS: f32 = 0.5;
/// Дефолт игрового усиления окклюзии (0 — без затемнения); бывшая
/// константа GTAO_STRENGTH в gtao.wgsl.
pub const DEFAULT_GTAO_INTENSITY: f32 = 4.0;
/// Дефолт степени кривой значения (GTAO_FINAL_VALUE_POWER).
pub const DEFAULT_GTAO_POWER: f32 = 2.2;

/// Настройки SSAO (GTAO) сцены — правятся в узле «Мир» (как SSAO в Godot
/// WorldEnvironment). Дефолты = прежние константы gtao.wgsl: сцена без
/// секции ssao выглядит в точности как до настройки. Сериализуется в .ges
/// напрямую (плоские f32/bool — как SgParamValue в GesSettings).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SsaoSettings {
    pub enabled: bool,
    /// Радиус эффекта, м (GTAO_RADIUS): масштаб щелей/стыков.
    pub radius: f32,
    /// Игровое усиление окклюзии (GTAO_STRENGTH): 0 — без затемнения.
    pub intensity: f32,
    /// Степень кривой значения (GTAO_FINAL_VALUE_POWER).
    pub power: f32,
}

impl Default for SsaoSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            radius: DEFAULT_GTAO_RADIUS,
            intensity: DEFAULT_GTAO_INTENSITY,
            power: DEFAULT_GTAO_POWER,
        }
    }
}

impl SsaoSettings {
    /// Дефолт не пишется в .ges (канонический дамп стабилен).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Дефолт радиуса SAO, м (view-space диск, порт fSAORadius из GShade
/// SSAO.fx — там ~0.5–1.0 при fSAOIntensity 2).
pub const DEFAULT_SAO_RADIUS: f32 = 0.5;
/// Дефолт bias SAO (порт fSAOBias: отсечка vn < bias против banding).
pub const DEFAULT_SAO_BIAS: f32 = 0.05;
/// Дефолт усиления окклюзии SAO (порт fSAOIntensity; 0 — без затемнения).
pub const DEFAULT_SAO_INTENSITY: f32 = 2.0;

/// Настройки SAO (Scalable Ambient Obscurance, порт техники AO_SAO из
/// GShade SSAO.fx) — независимый второй AO поверх GTAO: light-пасс
/// умножает ambient на min(gtao, sao). Дефолт выключен — сцена без
/// секции sao выглядит в точности как до фичи. Сериализуется в .ges
/// напрямую (как SsaoSettings).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SaoSettings {
    pub enabled: bool,
    /// Радиус диска сэмплов, м view-space (fSAORadius).
    pub radius: f32,
    /// Отсечка vn < bias против banding на гладких поверхностях (fSAOBias).
    pub bias: f32,
    /// Игровое усиление окклюзии (fSAOIntensity): 0 — без затемнения.
    pub intensity: f32,
}

impl Default for SaoSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            radius: DEFAULT_SAO_RADIUS,
            bias: DEFAULT_SAO_BIAS,
            intensity: DEFAULT_SAO_INTENSITY,
        }
    }
}

impl SaoSettings {
    /// Дефолт не пишется в .ges (канонический дамп стабилен).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Настройки окклюзионного куллинга (Hi-Z против пирамиды глубины кадра N−1;
/// тест в cs_cull). Дефолт выключен — сцена без секции occlusion выглядит
/// в точности как до фичи (как SSAO: default = прежнее поведение).
/// Сериализуется в .ges напрямую (как SsaoSettings).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct OcclusionSettings {
    pub enabled: bool,
    /// Сколько кадров подряд инстанс должен быть в окклюзии, чтобы его
    /// выкинули (темпоральный гистерезис против поппинга).
    pub frames: u32,
    /// Глубинный запас теста (в единицах NDC z ∈ [0,1]): запас против
    /// квантования Depth32Float на тонких стенах.
    pub margin: f32,
    /// Сдвиг выбора mip пирамиды (−2..2): плюс — крупнее мип, дальше
    /// смотрим (консервативнее), минус — мельче (агрессивнее).
    pub mip_bias: f32,
    /// Opt-in current-frame depth and MAX hierarchy, ready for late recovery.
    pub early_prepass: bool,
    /// Resolve history candidates against current depth before shading.
    pub two_phase: bool,
    /// Maximum covered Hi-Z cells per candidate; coarsen conservatively.
    pub max_hiz_cells: u32,
    /// Bypass history on small scenes to avoid unnecessary Hi-Z work.
    pub min_instances: u32,
    /// Periodic asynchronous classification/overflow counters.
    pub diagnostics: bool,
}

impl Default for OcclusionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            frames: 2,
            margin: 0.002,
            mip_bias: 0.0,
            early_prepass: false,
            two_phase: false,
            max_hiz_cells: 64,
            min_instances: 0,
            diagnostics: true,
        }
    }
}

impl OcclusionSettings {
    pub fn active(&self, instances: usize) -> bool {
        self.enabled && instances >= self.min_instances as usize
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Дефолт границ каскадов, м (splits у ShadowSettings): абсолютные метры
/// под дефолтную камеру редактора (far 80; прежняя λ-кривая [50, 108, 230]
/// была настроена под 1000 м и схлопывалась validated() под far 80);
/// последний каскад — min(max_distance, far камеры).
pub const DEFAULT_SHADOW_SPLITS: [f32; 3] = [4.0, 8.6, 18.4];
/// Дефолт разрешения карты на каскад, px (как «Shadow Resolution» Unity;
/// атлас = 2×карта по стороне — тайлы 2×2).
pub const DEFAULT_SHADOW_CASCADE_SIZE: u32 = 2048;
/// Дефолт slope-порога марша полутени в теневых текселях (бывшая
/// константа 0.8 в shadow_march.wgsl).
pub const DEFAULT_SHADOW_DEPTH_BIAS: f32 = 0.8;
/// Дефолт normal-offset'а приёмника в теневых текселях (бывшая
/// константа 1.5 в shadow_march.wgsl).
pub const DEFAULT_SHADOW_NORMAL_BIAS: f32 = 1.5;
/// Диапазон разрешения карты на каскад (аналог Shadow Resolution Unity:
/// 128…4096 px; атлас = 2×карта).
pub const SHADOW_CASCADE_MIN: u32 = 128;
pub const SHADOW_CASCADE_MAX: u32 = 4096;

/// Настройки теней солнца сцены — правятся в узле «Мир» (аналог секции
/// Shadows Unity: дальность/каскады/сплиты/bias/качество). Дефолты =
/// прежние константы движка: сцена без секции shadows выглядит в точности
/// как до настройки. Сериализуется в .ges напрямую (как SsaoSettings).
///
/// Сплиты — абсолютные view-дистанции границ каскадов 0/1, 1/2, 2/3 в
/// метрах от камеры; каскад N≥1 заканчивается splits[N−1], последний —
/// max_distance (как «Last Border» Unity).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(from = "ShadowSettingsWire")]
pub struct ShadowSettings {
    #[serde(default, skip_serializing_if = "DitheringSettings::is_default")]
    pub dithering: DitheringSettings,
    #[serde(default, skip_serializing_if = "ShadowDenoiserSettings::is_default")]
    pub denoiser: ShadowDenoiserSettings,
    /// Экранные контактные тени солнца; старые сцены сохраняют прежний вид.
    #[serde(default, skip_serializing_if = "ContactShadowSettings::is_default")]
    pub contact: ContactShadowSettings,
    /// Дальность теней (view-дистанция последнего каскада), м; ≥ far
    /// камеры — поведение прежнее, без фейда.
    pub max_distance: f32,
    /// Добавка к радиусу слайса в пэде каскадов к солнцу, м (аналог
    /// pancake_size Godot): ловит кастеры выше/позади среза, которых
    /// радиусного пэда не хватает. serde(default) у ПОЛЯ даёт 0.0 —
    /// старые .ges без поля грузятся через default-функцию с дефолтом.
    #[serde(default = "default_shadow_near_pad")]
    pub near_pad: f32,
    /// Число каскадов CSM 1..=4 (тайлы атласа 2×2).
    pub cascades: u32,
    /// Границы каскадов, м (используются первые cascades−1 значений).
    pub splits: [f32; 3],
    /// Разрешение карты на каскад, px (степень двойки 128..=4096) — как
    /// «Shadow Resolution» Unity; атлас = 2×карта (тайлы 2×2). Бывшее
    /// поле sun_atlas_size (атлас) читается алиасом, значение трактуется
    /// как карта.
    #[serde(alias = "sun_atlas_size")]
    pub cascade_size: u32,
    /// Slope-порог марша полутени в теневых текселях (аналог Depth Bias
    /// Unity): больше — агрессивнее отсечка acne, толще контакт.
    pub depth_bias: f32,
    /// Normal-offset приёмника в теневых текселях (аналог Normal Bias
    /// Unity): приподнимает точку шейдинга над поверхностью против
    /// полос acne на наклонных гранях.
    pub normal_bias: f32,
    /// Мягкие тени (полутени PCSS-марша) вкл; выкл — один жёсткий
    /// центральный тап (дешёвый хард-шэдоу без полутеней).
    pub soft_shadows: bool,
    /// Пространственный blur поля видимости теней (шум PCSS-марча).
    pub blur_enabled: bool,
    /// Радиус blur в пикселях экрана (1..8).
    pub blur_radius: f32,
}

/// Independent camera reconstruction quality settings.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DitheringSettings {
    pub complementary_alpha: bool,
    pub camera_two_frame: bool,
    /// Full foreground/background coverage replay and spatial reconstruction.
    pub full_coverage: bool,
    /// Experimental antithetic phases; stable ranks are the default.
    pub alternate_phases: bool,
    pub temporal: bool,
    pub max_history: u32,
    pub spatial: bool,
    pub atrous_iterations: u32,
    pub variance_sensitivity: f32,
    pub normal_sharpness: f32,
    pub adaptive_tiles: bool,
}

impl Default for DitheringSettings {
    fn default() -> Self {
        Self {
            complementary_alpha: false,
            camera_two_frame: false,
            full_coverage: false,
            alternate_phases: false,
            temporal: true,
            max_history: 2,
            spatial: true,
            atrous_iterations: 3,
            variance_sensitivity: 2.0,
            normal_sharpness: 32.0,
            adaptive_tiles: true,
        }
    }
}

impl DitheringSettings {
    pub fn strict_camera(self) -> bool {
        self.complementary_alpha && self.camera_two_frame
    }

    /// Alternate ranks only when the camera can combine two raw samples.
    /// A single-frame blue-noise mask must stay stable in world space.
    pub fn alternates_alpha(self) -> bool {
        self.strict_camera()
            && self.full_coverage
            && self.alternate_phases
            && self.temporal
            && self.max_history >= 2
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn sanitized(self) -> Self {
        let defaults = Self::default();
        Self {
            max_history: self.max_history.clamp(1, 2),
            atrous_iterations: self.atrous_iterations.min(5),
            variance_sensitivity: if self.variance_sensitivity.is_finite() {
                self.variance_sensitivity.clamp(0.1, 8.0)
            } else {
                defaults.variance_sensitivity
            },
            normal_sharpness: if self.normal_sharpness.is_finite() {
                self.normal_sharpness.clamp(1.0, 128.0)
            } else {
                defaults.normal_sharpness
            },
            ..self
        }
    }
}

// Read legacy keys only at the scene boundary. Explicit new settings win.
#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct LegacyShadowDenoiser {
    #[serde(flatten)]
    shadow: ShadowDenoiserSettings,
    complementary_alpha: Option<bool>,
    camera_two_frame: Option<bool>,
}

impl LegacyShadowDenoiser {
    fn dithering(&self) -> DitheringSettings {
        if self.complementary_alpha.is_none() && self.camera_two_frame.is_none() {
            return DitheringSettings::default();
        }
        let shadow = self.shadow;
        DitheringSettings {
            complementary_alpha: self.complementary_alpha.unwrap_or(false),
            camera_two_frame: self.camera_two_frame.unwrap_or(false),
            full_coverage: false,
            alternate_phases: false,
            temporal: shadow.temporal,
            max_history: shadow.max_history,
            spatial: shadow.spatial,
            atrous_iterations: shadow.atrous_iterations,
            variance_sensitivity: shadow.variance_sensitivity,
            normal_sharpness: shadow.normal_sharpness,
            adaptive_tiles: shadow.adaptive_tiles,
        }
        .sanitized()
    }
}

#[derive(serde::Deserialize)]
struct ShadowSettingsWire {
    #[serde(default)]
    denoiser: LegacyShadowDenoiser,
    #[serde(default)]
    dithering: Option<DitheringSettings>,
    /// Экранные контактные тени солнца; старые сцены сохраняют прежний вид.
    #[serde(default)]
    contact: ContactShadowSettings,
    /// Дальность теней (view-дистанция последнего каскада), м; ≥ far
    /// камеры — поведение прежнее, без фейда.
    max_distance: f32,
    /// Добавка к радиусу слайса в пэде каскадов к солнцу, м (аналог
    /// pancake_size Godot): ловит кастеры выше/позади среза, которых
    /// радиусного пэда не хватает. serde(default) у ПОЛЯ даёт 0.0 —
    /// старые .ges без поля грузятся через default-функцию с дефолтом.
    #[serde(default = "default_shadow_near_pad")]
    near_pad: f32,
    /// Число каскадов CSM 1..=4 (тайлы атласа 2×2).
    cascades: u32,
    /// Границы каскадов, м (используются первые cascades−1 значений).
    splits: [f32; 3],
    /// Разрешение карты на каскад, px (степень двойки 128..=4096) — как
    /// «Shadow Resolution» Unity; атлас = 2×карта (тайлы 2×2). Бывшее
    /// поле sun_atlas_size (атлас) читается алиасом, значение трактуется
    /// как карта.
    #[serde(alias = "sun_atlas_size")]
    cascade_size: u32,
    /// Slope-порог марша полутени в теневых текселях (аналог Depth Bias
    /// Unity): больше — агрессивнее отсечка acne, толще контакт.
    depth_bias: f32,
    /// Normal-offset приёмника в теневых текселях (аналог Normal Bias
    /// Unity): приподнимает точку шейдинга над поверхностью против
    /// полос acne на наклонных гранях.
    normal_bias: f32,
    /// Мягкие тени (полутени PCSS-марша) вкл; выкл — один жёсткий
    /// центральный тап (дешёвый хард-шэдоу без полутеней).
    soft_shadows: bool,
    /// Пространственный blur поля видимости теней (шум PCSS-марча).
    blur_enabled: bool,
    /// Радиус blur в пикселях экрана (1..8).
    blur_radius: f32,
}

impl From<ShadowSettingsWire> for ShadowSettings {
    fn from(wire: ShadowSettingsWire) -> Self {
        Self {
            dithering: wire
                .dithering
                .unwrap_or_else(|| wire.denoiser.dithering())
                .sanitized(),
            denoiser: wire.denoiser.shadow,
            contact: wire.contact,
            max_distance: wire.max_distance,
            near_pad: wire.near_pad,
            cascades: wire.cascades,
            splits: wire.splits,
            cascade_size: wire.cascade_size,
            depth_bias: wire.depth_bias,
            normal_bias: wire.normal_bias,
            soft_shadows: wire.soft_shadows,
            blur_enabled: wire.blur_enabled,
            blur_radius: wire.blur_radius,
        }
    }
}

/// Opt-in variance-guided CSM shadow filtering. Disabled keeps legacy blur/TAA.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ShadowDenoiserSettings {
    pub enabled: bool,
    pub temporal: bool,
    pub max_history: u32,
    pub spatial: bool,
    pub atrous_iterations: u32,
    pub variance_sensitivity: f32,
    pub normal_sharpness: f32,
    /// Restrict spatial support to the producer's physical penumbra.
    pub penumbra_aware: bool,
    /// Local light emitter radius in metres, not its attenuation range.
    pub local_source_radius: f32,
    pub local_shadows: bool,
    pub contact_shadows: bool,
    pub adaptive_tiles: bool,
    /// Request extra independent RT rays for noisy previous-frame tiles.
    pub adaptive_rays: bool,
    pub async_compute: bool,
    /// Local atlas VGSF working resolution (half or quarter).
    pub local_resolution_divisor: u32,
}

impl Default for ShadowDenoiserSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            temporal: true,
            max_history: 32,
            spatial: true,
            atrous_iterations: 3,
            variance_sensitivity: 2.0,
            normal_sharpness: 32.0,
            penumbra_aware: true,
            local_source_radius: 0.05,
            local_shadows: true,
            contact_shadows: true,
            adaptive_tiles: true,
            adaptive_rays: true,
            async_compute: true,
            local_resolution_divisor: 2,
        }
    }
}

impl ShadowDenoiserSettings {
    /// Apply a quality preset without changing enable flags or emitter radius.
    pub fn apply_quality(&mut self, quality: u32) {
        let (iterations, history, divisor) =
            [(1, 8, 4), (2, 16, 2), (3, 32, 2), (5, 64, 2)][quality.min(3) as usize];
        self.spatial = true;
        self.temporal = true;
        self.atrous_iterations = iterations;
        self.max_history = history;
        self.local_resolution_divisor = divisor;
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn sanitized(self) -> Self {
        Self {
            max_history: self.max_history.clamp(1, 64),
            local_resolution_divisor: if self.local_resolution_divisor == 4 {
                4
            } else {
                2
            },
            atrous_iterations: self.atrous_iterations.min(5),
            variance_sensitivity: if self.variance_sensitivity.is_finite() {
                self.variance_sensitivity.clamp(0.1, 8.0)
            } else {
                Self::default().variance_sensitivity
            },
            local_source_radius: if self.local_source_radius.is_finite() {
                self.local_source_radius.clamp(0.0, 10.0)
            } else {
                Self::default().local_source_radius
            },
            normal_sharpness: if self.normal_sharpness.is_finite() {
                self.normal_sharpness.clamp(1.0, 128.0)
            } else {
                Self::default().normal_sharpness
            },
            ..self
        }
    }
}

/// Параметры короткого луча к солнцу, в мировых метрах.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ContactShadowSettings {
    pub hierarchical: bool,
    /// Use the selected triangle RT backend on screen-space misses.
    pub hybrid: bool,
    /// Linear trace resolution divisor: 1, 2 or 4.
    pub trace_divisor: u32,
    pub adaptive_steps: bool,
    pub temporal: bool,
    pub spatial: bool,
    pub max_local_lights: u32,
    /// Per-light overrides keyed by persistent scene node ID.
    #[serde(
        deserialize_with = "deserialize_contact_overrides",
        serialize_with = "serialize_contact_overrides",
        skip_serializing_if = "contact_overrides_empty"
    )]
    pub local_overrides: [ContactLightOverride; MAX_POINT_LIGHTS],
    pub enabled: bool,
    pub ray_length: f32,
    pub max_distance: f32,
    pub thickness: f32,
    pub normal_bias: f32,
    pub intensity: f32,
    pub max_steps: u32,
}

impl Default for ContactShadowSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            hierarchical: true,
            hybrid: false,
            trace_divisor: 2,
            adaptive_steps: false,
            temporal: true,
            spatial: true,
            max_local_lights: 4,
            local_overrides: [ContactLightOverride::default(); MAX_POINT_LIGHTS],
            ray_length: 0.5,
            max_distance: 30.0,
            thickness: 0.02,
            normal_bias: 0.005,
            intensity: 1.0,
            max_steps: 24,
        }
    }
}

impl ContactShadowSettings {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let finite = |v: f32, fallback: f32, lo: f32, hi: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            }
        };
        Self {
            enabled: self.enabled,
            hierarchical: self.hierarchical,
            hybrid: self.hybrid,
            trace_divisor: match self.trace_divisor {
                1 => 1,
                4 => 4,
                _ => 2,
            },
            adaptive_steps: self.adaptive_steps,
            temporal: self.temporal,
            spatial: self.spatial,
            max_local_lights: self.max_local_lights.min(4),
            local_overrides: self.local_overrides.map(ContactLightOverride::sanitized),
            ray_length: finite(self.ray_length, d.ray_length, 0.01, 10.0),
            max_distance: finite(self.max_distance, d.max_distance, 0.1, 5000.0),
            thickness: finite(self.thickness, d.thickness, 0.001, 1.0),
            normal_bias: finite(self.normal_bias, d.normal_bias, 0.0, 0.1),
            intensity: finite(self.intensity, d.intensity, 0.0, 1.0),
            max_steps: self.max_steps.clamp(1, 128),
        }
    }

    /// Returns strength and ray-length multiplier for the current light.
    pub fn local_light(&self, id: u64, casts_shadows: bool) -> [f32; 2] {
        let entry = self
            .local_overrides
            .iter()
            .find(|e| e.id != 0 && e.id == id);
        let (strength, length) = entry.map_or((1.0, 1.0), |e| {
            let e = e.sanitized();
            (e.strength, e.length_scale)
        });
        [if casts_shadows { strength } else { 0.0 }, length]
    }

    pub(crate) fn active(self, snapshot: &RenderSnapshot) -> bool {
        let s = self.sanitized();
        s.enabled
            && s.intensity > 0.0
            && snapshot.shadows_enabled
            && (snapshot.sun.is_some_and(|sun| sun.intensity > 0.0)
                || (s.max_local_lights > 0 && snapshot.lights.iter().any(|l| l.contact[0] > 0.0)))
    }

    pub(crate) fn uniform_words(self, enabled: bool) -> [f32; 8] {
        let s = self.sanitized();
        [
            if s.enabled && enabled { 1.0 } else { 0.0 },
            s.ray_length,
            s.max_distance,
            s.thickness,
            s.normal_bias,
            s.intensity,
            s.max_steps as f32,
            (s.max_local_lights
                | (u32::from(s.hierarchical) << 3)
                | (u32::from(s.temporal) << 4)
                | (u32::from(s.adaptive_steps) << 5)) as f32,
        ]
    }
}

/// ID zero is unused. A zero strength explicitly disables the local light.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ContactLightOverride {
    pub id: u64,
    pub strength: f32,
    pub length_scale: f32,
}

impl Default for ContactLightOverride {
    fn default() -> Self {
        Self {
            id: 0,
            strength: 1.0,
            length_scale: 1.0,
        }
    }
}

impl ContactLightOverride {
    fn sanitized(self) -> Self {
        Self {
            id: self.id,
            strength: if self.strength.is_finite() {
                self.strength.clamp(0.0, 1.0)
            } else {
                1.0
            },
            length_scale: if self.length_scale.is_finite() {
                self.length_scale.clamp(0.1, 4.0)
            } else {
                1.0
            },
        }
    }
}

fn contact_overrides_empty(entries: &[ContactLightOverride; MAX_POINT_LIGHTS]) -> bool {
    entries.iter().all(|e| e.id == 0)
}

fn deserialize_contact_overrides<'de, D>(
    deserializer: D,
) -> Result<[ContactLightOverride; MAX_POINT_LIGHTS], D::Error>
where
    D: serde::Deserializer<'de>,
{
    let values = <Vec<ContactLightOverride> as serde::Deserialize>::deserialize(deserializer)?;
    if values.len() > MAX_POINT_LIGHTS {
        return Err(serde::de::Error::custom("too many contact light overrides"));
    }
    let mut entries = [ContactLightOverride::default(); MAX_POINT_LIGHTS];
    entries[..values.len()].copy_from_slice(&values);
    Ok(entries)
}

fn serialize_contact_overrides<S>(
    entries: &[ContactLightOverride; MAX_POINT_LIGHTS],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let values: Vec<_> = entries.iter().filter(|e| e.id != 0).collect();
    serde::Serialize::serialize(&values, serializer)
}

#[cfg(test)]
mod contact_shadow_settings_tests {
    use super::*;

    #[test]
    fn overrides_follow_node_id_and_cast_flag() {
        let mut settings = ContactShadowSettings::default();
        settings.local_overrides[0] = ContactLightOverride {
            id: 42,
            strength: 0.5,
            length_scale: 2.0,
        };
        assert_eq!(settings.local_light(42, true), [0.5, 2.0]);
        assert_eq!(settings.local_light(43, true), [1.0, 1.0]);
        assert_eq!(settings.local_light(42, false), [0.0, 2.0]);
        settings.max_local_lights = 99;
        assert_eq!(settings.uniform_words(true)[7], 28.0);
    }

    #[test]
    fn legacy_defaults_are_neutral_and_invalid_values_are_sanitized() {
        let d = ContactShadowSettings::default();
        assert_eq!(d.uniform_words(true)[0], 0.0);
        let s = ContactShadowSettings {
            enabled: true,
            ray_length: f32::NAN,
            max_distance: -1.0,
            thickness: f32::INFINITY,
            normal_bias: -1.0,
            intensity: 2.0,
            max_steps: u32::MAX,
            ..d
        }
        .sanitized();
        assert_eq!(s.ray_length, d.ray_length);
        assert_eq!(s.thickness, d.thickness);
        assert_eq!(s.max_distance, 0.1);
        assert_eq!(s.normal_bias, 0.0);
        assert_eq!(s.intensity, 1.0);
        assert_eq!(s.max_steps, 128);
        assert_eq!(s.trace_divisor, 2);
        assert_eq!(s.uniform_words(false)[0], 0.0);
        assert_eq!(s.uniform_words(true)[0], 1.0);
    }
}

impl Default for ShadowSettings {
    fn default() -> Self {
        Self {
            denoiser: ShadowDenoiserSettings::default(),
            dithering: DitheringSettings::default(),
            contact: ContactShadowSettings::default(),
            max_distance: DEFAULT_SHADOW_MAX_DISTANCE,
            near_pad: DEFAULT_SHADOW_NEAR_PAD,
            cascades: DEFAULT_SHADOW_CASCADES,
            splits: DEFAULT_SHADOW_SPLITS,
            cascade_size: DEFAULT_SHADOW_CASCADE_SIZE,
            depth_bias: DEFAULT_SHADOW_DEPTH_BIAS,
            normal_bias: DEFAULT_SHADOW_NORMAL_BIAS,
            soft_shadows: true,
            blur_enabled: false,
            blur_radius: 2.0,
        }
    }
}

impl ShadowSettings {
    /// Strict camera is the only temporal owner; saved VGSF values are unchanged.
    pub(crate) fn upstream_denoiser(self) -> ShadowDenoiserSettings {
        let mut settings = self.denoiser.sanitized();
        if self.dithering.strict_camera() {
            settings.temporal = false;
            settings.max_history = 1;
            settings.adaptive_rays = false;
        }
        settings
    }

    /// Дефолт не пишется в .ges (канонический дамп стабилен).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// Копия с подчисткой грязных значений (NaN/инфинити → дефолты) —
    /// вызывать на границе мир→снапшот и после десериализации .ges.
    pub fn sanitized(&self) -> Self {
        let mut s = *self;
        s.contact = s.contact.sanitized();
        s.denoiser = s.denoiser.sanitized();
        s.dithering = s.dithering.sanitized();
        // Мусор (NaN/≤0) → дефолт, как прежний render_prefs; сверху кламп.
        if !s.max_distance.is_finite() || s.max_distance < 1.0 {
            s.max_distance = DEFAULT_SHADOW_MAX_DISTANCE;
        }
        s.max_distance = s.max_distance.min(5000.0);
        s.cascades = s
            .cascades
            .clamp(1, crate::draw_list::SHADOW_CASCADES as u32);
        for (i, v) in s.splits.iter_mut().enumerate() {
            if !v.is_finite() {
                *v = DEFAULT_SHADOW_SPLITS[i];
            }
        }
        // К БЛИЖАЙШЕЙ степени двойки в диапазоне (u32 NaN не бывает):
        // next_power_of_two округляет только вверх — слайдер застревал бы
        // на верхней границе при драге вниз.
        let lz = s.cascade_size.leading_zeros();
        let pow = 31u32.saturating_sub(lz); // floor(log2)
        let lower = 1u32 << pow;
        let upper = lower.saturating_mul(2);
        s.cascade_size = if s.cascade_size - lower <= upper - s.cascade_size {
            lower
        } else {
            upper
        }
        .clamp(SHADOW_CASCADE_MIN, SHADOW_CASCADE_MAX);
        if !s.depth_bias.is_finite() {
            s.depth_bias = DEFAULT_SHADOW_DEPTH_BIAS;
        }
        s.depth_bias = s.depth_bias.clamp(0.0, 4.0);
        if !s.normal_bias.is_finite() {
            s.normal_bias = DEFAULT_SHADOW_NORMAL_BIAS;
        }
        s.normal_bias = s.normal_bias.clamp(0.0, 8.0);
        if !s.blur_radius.is_finite() {
            s.blur_radius = 2.0;
        }
        s.blur_radius = s.blur_radius.clamp(1.0, 8.0);
        if !s.near_pad.is_finite() {
            s.near_pad = DEFAULT_SHADOW_NEAR_PAD;
        }
        s.near_pad = s.near_pad.clamp(0.0, 256.0);
        s
    }

    /// Границы каскадов view-дистанциями: первые cascades−1 валидных
    /// сплитов + max_distance. Монотонность и порядок гарантирует
    /// [`Self::validated`] — единственная точка входа для рендера.
    pub fn split_distances(&self) -> Vec<f32> {
        let mut out = Vec::with_capacity(self.cascades as usize);
        for &s in self.splits.iter().take(self.cascades as usize - 1) {
            out.push(s.min(self.max_distance));
        }
        out.push(self.max_distance);
        out
    }

    /// Границы под дальность кадра: сплиты — АБСОЛЮТНЫЕ метры, как заданы
    /// в узле «Мир» (раньше масштабировались под min(far, max_distance) —
    /// размер каскадов зависел от max_distance сцены: ручные 7 м давали
    /// 2.24 м при max 250 и 6.59 м при max 85). Последний каскад —
    /// min(max_distance, far_shadow); если far_shadow меньше сплита, хвост
    /// подтягивается вниз с сохранением монотонности (сосед сверху минус
    /// метр — как в [`Self::validated`]).
    pub fn split_distances_for(&self, far_shadow: f32) -> Vec<f32> {
        let last = self.max_distance.min(far_shadow);
        let mut tail = Vec::with_capacity(self.cascades as usize);
        let mut hi = last - 1.0;
        for &s in self.splits.iter().take(self.cascades as usize - 1).rev() {
            let v = s.min(hi).max(0.5);
            tail.push(v);
            hi = v - 1.0;
        }
        tail.reverse();
        tail.push(last);
        tail
    }

    /// Санитизация + монотонность сплитов: s0 < s1 < s2 ≤ max_distance
    /// (подтяжка С ХВОСТА — каждый сплит не выше следующего минус метр;
    /// снизу пол метра). Строгий порядок сохраняется, пока диапазона
    /// хватает (max_distance ≥ 1 + число сплитов — UI клампит 20+ м).
    /// После неё split_distances пригодны для fit_cascades без клампов.
    pub fn validated(&self) -> Self {
        let mut s = self.sanitized();
        let mut hi = s.max_distance;
        for v in s.splits.iter_mut().rev() {
            *v = v.min(hi).max(1.0);
            hi = *v - 1.0;
        }
        s
    }

    /// Сторона тайла-каскада в атласе, px — равна разрешению карты.
    pub fn tile_size(&self) -> u32 {
        self.cascade_size.max(1)
    }

    /// Сторона атласа теней солнца, px (2×2 тайла).
    pub fn atlas_size(&self) -> u32 {
        self.cascade_size.saturating_mul(2)
    }
}

/// Прожектор (этап 36): ось конуса и углы. `dir` — единичное направление
/// света (куда светит), уже посчитано на CPU из yaw/pitch.
#[derive(Clone, Copy, Debug)]
pub struct SpotSnapshot {
    pub dir: Vec3,
    /// Внешний угол раствора (полный), градусы.
    pub angle_deg: f32,
    /// Мягкость кромки 0..1 (внутренний конус = внешний × (1 − soft)).
    pub softness: f32,
}

/// Данные одного точечного источника.
#[derive(Clone, Copy, Debug)]
pub struct LightSnapshot {
    /// Persistent scene identity, independent of the current packed light slot.
    pub id: u64,
    pub position: Vec3,
    /// Contact strength and ray-length multiplier, resolved by scene ID.
    pub contact: [f32; 2],
    /// Цвет, уже умноженный на интенсивность.
    pub color: Vec3,
    pub radius: f32,
    /// Прожектор (этап 36); None — всенаправленный точечный.
    pub spot: Option<SpotSnapshot>,
    /// Отбрасывает тени (этап 38a): рендер отбирает такие огни в атлас
    /// точечных теней (кап — ближайшие к камере).
    pub cast_shadows: bool,
}

/// Параметры пост-стека (каталог Beautify 3): единый uniform-буфер PostParams
/// (15 × vec4 = 240 Б, зеркалит build_post_params в stage.rs и PostParams в
/// Дефолт порога bloom: солнечный пол с intensity 8.0 имеет HDR ≈ 1.05
/// и не светится; источники (солнце ~24, emissive 6, блики) — да. Подобран
/// на глаз по эталону сцены.
pub const DEFAULT_BLOOM_THRESHOLD: f32 = 1.5;
/// Дефолт мягкости колена bloom (доля порога).
pub const DEFAULT_BLOOM_KNEE: f32 = 0.5;
/// Дефолт силы bloom (множитель свечения в композите).
pub const DEFAULT_BLOOM_INTENSITY: f32 = 0.25;
/// Дефолт ключевого значения автоэкспозиции (средняя яркость-цель).
pub const DEFAULT_EXPOSURE_KEY: f32 = 0.18;
/// Порог включения автоэкспозиции: auto_exposure > 0.5 — adapted вместо
/// ручного exposure. Единственное условие для пасса exposure.rs И ветки
/// composite.wgsl — расхождение сломает картинку молча.
pub const AUTO_EXPOSURE_THRESHOLD: f32 = 0.5;

pub use crate::post_chain::{PostEffect, PostEffectOrder};

/// shaders/composite.wgsl). Все дефолты нейтральны — выключенный эффект не
/// меняет картинку (приём тумана: сила 0 = passthrough).
#[derive(Clone, Copy, Debug)]
pub struct PostSettingsSnapshot {
    pub motion_blur: crate::MotionBlurSettings,
    pub bokeh_dof: crate::BokehDofSettings,
    pub local_exposure: crate::LocalExposureSettings,
    pub lut3d: crate::Lut3dSettings,
    pub lens_dirt: crate::LensDirtSettings,
    pub anamorphic_streaks: crate::AnamorphicStreaksSettings,
    pub lens_distortion: crate::LensDistortionSettings,
    pub kuwahara: crate::KuwaharaSettings,
    pub sharpen_deblur: crate::SharpenDeblurSettings,
    pub order: PostEffectOrder,
    // Bloom (21b): порог с мягким коленом, сила, множитель радиуса.
    pub bloom_threshold: f32,
    pub bloom_knee: f32,
    pub bloom_intensity: f32,
    pub bloom_spread: f32,
    // Anamorphic-блики (21g): горизонтальный стрейч яркого пасса.
    pub anamorphic_intensity: f32,
    pub anamorphic_threshold: f32,
    // Sun lens flares (21g): ghosts/гало/окклюзия.
    pub flare_intensity: f32,
    pub flare_ghosts: f32,
    pub flare_halo: f32,
    pub flare_occlusion: f32,
    // Lens dirt (21g): оверлей поверх bloom.
    pub dirt_strength: f32,
    // DoF (21f): фокус и диапазон в мировых единицах; max_coc = 0 — выкл.
    pub dof_focus_dist: f32,
    pub dof_range: f32,
    pub dof_max_coc: f32,
    pub dof_radius: f32,
    // Автоэкспозиция (21e): 0 = ручная (snapshot.exposure), metering 0 = кадр, 1 = центр.
    pub auto_exposure: f32,
    pub exposure_key: f32,
    pub metering_center: f32,
    // Адаптация (21e): клампы и раздельные скорости.
    pub exposure_min: f32,
    pub exposure_max: f32,
    pub adapt_speed_up: f32,
    pub adapt_speed_down: f32,
    // Грейд (21c): нейтраль 1/1/0.
    pub saturation: f32,
    pub contrast: f32,
    pub temperature: f32,
    // Оптика (21d): аберрация, зерно, пикселизация.
    pub ca_strength: f32,
    pub grain_intensity: f32,
    pub grain_size: f32,
    pub pixelate: f32,
    // Виньетка (21d): дефолт = прежний хардкод (0.22, 0.85, чистый r²).
    pub vignette_strength: f32,
    pub vignette_roundness: f32,
    pub vignette_softness: f32,
    pub vignette_color: [f32; 3],
    // Креатив (21c): Purkinje и Daltonize.
    pub purkinje: f32,
    pub purkinje_threshold: f32,
    pub daltonize: f32,
    // Прочее (21d): кинополосы, пресеты ночного/теплового зрения, рамка.
    pub bands: f32,
    pub night_vision: f32,
    pub thermal: f32,
    pub frame_width: f32,
    // God rays (21h): множитель солнечного инскаттера тумана (нейтраль 1.0).
    pub godrays_strength: f32,
    // DLAA (порт GShade DLAA.fx): сила 0..1 (0 = выкл, < 0 — debug-маска
    // рёбер). Дефолт 1.0 — нейтральность держит гейт world.dlaa_enabled
    // (false) в extract: тоггл включается сразу на полную силу.
    // lambda/epsilon/порог маски — константы ниже (как #define в GShade).
    pub dlaa_strength: f32,
    // SMAA 1x (порт SMAA.h v2.8): порог детекции рёбер (0 = выкл, < 0 —
    // debug-визуализация весов). Дефолт = пресет Ultra (0.05). Гейт —
    // world.smaa_enabled в extract. Corner rounding (0..100) — константа ниже.
    pub smaa_threshold: f32,
    // Не-канонический множитель силы бленда (0..2; 1.0 = канонический SMAA,
    // >1 — сдвиг дальше соседнего текселя, лёгкое гало). В fs_smaa_blend.
    pub smaa_strength: f32,
}

/// SMAA: не-канонический множитель силы по умолчанию (1.0 = каноника).
pub const DEFAULT_SMAA_STRENGTH: f32 = 1.0;

/// SMAA: corner rounding, % (SMAA_CORNER_ROUNDING 25 по умолчанию).
pub const DEFAULT_SMAA_CORNER_ROUNDING: f32 = 25.0;

/// DLAA: коэффициент порога короткого ребра (GShade #define lambda 3.0).
pub const DEFAULT_DLAA_LAMBDA: f32 = 3.0;
/// DLAA: смещение порога короткого ребра (GShade #define epsilon 0.1).
pub const DEFAULT_DLAA_EPSILON: f32 = 0.1;
/// DLAA: порог маски длинного ребра (GShade longEdge > 0.2).
pub const DEFAULT_DLAA_THRESHOLD: f32 = 0.2;

impl Default for PostSettingsSnapshot {
    fn default() -> Self {
        Self {
            order: PostEffectOrder::default(),
            bloom_threshold: DEFAULT_BLOOM_THRESHOLD,
            bloom_knee: DEFAULT_BLOOM_KNEE,
            bloom_intensity: DEFAULT_BLOOM_INTENSITY,
            bloom_spread: 1.0,
            anamorphic_intensity: 0.0,
            anamorphic_threshold: 1.0,
            flare_intensity: 0.0,
            flare_ghosts: 4.0,
            flare_halo: 0.0,
            flare_occlusion: 1.0,
            dirt_strength: 0.0,
            motion_blur: Default::default(),
            bokeh_dof: Default::default(),
            local_exposure: Default::default(),
            lut3d: Default::default(),
            lens_dirt: Default::default(),
            anamorphic_streaks: Default::default(),
            lens_distortion: Default::default(),
            kuwahara: Default::default(),
            sharpen_deblur: Default::default(),
            dof_focus_dist: 8.0,
            dof_range: 6.0,
            dof_max_coc: 0.0,
            dof_radius: 8.0,
            auto_exposure: 0.0,
            exposure_key: DEFAULT_EXPOSURE_KEY,
            metering_center: 0.0,
            exposure_min: 0.25,
            exposure_max: 4.0,
            adapt_speed_up: 1.5,
            adapt_speed_down: 0.9,
            saturation: 1.0,
            contrast: 1.0,
            temperature: 0.0,
            ca_strength: 0.0,
            grain_intensity: 0.0,
            grain_size: 1.0,
            pixelate: 0.0,
            vignette_strength: 0.22,
            vignette_roundness: 0.85,
            vignette_softness: 0.0,
            vignette_color: [0.0, 0.0, 0.0],
            purkinje: 0.0,
            purkinje_threshold: 0.3,
            daltonize: 0.0,
            bands: 0.0,
            night_vision: 0.0,
            thermal: 0.0,
            frame_width: 0.0,
            godrays_strength: 1.0,
            dlaa_strength: 1.0,
            smaa_threshold: DEFAULT_SMAA_THRESHOLD,
            smaa_strength: DEFAULT_SMAA_STRENGTH,
        }
    }
}

/// SMAA: порог детекции рёбер по умолчанию (пресет Ultra, SMAA_THRESHOLD 0.05).
pub const DEFAULT_SMAA_THRESHOLD: f32 = 0.05;

/// The selected scene source; an unavailable authored asset is black, never
/// a different retained source. Only one payload can enter a render frame.
#[derive(Clone, Default)]
pub enum SkySource {
    #[default]
    Procedural,
    Atmosphere(crate::atmosphere::AtmosphereSnapshot),
    Hdri(Option<SkyEnvSnapshot>),
    Graph(Option<SgFrameGraph>),
}

impl SkySource {
    pub fn atmosphere(&self) -> Option<crate::atmosphere::AtmosphereSnapshot> {
        match self {
            Self::Atmosphere(a) => Some(a.validated().resolved()),
            _ => None,
        }
    }

    pub fn hdri(&self) -> Option<&SkyEnvSnapshot> {
        match self {
            Self::Hdri(env) => env.as_ref(),
            _ => None,
        }
    }

    pub fn graph(&self) -> Option<&SgFrameGraph> {
        match self {
            Self::Graph(g) => g.as_ref(),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn graph_mut(&mut self) -> Option<&mut SgFrameGraph> {
        match self {
            Self::Graph(g) => g.as_mut(),
            _ => None,
        }
    }

    /// Shader ABI: procedural, sampled equirect, or explicitly missing.
    pub(crate) fn shader_mode(&self) -> f32 {
        match self {
            Self::Procedural => 0.0,
            Self::Atmosphere(_) => 2.0,
            Self::Hdri(Some(_)) | Self::Graph(Some(_)) => 1.0,
            _ => -1.0,
        }
    }
}

/// HDRI-небо (sky-пасс): декодированный .exr equirect в rgba16float.
/// Arc — клонирование снапшота не копирует пиксели; рендер перезаливает
/// GPU-текстуру при смене `key` (ensure_sky_env).
#[derive(Clone)]
pub struct SkyEnvSnapshot {
    /// Хэш контента; смена — перезаливка. 0 зарезервирован («нет env»).
    pub key: u64,
    pub width: u32,
    pub height: u32,
    /// Пиксели RGBA f16 (байты half), row-major, верхняя строка — зенит.
    pub rgba_f16: std::sync::Arc<Vec<u8>>,
}

/// Слой equirect-окружения для нод «Окружение (equirect)» (SG26f): раскладка
/// как у [`SkyEnvSnapshot`], размеры — целевые SG_ENV_WIDTH×HEIGHT
/// (приложение ресемплит при регистрации). Индекс в векторе = слой массива.
#[derive(Clone)]
pub struct SgEnvLayerSnapshot {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub rgba_f16: std::sync::Arc<Vec<u8>>,
}

/// Дефолт числа каскадов CSM (настройка 1..=максимум). Максимум —
/// draw_list::SHADOW_CASCADES (тайлы атласа 2×2), это именно значение
/// «из коробки», разделяемое снапшотом и настройками редактора.
pub const DEFAULT_SHADOW_CASCADES: u32 = crate::draw_list::SHADOW_CASCADES as u32;
/// Дефолт дальности теней (view-дистанция последнего каскада), м; ≥ far
/// камеры — поведение прежнее, без фейда.
pub const DEFAULT_SHADOW_MAX_DISTANCE: f32 = 1000.0;
/// Дефолт добавки к радиусу слайса в пэде каскадов к солнцу, м (аналог
/// pancake_size Godot, у них дефолт 2; у нас 16 — при тесном AABB-фите
/// верх стен Спонзы ~11 м иначе режется ближней плоскостью ближнего
/// каскада).
pub const DEFAULT_SHADOW_NEAR_PAD: f32 = 16.0;

/// default-функция для serde: `#[serde(default)]` на поле f32 даёт 0.0,
/// а нужен константа-дефолт (старые .ges с блоком shadows без near_pad).
fn default_shadow_near_pad() -> f32 {
    DEFAULT_SHADOW_NEAR_PAD
}

/// Planar reflections (план отражений Этап 5; произвольная ориентация —
/// Э3 плана снятия ограничений): одна зеркальная плоскость на кадр,
/// заданная уравнением normal·p = offset. enabled — флаг узла «Мир»;
/// offset — расстояние вдоль normal от начала координат (при
/// normal = (0,1,0) — прежняя высота plane_y); normal нормируется на
/// потреблении (frame_data::mirror_camera). scale — доля внутреннего
/// размера кадра для таргета зеркала (0.0 у Default — потребитель
/// клампит к PLANAR_REFLECTION_DEFAULT_SCALE). shadows — тени солнца
/// внутри отражения (Э4): собственный мини-CSM зеркальной камеры +
/// атлас-марш в fs_forward зеркала; default off (второй теневой проход).
#[derive(Clone, Copy, Debug)]
pub struct PlanarSnapshot {
    /// Receiver-only footprint: inverse world transform of the local unit XZ
    /// rectangle. None preserves the infinite legacy reflector. It does not
    /// restrict which geometry the mirrored camera can see.
    pub bounds: Option<glam::Mat4>,
    pub enabled: bool,
    pub offset: f32,
    pub normal: glam::Vec3,
    pub scale: f32,
    pub shadows: bool,
}

impl Default for PlanarSnapshot {
    fn default() -> Self {
        Self {
            bounds: None,
            enabled: false,
            offset: 0.0,
            normal: glam::Vec3::Y,
            scale: 0.0,
            shadows: false,
        }
    }
}

/// Slot 0 is reserved for the legacy scene-wide mirror, even when disabled.
pub const MAX_PLANAR_CAPTURES: usize = 4;

#[derive(Clone, Copy, Debug)]
pub struct ReflectionPlaneSnapshot {
    pub id: u64,
    pub capture: PlanarSnapshot,
}

/// Resolved once per extraction/upload, independently of hierarchy/draw order.
#[derive(Default, Clone, Copy, Debug)]
pub struct PlanarSlotMap {
    ids: [Option<u64>; MAX_PLANAR_CAPTURES],
    pub captures: [Option<PlanarSnapshot>; MAX_PLANAR_CAPTURES],
}

impl PlanarSlotMap {
    pub fn resolve(legacy: PlanarSnapshot, planes: &[ReflectionPlaneSnapshot]) -> Self {
        let valid = |p: PlanarSnapshot| p.enabled && p.offset.is_finite()
            && p.normal.is_finite() && p.normal.length_squared().is_finite()
            && p.normal.length_squared() > 1e-12 && p.scale.is_finite()
            && p.bounds.is_none_or(|m| {
                // Refuse malformed explicit inputs instead of becoming unbounded.
                // f64 avoids overflow/underflow for finite nonuniform scales.
                m.is_finite() && m.x_axis.w == 0. && m.y_axis.w == 0. && m.z_axis.w == 0.
                    && (m.w_axis.w - 1.).abs() <= 1e-5 && m.as_dmat4().determinant() != 0.
            });
        let mut slots = PlanarSlotMap::default();
        slots.captures[0] = valid(legacy).then_some(legacy);
        if planes.is_empty() { return slots; }
        let mut nodes: Vec<_> = planes.iter().collect();
        nodes.sort_unstable_by_key(|p| p.id);
        for (i, group) in nodes.chunk_by(|a, b| a.id == b.id)
            .filter(|g| g.len() == 1 && g[0].id != 0 && valid(g[0].capture))
            .take(MAX_PLANAR_CAPTURES - 1).enumerate() {
            slots.ids[i+1] = Some(group[0].id);
            slots.captures[i+1] = Some(group[0].capture);
        }
        slots
    }


    /// Only changes when an object selector can change, not when a plane moves.
    pub fn routing_key(&self) -> [Option<u64>; MAX_PLANAR_CAPTURES] {
        let mut ids = self.ids;
        ids[0] = Some(0);
        ids
    }

    /// Shader encoding: zero is never a layer; 1..=4 address array layers 0..3.
    pub fn for_material(&self, id: Option<u64>) -> u32 {
        let index = match id {
            None => return 1,
            Some(id) => match self.ids.iter().position(|&x| x == Some(id)) {
                Some(i) => i,
                None => return 0,
            },
        };
        if self.captures[index].is_some() { index as u32 + 1 } else { 0 }
    }
}

/// Максимум активных reflection-проб за кадр (план «аналог HDRP»,
/// Этап 4; паритет бюджетов HDRP maxActiveEnvReflectionProbe): слои
/// cube-array кэша проб и записи uniform-параметров кадра.
pub const MAX_REFLECTION_PROBES: usize = 16;

/// Форма объёма влияния reflection-пробы (план «отражения объектами
/// сцены», этап Б): сфера (как v1) или бокс (Unity Reflection Probe —
/// полуразмеры + смещение центра от точки захвата + поворот ноды).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProbeShape {
    /// Сфера: radius + blend_distance (поведение v1).
    #[default]
    Sphere,
    /// Бокс: box_half_extents/box_offset/box_rotation; опциональная
    /// box projection (параллакс-коррекция направления сэмпла).
    Box,
}

/// Кубмапная reflection-проба (план «аналог HDRP», Этап 4; этап Б —
/// Unity-формы): захват окружения в слот cube-array из позиции пробы +
/// GGX-префильтр (стадии probe_capture/probe_prefilter); вклад в
/// спекуляр — остаток веса после SSR (gi_apply).
///
/// Этап В (режимы Unity): `baked` = Some — проба запечённая/custom:
/// rolling-захват её пропускает, слот заливается из пикселей
/// (упаковка — грани × мипы, RGBA16F, плотные строки; формат файла —
/// .gecube на стороне graphon_app).
#[derive(Clone, Debug)]
pub struct ReflectionProbeSnapshot {
    /// Мировая позиция захвата (центр сферы влияния; у бокса — точка
    /// захвата, центр бокса = position + box_rotation·box_offset).
    pub position: Vec3,
    /// Радиус сферы влияния, м (только Sphere).
    pub radius: f32,
    /// Ширина кромки бленда у границы объёма, м (0 — жёсткая граница).
    pub blend_distance: f32,
    /// Множитель радианса проб (яркость отражения; 1.0 — нейтраль).
    pub intensity: f32,
    /// Форма объёма влияния (сфера — поведение v1).
    pub shape: ProbeShape,
    /// Полуразмеры бокса влияния (только Box), м.
    pub box_half_extents: Vec3,
    /// Смещение центра бокса от точки захвата в ЛОКАЛЬНЫХ осях ноды, м.
    pub box_offset: Vec3,
    /// Мировая ориентация бокса (поворот ноды; только Box).
    pub box_rotation: glam::Quat,
    /// Box projection (параллакс): направление сэмпла корректируется
    /// пересечением луча с внутренностью бокса (только Box).
    pub box_projection: bool,
    /// Важность (Unity Importance): при переполнении бюджета
    /// MAX_REFLECTION_PROBES выживают более важные (extract сортирует
    /// по убыванию; равные — в порядке сцены).
    pub importance: i32,
    /// Запечённые пиксели (этап В): None — realtime rolling-захват.
    pub baked: Option<std::sync::Arc<Vec<u8>>>,
}

impl Default for ReflectionProbeSnapshot {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            radius: 10.0,
            blend_distance: 1.0,
            intensity: 1.0,
            shape: ProbeShape::Sphere,
            box_half_extents: Vec3::splat(2.0),
            box_offset: Vec3::ZERO,
            box_rotation: glam::Quat::IDENTITY,
            box_projection: false,
            importance: 0,
            baked: None,
        }
    }
}

/// Independent quality controls for screen-space RGB GI.
///
/// Missing fields in old editor preferences preserve the original shader's
/// sampling, fallback, resolve and render-target size.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SsrtgiSettings {
    pub resolution_divisor: u32,
    pub rays_per_texel: u32,
    pub march_steps: u32,
    pub refinement_steps: u32,
    pub screen_distance: f32,
    pub surface_thickness: f32,
    pub proxy_fallback: bool,
    /// A single world-anchored, conservative cache for RGB Proxy misses.
    pub world_cascade: bool,
    /// Three world-anchored, six-face diffuse irradiance clipmaps.
    pub ambient_cube: bool,
    /// Keep SSRTGI unmodified this far from the camera, in metres.
    pub ambient_cube_near: f32,
    /// None means unlimited if fallback is enabled.
    pub proxy_trace_distance: Option<f32>,
    pub intensity: f32,
    /// Multiplier of the roughness-dependent 3x3 footprint; zero uses its center.
    pub filter_radius: f32,
    pub depth_tolerance: f32,
    pub normal_sensitivity: f32,
}

impl Default for SsrtgiSettings {
    fn default() -> Self {
        Self {
            resolution_divisor: 4,
            rays_per_texel: 1,
            march_steps: 14,
            refinement_steps: 4,
            // Match the rounded product in the original WGSL, not 15.68f32.
            screen_distance: 0.08_f32 * (14 * 14) as f32,
            surface_thickness: 0.25,
            proxy_fallback: true,
            world_cascade: false,
            ambient_cube: false,
            ambient_cube_near: 3.0,
            proxy_trace_distance: None,
            intensity: 1.0,
            filter_radius: 1.0,
            depth_tolerance: 0.15,
            normal_sensitivity: 2.0,
        }
    }
}

impl SsrtgiSettings {
    pub const DEFAULT_LIMITED_PROXY_DISTANCE: f32 = 32.0;

    pub fn sanitized(self) -> Self {
        fn bounded(value: f32, min: f32, max: f32, fallback: f32) -> f32 {
            if value.is_finite() {
                value.clamp(min, max)
            } else {
                fallback
            }
        }

        let d = Self::default();
        Self {
            resolution_divisor: if matches!(self.resolution_divisor, 1 | 2 | 4 | 8) {
                self.resolution_divisor
            } else {
                d.resolution_divisor
            },
            rays_per_texel: if matches!(self.rays_per_texel, 1 | 2 | 4 | 8) {
                self.rays_per_texel
            } else {
                d.rays_per_texel
            },
            march_steps: self.march_steps.clamp(4, 32),
            refinement_steps: self.refinement_steps.min(8),
            screen_distance: bounded(self.screen_distance, 0.5, 128.0, d.screen_distance),
            ambient_cube_near: bounded(self.ambient_cube_near, 0.0, 64.0, d.ambient_cube_near),
            surface_thickness: bounded(self.surface_thickness, 0.0, 4.0, d.surface_thickness),
            proxy_trace_distance: self.proxy_trace_distance.map(|distance| {
                bounded(distance, 0.25, 1024.0, Self::DEFAULT_LIMITED_PROXY_DISTANCE)
            }),
            intensity: bounded(self.intensity, 0.0, 8.0, d.intensity),
            filter_radius: bounded(self.filter_radius, 0.0, 4.0, d.filter_radius),
            depth_tolerance: bounded(self.depth_tolerance, 0.01, 1.0, d.depth_tolerance),
            normal_sensitivity: bounded(self.normal_sensitivity, 0.0, 16.0, d.normal_sensitivity),
            ..self
        }
    }

    /// Effective shader cutoff: zero skips the geometry query altogether.
    pub(crate) fn fallback_limit(self) -> f32 {
        if self.proxy_fallback {
            self.proxy_trace_distance.unwrap_or(1e30)
        } else {
            0.0
        }
    }
}

/// Directional SH quality controls. Old editor preferences deserialize defaults.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct DirectionalGiSettings {
    pub resolution_divisor: u32,
    pub rays_per_texel: u32,
    pub spatial: bool,
    pub hybrid_apv: bool,
    pub intensity: f32,
    pub trace_distance: f32,
}

impl Default for DirectionalGiSettings {
    fn default() -> Self {
        Self {
            resolution_divisor: 4,
            rays_per_texel: 1,
            spatial: true,
            hybrid_apv: true,
            intensity: 1.0,
            trace_distance: 32.0,
        }
    }
}

impl DirectionalGiSettings {
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        Self {
            resolution_divisor: if matches!(self.resolution_divisor, 1 | 2 | 4 | 8) {
                self.resolution_divisor
            } else {
                d.resolution_divisor
            },
            rays_per_texel: if matches!(self.rays_per_texel, 1 | 2 | 4 | 8) {
                self.rays_per_texel
            } else {
                d.rays_per_texel
            },
            intensity: if self.intensity.is_finite() {
                self.intensity.clamp(0.0, 8.0)
            } else {
                d.intensity
            },
            trace_distance: if self.trace_distance.is_finite() {
                self.trace_distance.clamp(0.5, 128.0)
            } else {
                d.trace_distance
            },
            ..self
        }
    }

    pub fn size(self, full: (u32, u32)) -> (u32, u32) {
        let d = self.sanitized().resolution_divisor;
        ((full.0 / d).max(1), (full.1 / d).max(1))
    }
}

/// A contiguous, copy-on-write instance array. Extract can retain its allocation
/// across frames while old snapshots remain immutable for render workers.
#[derive(Clone, Default, Debug)]
pub struct InstanceSnapshots(Arc<Vec<InstanceSnapshot>>);

impl InstanceSnapshots {
    pub fn shares_storage_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Coalesced changes to the immutable array emitted during World extraction.
/// The snapshot index is the existing canonical GPU Object index; object_id is
/// the stable scene identity. A changed slot may carry multiple flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InstanceChange {
    pub index: usize,
    pub object_id: u64,
    pub flags: u8,
}

impl InstanceChange {
    pub const CREATED: u8 = 1 << 0;
    pub const REMOVED: u8 = 1 << 1;
    pub const TRANSFORM: u8 = 1 << 2;
    pub const MATERIAL: u8 = 1 << 3;
    pub const MESH: u8 = 1 << 4;
    pub const VISIBILITY: u8 = 1 << 5;
    pub const BOUNDS: u8 = 1 << 6;
}

#[derive(Clone, Debug)]
pub struct InstanceChangeBatch {
    /// Monotonic extraction serial. Gaps indicate dropped snapshots; the
    /// renderer must fall back to its full consistency check in that case.
    pub revision: u64,
    pub events: Arc<[InstanceChange]>,
}

/// Metadata belongs to one immutable instance array. Mutating a smoke-test
/// snapshot through the public copy-on-write API invalidates its GPU ranges.
#[derive(Default)]
pub struct FoliageSnapshot {
    source: std::sync::Weak<Vec<InstanceSnapshot>>,
    tables: Arc<crate::foliage::FoliageTables>,
    instance_changes: Option<InstanceChangeBatch>,
    /// Immutable GPU-only procedural tile descriptors, tied to this snapshot.
    procedural_scatter: Option<Arc<crate::procedural_scatter::ScatterScene>>,
}

impl FoliageSnapshot {
    pub fn new(instances: &InstanceSnapshots, tables: Arc<crate::foliage::FoliageTables>) -> Self {
        Self {
            source: Arc::downgrade(&instances.0),
            tables,
            instance_changes: None,
            procedural_scatter: None,
        }
    }

    /// Attach procedural candidate ranges without producing CPU InstanceSnapshots.
    pub fn with_procedural_scatter(
        mut self,
        scene: Arc<crate::procedural_scatter::ScatterScene>,
    ) -> Self {
        self.procedural_scatter = Some(scene);
        self
    }

    /// A clone-on-write mutation invalidates GPU tile ownership just as it
    /// invalidates foliage hierarchy and instance dirty metadata.
    pub fn procedural_scatter(
        &self,
        instances: &InstanceSnapshots,
    ) -> Option<&crate::procedural_scatter::ScatterScene> {
        self.source
            .ptr_eq(&Arc::downgrade(&instances.0))
            .then_some(())
            .and(self.procedural_scatter.as_deref())
    }

    pub(crate) fn scatter_revision(
        &self,
        instances: &InstanceSnapshots,
    ) -> Option<std::sync::Weak<crate::procedural_scatter::ScatterScene>> {
        self.source
            .ptr_eq(&Arc::downgrade(&instances.0))
            .then(|| self.procedural_scatter.as_ref().map(Arc::downgrade))
            .flatten()
    }

    /// Only extraction-owned snapshots carry authoritative dirty metadata.
    /// Mutating an InstanceSnapshots clone invalidates the Weak source key.
    pub fn with_instance_changes(mut self, revision: u64, events: Vec<InstanceChange>) -> Self {
        self.instance_changes = Some(InstanceChangeBatch {
            revision,
            events: events.into(),
        });
        self
    }

    pub fn instance_changes(&self, instances: &InstanceSnapshots) -> Option<&InstanceChangeBatch> {
        self.source
            .ptr_eq(&Arc::downgrade(&instances.0))
            .then_some(())
            .and(self.instance_changes.as_ref())
    }

    pub fn tables(
        &self,
        instances: &InstanceSnapshots,
    ) -> Option<&Arc<crate::foliage::FoliageTables>> {
        self.source
            .ptr_eq(&Arc::downgrade(&instances.0))
            .then_some(&self.tables)
    }
}

#[cfg(test)]
mod instance_change_batch_tests {
    use super::*;

    #[test]
    fn change_batch_tracks_immutable_instance_allocation() {
        let instances = InstanceSnapshots::from(Vec::new());
        let meta = FoliageSnapshot::new(&instances, Arc::default()).with_instance_changes(
            7,
            vec![InstanceChange {
                index: 0,
                object_id: 17,
                flags: InstanceChange::CREATED | InstanceChange::MESH,
            }],
        );
        let batch = meta.instance_changes(&instances).unwrap();
        assert_eq!(batch.revision, 7);
        assert_eq!(batch.events[0].object_id, 17);
        let mut cow = instances.clone();
        cow.clear(); // Arc::make_mut clones even an empty shared Vec
        assert!(meta.instance_changes(&cow).is_none());
        assert_eq!(meta.instance_changes(&instances).unwrap().events.len(), 1);
    }
}

impl From<Vec<InstanceSnapshot>> for InstanceSnapshots {
    fn from(value: Vec<InstanceSnapshot>) -> Self {
        Self(Arc::new(value))
    }
}

impl FromIterator<InstanceSnapshot> for InstanceSnapshots {
    fn from_iter<T: IntoIterator<Item = InstanceSnapshot>>(iter: T) -> Self {
        Vec::from_iter(iter).into()
    }
}

impl std::ops::Deref for InstanceSnapshots {
    type Target = Vec<InstanceSnapshot>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for InstanceSnapshots {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl<'a> IntoIterator for &'a InstanceSnapshots {
    type Item = &'a InstanceSnapshot;
    type IntoIter = std::slice::Iter<'a, InstanceSnapshot>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a> IntoIterator for &'a mut InstanceSnapshots {
    type Item = &'a mut InstanceSnapshot;
    type IntoIter = std::slice::IterMut<'a, InstanceSnapshot>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter_mut()
    }
}

impl IntoIterator for InstanceSnapshots {
    type Item = InstanceSnapshot;
    type IntoIter = std::vec::IntoIter<InstanceSnapshot>;
    fn into_iter(self) -> Self::IntoIter {
        Arc::unwrap_or_clone(self.0).into_iter()
    }
}

/// Fixed optical slots. Residual weight means identity grading or a clean lens.
pub const MAX_LOCAL_POST_SAMPLES: usize = 4;
/// Already-resolved per-camera contributions. None inherits the legacy scene asset;
/// Some(empty) explicitly requests a neutral result. No decoding or file I/O in render.
#[derive(Clone, Debug, Default)]
pub struct LocalPostFrame {
    pub lut: Option<Vec<(Arc<crate::lut3d::CubeLut>, f32)>>,
    pub dirt: Option<Vec<(Arc<crate::lens_dirt::LensDirtMask>, f32)>>,
    /// Indexed by original post_graphs ordinal, not per-stage compacted index.
    pub graph_weights: Vec<f32>,
}

impl LocalPostFrame {
    pub(crate) fn graph_weight(&self, page: usize) -> f32 {
        let w = self.graph_weights.get(page).copied().unwrap_or(1.0);
        if w.is_finite() {
            w.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }
}

/// Immutable-вход рендера на кадр.
pub struct RenderSnapshot {
    pub celestial: CelestialSnapshot,
    pub time_s: f32,
    pub camera: CameraSnapshot,
    /// Смена источника вида (35c): редакторская камера ↔ смотреть через
    /// камеру сцены ↔ Play. Рендер сбрасывает prev_view_proj/prev_csm —
    /// история TAA описывает другой ракурс (PT сбрасывает сам ключ по
    /// camera.view в PathTrace-режиме).
    pub reset_history: bool,
    /// Monotonic structural shader revision. Used by the persistent scene-asset
    /// cache as an O(1) invalidation key; camera/transform edits do not touch it.
    pub scene_asset_shader_revision: u64,
    /// Monotonic `.gmat` content revision. Instance material assignment and
    /// overrides are tracked separately by the instance change journal.
    pub scene_asset_material_revision: u64,
    /// Библиотека мешей сцены (этап 7): Arc — клонирование дешёвое, рендер
    /// лениво заливает GPU-буферы новых мешей.
    pub meshes: Arc<MeshLibrary>,
    /// Библиотека текстур материалов (этап 7b): декодированные RGBA, рендер
    /// лениво заливает слои массива.
    pub textures: Arc<TextureLibrary>,
    /// Библиотека карт данных (44b): normal/MR, ЛИНЕЙНАЯ (rgba8unorm) —
    /// рендер держит второй массив без sRGB-декода.
    pub textures_data: Arc<TextureLibrary>,
    pub instances: InstanceSnapshots,
    pub foliage: FoliageSnapshot,
    /// Camera-only видимость scatter, параллельно `instances`: 0 — вне
    /// frustum/far, 1 — внутри, 255 — решение оставить рендеру. Пустой список
    /// означает 255 для всех. Тени/GI и дополнительные камеры её не читают.
    pub camera_visibility: Vec<u8>,
    /// Physical slots for all actors: active matrices and, for compact blocks,
    /// padded joint-remap metadata. Object.info.y is encoded by skin_gpu_base.
    pub skin_palette: Vec<Mat4>,
    /// Only external skeleton overrides actually selected for rendering.
    /// The retained Arc identity invalidates actor-local velocity on rebind/reload.
    pub skin_skeleton_overrides: std::collections::HashMap<u64, Arc<crate::anim::Skeleton>>,
    /// Частицы кадра (этап 17): записи билбордов + дро-батчи систем.
    /// Мир симулирует на CPU, рендер только рисует буфер (GPU-путь позже
    /// заменит писателя буфера, контракт не меняется).
    pub particles: ParticleFrame,
    /// Частицы включены (A/B-фототесты GRAPHON_PARTICLES=0).
    pub particles_enabled: bool,
    /// Игровой UI (Этап 1, docs/ui.md): испечённый кадр из UiRuntime — None,
    /// когда документ не задан (пасс ui_overlay скипает).
    pub ui: Option<graphon_ui::RenderFrame>,
    pub decals: Vec<DecalSnapshot>,
    pub sun: Option<DirectionalSnapshot>,
    pub ambient_sky: Vec3,
    pub ambient_ground: Vec3,
    pub lights: Vec<LightSnapshot>,
    /// Локальные туманные объёмы (кап MAX_FOG_VOLUMES).
    pub fog_volumes: Vec<FogVolumeSnapshot>,
    pub local_fog_enabled: bool,
    /// Independently lit box media; never duplicated in fog_volumes.
    pub fog_media: Vec<FogMediumSnapshot>,
    pub debug_view: DebugView,
    /// Contains at least one base-pass, non-transparent Forward instance.
    /// Gates Forward fill and lighting: transparent instances have separate
    /// glass stages, even if their material has render_path=Forward.
    pub has_forward: bool,
    /// Contains at least one base-pass, non-transparent Deferred instance.
    /// Gates the opaque depth prepass; transparent-only scenes must not
    /// trigger empty opaque indirect draws.
    pub has_opaque: bool,
    /// Contains at least one base-pass, non-transparent opaque instance
    /// (Deferred or Forward) with positive mesh-blend fade_distance.
    /// Enables fade_depth_copy and forces the opaque depth prepass.
    pub has_fade: bool,
    /// Z-prepass (depth_prepass): depth-only проход по Opaque-региону
    /// перед gbuffer (ранний z-reject по overdraw gbuffer). Выключено →
    /// gbuffer чистит глубину, рендер бит-в-бит прежний.
    pub z_prepass_enabled: bool,
    /// Подсветка forward-пикселей в композите (чекбокс ленты «Вид», Э3 v2):
    /// маркер — бит 31 mask (MASK_BIT_FORWARD), его ставит masked-заливка
    /// forward-региона.
    pub forward_mask_debug: bool,
    /// Диагностика: LightBuffer = карта видимости CSM (значение теней).
    pub shadow_debug: bool,
    /// Уровень теневой диагностики (1 видимость, 2 каскадный z, 3 uv/каскад).
    pub shadow_debug_level: f32,
    /// Диапазон глубины для debug-вида атласа теней (mode 47, аналог
    /// Shadow Range Min/Max Unity): яркость = (depth−min)/(max−min).
    /// [0, 1] = полный диапазон (прежний вид). Рендер-ручка, не .ges.
    pub debug_shadow_range: [f32; 2],
    /// Режим кодирования нормалей GBuffer1 (настройка редактора; для игры
    /// константа сессии). Меняет формат GBuffer1 и раскладку шероховатости
    /// (в режимах 1/2 — GBuffer0.a). Ребилд ресурсов — по изменению значения
    /// в сервисе рендера (ensure_gbuffer_normals_mode).
    pub normals_mode: crate::passes::gbuffer::NormalsMode,
    /// Тени от солнца (фототест A/B: выкл = shadow-фактор 1, свет тот же).
    pub shadows_enabled: bool,
    /// Выбор LOD включён (49c): false — все инстансы рисуются уровнем 0.
    pub lod_enabled: bool,
    /// Смещение порогов LOD (49c): положительное — детальнее (пороги /2^bias).
    pub lod_bias: f32,
    /// TAA включён (первый кадр и диагностика выключают).
    pub taa_enabled: bool,
    /// Froxel-туман включён.
    pub fog_enabled: bool,
    /// SSR включён (фаза 3).
    pub ssr_enabled: bool,
    /// Темпоральный накопитель SSR (план «аналог HDRP», Этап 3): своя
    /// история от TAA (ssr_accumulate), копия-режим при выключении —
    /// бит-паритет голого reflect.
    pub ssr_temporal_enabled: bool,
    /// Максимальная roughness для SSR/BVH-трассировки. Выше порога —
    /// только префильтрованное окружение и reflection-пробы; 1.0 не
    /// отключает даже максимально шероховатые материалы.
    pub ssr_roughness_threshold: f32,
    /// Maximum SSR geometric ray length in world metres. Zero preserves legacy horizons.
    pub ssr_ray_distance: f32,
    /// Reflection-пробы кадра (план «аналог HDRP», Этап 4): список
    /// активных проб (рендер режет сверхку до MAX_REFLECTION_PROBES,
    /// слот cube-array = индекс). Вклад — остаток веса после SSR в
    /// gi_apply; захват — rolling, одна проба за кадр.
    pub reflection_probes: Vec<ReflectionProbeSnapshot>,
    /// Reflection-пробы включены (панель «Конвейер»; дефолт ВЫКЛ —
    /// сцены без проб и без флага выглядят бит-в-бит прежними).
    pub reflection_probes_enabled: bool,
    /// Спекулярный IBL окружения (план отражений, Этап 1): бейк
    /// префильтрованной кубмапы + BRDF LUT (пасс env_spec), вклад в
    /// ambient — shading.wgsl env_specular. Гейт в кадре — frame.sky.w.
    pub env_spec_enabled: bool,
    /// Planar reflections (Этап 5): зеркальный рендер для воды.
    pub planar: PlanarSnapshot,
    pub reflection_planes: Vec<ReflectionPlaneSnapshot>,
    /// CAS-шарпенинг включён (фаза 3).
    pub cas_enabled: bool,
    /// Теневой TAA включён (накопитель мягких теней; false — A/B-фототест).
    pub shadow_taa_enabled: bool,
    /// Тени солнца сцены (узел «Мир»): дальность/каскады/сплиты/разрешение
    /// атласа/bias/мягкость/blur. Рендер берёт validated()-копию.
    pub shadows: ShadowSettings,
    /// SSAO (GTAO) сцены — радиус/сила/степень/вкл из узла «Мир».
    pub ssao: SsaoSettings,
    /// SAO (GShade AO_SAO) — независимый второй AO поверх GTAO; дефолт выкл.
    pub sao: SaoSettings,
    /// Окклюзионный куллинг (Hi-Z, кадр N−1) — вкл/порог кадров/запас/mip.
    pub occlusion: OcclusionSettings,
    /// Флаги окклюзии readback'а (0 = видим, 1 = окклюзирован по id).
    /// Отсев делают бакетирование и cs_cull — инстансы в снапшоте остаются
    /// (иначе флаги перестают обновляться и фильтр дребезжит).
    pub occlusion_flags: Option<std::sync::Arc<crate::render_graph::OcclusionFlags>>,
    /// SSRTGI включён (фаза 3).
    pub gi_enabled: bool,
    /// Webray-непрямое освещение (фаза 5e, path tracing по прокси-BVH).
    /// Взаимоисключимо с SSRTGI: когда включено, gi_trace/gi_apply
    /// пропускаются (анти-двойной-учёт).
    pub indirect_enabled: bool,
    /// Запечённые объёмы световых проб (APV этап 2, список): SH L2 +
    /// валидность по каждому вольюму. Пусто — meta-таблица нулевая, свет/GI
    /// фолбэкаются на hemi-ambient. Рендер конкатенирует SH в один атлас
    /// (шаг 3 frames behind — см. stage.rs).
    pub probe_volumes: Vec<std::sync::Arc<crate::probe::ProbeVolumeData>>,
    /// GI-режим «объём проб»: gi_trace сэмплит запечённый объём по
    /// world-позиции вместо экранного марша; свет-пасс гасит hemi-ambient
    /// (индирект идёт через gi_apply — анти-двойной-учёт). При выключенном
    /// GI (Off) свет-пасс берёт ambient прямо из проб (hemi как fallback).
    pub probe_gi: bool,
    /// Реалтайм-стекло (forward-пасс прозрачных, webray-диэлектрик).
    pub glass_enabled: bool,
    /// Global transparent compositor policy; effective per-frame mode is resolved from materials.
    pub transparency_mode: TransparencyMode,
    /// «Стекло в глубине» (glass-depth): прозрачные пишут глубину в
    /// rt.depth_merged поверх копии opaque для DOF, outline и debug Depth.
    /// SSR/GI/GTAO/opaque HiZ используют rt.depth: глубина и GBuffer
    /// обязаны соответствовать одной непрозрачной поверхности.
    /// Пробы стекла также читают rt.depth (без self-hit). Копия depth →
    /// merged идёт всегда — выключенный тоггл ≡ merged = depth.
    pub glass_depth_enabled: bool,
    /// Temporal-накопление webray (структура Unigine: эффект → свой
    /// накопитель с репроекцией). Выключено → история сбрасывается при
    /// движении камеры (поведение до фикса 2026-09-24).
    pub pt_temporal_enabled: bool,
    /// Пространственный денойз свежего сэмпла (à-trous перед накопителем,
    /// порядок Unigine «денойз → temporal»). Выключено → identity-копия,
    /// σ-детектор истории при этом тоже гасится (см. build_frame_uniform).
    pub pt_denoise_enabled: bool,
    /// Накопление кадров трассировщика (сведéние статики). false — reset
    /// каждый кадр: pt_display = свежий 1-spp (A/B шума и стоимости).
    pub pt_accum_enabled: bool,
    /// Временнóе накопление SSRTGI (¼-буфер gi_trace, без репроекции —
    /// только статика: камера всегда в ключе сброса). false — свежий
    /// 1-spp за кадр, как до накопления.
    pub gi_accum_enabled: bool,
    pub ssrtgi_ycocg_enabled: bool,
    pub directional_gi_enabled: bool,
    pub directional_gi: DirectionalGiSettings,
    pub ssrtgi: SsrtgiSettings,
    pub ray_backend: crate::raytracing::RayTracingBackend,
    /// Полный сброс накопителя при смене GI-режима (indirect_enabled меняется).
    /// Дефолт вкл: ключ сцены геометрию GI не видит, без сброса старый
    /// webray-радианс EMA-тает до сотен кадров (остаточное изображение).
    pub pt_reset_gi_switch: bool,
    /// Сброс при движении солнца/огней (хэш света в ключе сцены). Дефолт
    /// выкл: анимированный свет сбрасывал бы накопление каждый кадр —
    /// включать для устранения шлейфов за огнями (цена — 1-spp шум).
    pub pt_reset_lights: bool,
    /// Сброс при движении камеры и в Final/Indirect (камера в ключе, как
    /// в режиме PathTrace). Дефолт выкл: репроекция дорисовывает движение;
    /// включать для A/B без шлейфов (цена — шум при каждом сдвиге).
    pub pt_reset_camera: bool,
    /// Вес истории TAA (frame.taa.x): доля нового кадра в смешивании.
    /// Дефолт TAA_HISTORY_ALPHA; 1.0 — история прозрачна (taa.wgsl
    /// возвращает текущий кадр без смешивания).
    pub taa_history_alpha: f32,
    /// Внутренний масштаб кадра: < 1 — апскейл FSR1 (EASU+RCAS в blit),
    /// 1 — натив, > 1 — brute-force SSAA (даунсэмпл в blit; вариант связки
    /// hashed+TAA против статической зернистости вблизи). В снапшоте —
    /// переключение из настроек без перезапуска; кламп 0.25..2.0 и сброс
    /// истории TAA при смене размера — renderer_service::render.
    pub render_scale: f32,
    /// Предел temporal-накопления трассировщика в кадрах
    /// (frame.pt_temporal.x; дефолт PT_TEMPORAL_MAX_FRAMES).
    pub pt_temporal_max_frames: f32,
    /// Сигмы детектора несовместимости истории (frame.pt_temporal.w,
    /// SVGF-style; дефолт PT_TEMPORAL_OUTLIER_K, 0 — выкл). Активен
    /// только при включённых temporal-накоплении и денойзе.
    pub pt_outlier_sigmas: f32,
    /// HDRI-небо (sky-пасс): None — процедурный градиент + диск солнца.
    pub sky_source: SkySource,
    /// Текстура шума тумана (fog_scatter): None — плейсхолдер 1×1,
    /// множитель плотности 1.
    pub fog_noise: Option<FogNoiseSnapshot>,
    /// Optional linear R8 cloud thickness, sampled in advected world XZ.
    pub cloud_thickness_map: Option<FogNoiseSnapshot>,
    /// Equirect-окружения нод «Окружение (equirect)» (SG26f): индекс слоя —
    /// ключ запекания SampleCubemap (рендер заливает сменившиеся по ключу).
    pub sg_envs: Vec<SgEnvLayerSnapshot>,
    /// Множитель яркости HDRI-неба (солнце в .exr достигает 10⁴ нит).
    pub sky_env_intensity: f32,
    /// Счётчик мутаций контента (редактор, этап 3): входит в ключ сброса
    /// PT/GI-накопления — правки сцены не оставляют гостинг. База — серийник
    /// мира: загрузка другой сцены меняет счётчик даже без правок.
    pub scene_version: u64,
    /// Серийник мира: при правках не меняется (в отличие от scene_version),
    /// уникален у каждого мира. Смена между кадрами — сцена заменена
    /// целиком: рендер сбрасывает prev_view_proj/prev_csm независимо от
    /// источника вида.
    pub scene_serial: u64,
    /// Per-frame editor diagnostic opt-in, never scene state or a render setting.
    pub capture_frame_execution: bool,
    /// Выделенные объекты редактора (инверсный хулл поверх кадра; этап 25c
    /// — мультиподсветка). Пусто — выделения нет, стадия editor_outline не
    /// рисует. Индексы инстансов: якорь, затем мультиселект.
    pub selected: Vec<u32>,
    /// Сетка земли редактора (этап 24a). None — не рисовать (Play,
    /// скриншотный бин, скрытая сетка). Инжектирует App — как selected.
    pub editor_grid: Option<EditorGrid>,
    /// Вспышка поверхности объекта (клик в «Поверхностях»). None/яркость 0
    /// — стадия не рисует. Инжектирует App.
    pub surface_flash: Option<SurfaceFlashSnapshot>,
    /// Экспозиция композита (этап 24d, настройка сцены; дефолт 1.0).
    pub exposure: f32,
    /// Параметры пост-стека (Beautify-каталог): bloom/DoF/грейд/оптика и пр.
    pub post: PostSettingsSnapshot,
    /// Настройки тумана (этап 24d + ленты): глобальный exp-профиль, шум,
    /// ленты «река/слой». Выключенный туман stage зануляет сам.
    pub fog: FogSettingsSnapshot,
    /// Шейдер-графы кадра (этап SG2): по уникальным (uid, значения
    /// параметров) — SG8 добавил страницу значений и её ключ. Рендер лениво
    /// компилирует варианты пайплайнов (кэш по uid+структуре — правки кода
    /// графа перекомпилируются, правки значений нет).
    pub surface_graphs: Vec<SgFrameGraph>,
    /// Локальные объёмные материалы, компилируемые отдельным raymarch-host.
    pub volume_graphs: Vec<SgFrameGraph>,
    /// Ordered post assignments: scene-global, then rendered camera. Stable stage
    /// routing preserves this order and each occurrence owns a distinct uniform page.
    pub post_graphs: Vec<SgFrameGraph>,
    pub local_post: LocalPostFrame,
    /// Immutable validated LUT; invalid/missing assets never reuse previous scene grading.
    pub lut3d_asset: Option<Arc<crate::lut3d::CubeLut>>,
    /// Validated selected mask. None uses the built-in mask; a broken explicit reference
    /// must disable the effective effect at extraction, not replace it with a different mask.
    pub lens_dirt_mask: Option<Arc<crate::lens_dirt::LensDirtMask>>,
    /// Стек compute-графов сцены (SG15): по порядку, ping-pong chain;
    /// последний пишет rt.ssao — непустой стек заменяет built-in GTAO.
    pub compute_graphs: Vec<SgFrameGraph>,
    /// Графы-функции кадра (SG19, .gsf): тела для эмиссии `fn sg_fn_*` —
    /// кодоген вариантов резолвит вызовы FunctionCall по ним.
    pub fn_graphs: Vec<SgFnGraph>,
    /// Pass-chain'ы используемых `.gmat` (многопроходные материалы).
    pub material_pipelines: Vec<MaterialPipelineSnapshot>,
    /// Свободный граф-замена deferred light (SG21c): непустой — свет
    /// считает кодоген свободного графа (приёмка — light.wgsl, A/B ≡
    /// встроенному в смоке sg_smoke). Не сошёлся с реестром — пасс
    /// откатывается на встроенный с ошибкой в логе.
    pub free_light: Option<FreeGraphSnapshot>,
    /// Свободные compute-графы кадра (SG21d): стек в SG15-стиле — шаг i
    /// пишет chain[i%2] (последний — rt.ssao); непустой стек вытесняет
    /// шаблонный compute-стек и built-in GTAO.
    pub free_compute: Vec<FreeGraphSnapshot>,
    /// Кастомные параметры кадра (42a/42b): layout + дефолты обоих наборов
    /// для буферов блоков и смещений нод «Параметры поверхности/материала».
    pub custom_params: SgCustomParamsFrame,
}

impl RenderSnapshot {
    /// Canonical frame value shared by screen/geometry traversal and history invalidation.
    pub(crate) fn ssr_trace_distance(&self) -> f32 {
        if self.ssr_ray_distance.is_finite() && self.ssr_ray_distance > 0.0 {
            self.ssr_ray_distance.min(10_000.0)
        } else {
            0.0
        }
    }

    pub fn planar_slots(&self) -> PlanarSlotMap {
        PlanarSlotMap::resolve(self.planar, &self.reflection_planes)
    }

    pub fn planar_slot_for_material(&self, plane_id: Option<u64>) -> u32 {
        self.planar_slots().for_material(plane_id)
    }
    /// All shadow stages must use the same gate as cascade and indirect draw preparation.
    pub(crate) fn direct_sun(&self) -> Option<DirectionalSnapshot> {
        self.sun.filter(|sun| {
            sun.intensity > 0. && (!self.celestial.automatic || sun.dir_to_light.y > 0.)
        })
    }

    /// RGB screen-space GI rather than ProbeVolume, Directional SH or WebRay.
    pub(crate) fn world_cascade_active(&self) -> bool {
        self.ssrtgi.world_cascade
            && self.ssrtgi.proxy_fallback
            && self.ssrtgi_rgb_active()
            && !self.ray_backend.uses_triangles()
    }

    pub(crate) fn ambient_cube_active(&self) -> bool {
        self.ssrtgi.ambient_cube
            && self.ssrtgi.proxy_fallback
            && self.ssrtgi_rgb_active()
            && !self.ray_backend.uses_triangles()
            && !matches!(self.debug_view.scene_view().mode(), 12..=14 | 43 | 62..=66)
    }

    /// Trace diagnostic pages expose individual ray IDs/work, not irradiance.
    pub(crate) fn ssrtgi_ycocg_active(&self) -> bool {
        self.ssrtgi_rgb_active()
            && self.ssrtgi_ycocg_enabled
            && !matches!(self.debug_view.scene_view().mode(), 12..=14 | 43 | 62..=66)
    }

    pub(crate) fn ssrtgi_rgb_active(&self) -> bool {
        self.gi_enabled && !self.directional_gi_enabled && !self.probe_gi && !self.indirect_enabled
    }
}

/// Многопроходный материал кадра: pass-chain одного `.gmat`, используемого
/// видимыми инстансами/секциями. uid — ключ в `InstanceSnapshot.material`.
#[derive(Clone, Debug)]
pub struct MaterialPipelineSnapshot {
    pub uid: u64,
    pub base_pass: bool,
    pub passes: Vec<MaterialPassSnapshot>,
}

/// Один resolved-проход материала. `layout` — готовый контракт рендера;
/// `shader` — uid MaterialPass-графа (или raw), `params_key/statics_key` —
/// ключи варианта/страницы.
#[derive(Clone, Debug)]
pub struct MaterialPassSnapshot {
    pub name: String,
    /// Актуальная позиция в `.gmat`; scheduler использует её вместо порядка
    /// кэширования скомпилированных вариантов.
    pub order: usize,
    pub phase: crate::material_pass::PassPhase,
    pub shader: u64,
    /// Хэш структуры/текста конкретного entry этого pass-шейдера (разные
    /// статические наборы одного uid — разные entry).
    pub identity_hash: u64,
    pub params_key: u64,
    pub statics_key: u64,
    pub layout: crate::material_pass::MaterialPassLayout,
    /// Custom targets, объявленные владельцем этого материала.
    pub targets: Vec<MaterialTargetSnapshot>,
    /// Явные зависимости по именам pass'ов (`material_uid/pass` или локальное).
    pub after: Vec<String>,
    /// Ошибка резолва/layout'а; пасс пропускается, остальные живут.
    pub error: Option<String>,
}

/// Material-local render target: имя/layout; текстура аллоцируется рендером.
#[derive(Clone, Debug)]
pub struct MaterialTargetSnapshot {
    pub sample_count: u32,
    pub owner: u64,
    pub name: String,
    pub format: wgpu::TextureFormat,
    pub scale: f32,
}

/// Свободный граф кадра (SG21c/d): граф + тела его функций (FunctionCall
/// резолвится по ним, мимо общей библиотеки .gsf).
#[derive(Clone, Debug)]
pub struct FreeGraphSnapshot {
    pub graph: ShaderGraph,
    pub fns: Vec<ShaderGraph>,
}

/// Граф-функция кадра (SG19): клон .gsf + ключ ассета (uid, путь).
#[derive(Clone, Debug)]
pub struct SgFnGraph {
    pub uid: u64,
    pub path: String,
    pub graph: ShaderGraph,
}

/// Резолвер функций поверх снапшота кадра (SG19): uid-совпадение имеет
/// приоритет, пустой uid резолвится по пути.
pub struct FrameFnSource<'a>(pub &'a [SgFnGraph]);
impl crate::shader_graph::SgFnSource for FrameFnSource<'_> {
    fn resolve_fn(&self, uid: u64, path: &str) -> Option<&ShaderGraph> {
        self.0
            .iter()
            .find(|f| (uid != 0 && f.uid == uid) || f.path == path)
            .map(|f| &f.graph)
    }
}

/// Кастомные параметры кадра (42a/42b): layout обоих наборов проекта +
/// значения по умолчанию (порядок = порядок слов блока после built-in vec4).
/// 42a/42b пишут дефолты всем инстансам; per-surface значения — 42c,
/// per-instance материальные — 42d.
#[derive(Clone, Debug, Default)]
pub struct SgCustomParamsFrame {
    pub layout: crate::shader_graph::SgCustomParams,
    /// Дефолты поверхностного набора (len == layout.surface.len()).
    pub surface_defaults: Vec<f32>,
    /// Дефолты материального набора (len == layout.material.len()).
    pub material_defaults: Vec<f32>,
    /// Значения поверхностного набора ПО ИНСТАНСАМ (42c): плоский массив
    /// упакованных слов, выровнен по порядку `instances` — блок инстанса i
    /// занимает `surface.len()` слов с i·len. Пуст — все берут дефолты.
    pub surface_values: Vec<u32>,
    /// Значения материального набора ПО ИНСТАНСАМ (42d): мерж цепочки
    /// .gsm и оверрайдов сущности/поверхности; выравнивание то же.
    /// Пуст — все берут дефолты.
    pub material_values: Vec<u32>,
    /// Глобальный набор (42e): упакованные слова (i32/u32 битами f32),
    /// len == layout.global.len() (v1: дефолт = значение). Едут в
    /// Frame.globals кадра — литерал до 16 слов.
    pub global_words: Vec<f32>,
}

impl SgCustomParamsFrame {
    /// Размер блока набора; пустой layout — один built-in vec4 (биндинг
    /// обязан указывать на валидный буфер даже без нод-потребителей).
    pub fn block_bytes_of(&self, surface: bool) -> u64 {
        self.layout.block_bytes_of(surface).max(16)
    }
}

/// Граф кадра (SG8): запечённый клон + страница значений параметров (128 строк свойств, UV и константы,
/// дефолты/оверрайды с резолвом текстур в слои) и ключ значений. Одинаковые
/// (uid, ключ) → один дро-слот.
#[derive(Clone, Debug)]
pub struct SgFrameGraph {
    pub uid: u64,
    pub graph: ShaderGraph,
    /// Ключ страницы ДИНАМИЧЕСКИХ значений (дро-слоты).
    pub params_key: u64,
    pub params_page: [f32; crate::shader_graph::SG_PARAMS_PAGE_FLOATS],
    /// Optional packed Surface/Glass layout for the storage backend; legacy passes still use their own page.
    pub params_storage_rows: Option<std::sync::Arc<[[f32; 4]]>>,
    /// Значения статических параметров (SG11b): ключ варианта пайплайна.
    pub statics: std::collections::BTreeMap<String, crate::shader_graph::SgParamValue>,
    /// Хэш структуры графа со статиками, функциями и запечёнными слоями;
    /// для raw WGSL — хэш исходника. Считается один раз на cache miss в мире.
    pub identity_hash: u64,
    /// Рукописный шейдер (SG16): Some — вариант компилируется из текста
    /// файла целиком (`graph.kind` выбирает семейство пайплайнов; параметров
    /// и статов у raw нет — страница нулей).
    pub code: Option<Box<str>>,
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

/// Подсветка полигонов поверхности (клик по строке в «Поверхностях»
/// инспектора): треугольники LOD0 поверхности в ЛОКАЛЬНЫХ координатах
/// меша, поднимаются мировой матрицей объекта кадра — вспышка едет за
/// объектом. Аддитивный оверлей в fogged, гаснет за 2 с после 3 с
/// полной яркости. verts — 3 f32 на вершину (triangle soup).
pub struct SurfaceFlashSnapshot {
    pub verts: std::sync::Arc<Vec<f32>>,
    pub model: Mat4,
    /// Линейный HDR-цвет rgb × интенсивность в a (a=0 — стадия не рисует).
    pub color: [f32; 4],
}

/// Максимум одновременных точечных света. Кластеризация (фаза 3, приём
/// Bevy) снимает старый кап в 8: каждый пиксель шейдит только свет своего
/// кластера (битовая маска 32 огня на кластер 16×16×16).
pub const MAX_POINT_LIGHTS: usize = 32;

/// Максимум инстансов (storage-буфер фазы 5; GPU-куллинг снимает смысл капа,
/// Начальная ёмкость GPU-пула инстансов. Это не предел сцены:
/// буферы увеличиваются в ensure_instance_capacity при необходимости.
pub const INITIAL_INSTANCE_CAPACITY: usize = 16_384;

/// Максимум декалей (storage-буфер 50a; у лимита uniform 16 КБ при 240 Б на
/// декаль потолок был бы ~93, поэтому массив живёт в storage).
pub const MAX_DECALS: usize = 256;

/// Форма bounded Shader Graph Volume. Legacy froxel использует Sphere.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VolumeShape {
    #[default]
    Sphere,
    Box,
}

/// Локальный туманный объём (Beautify-каталога нет — дополнение к глобальному
/// froxel-туману): legacy-сфера либо bounded Shader Graph Volume.
#[derive(Clone, Copy, Debug)]
pub struct FogVolumeSnapshot {
    pub center: Vec3,
    pub radius: f32,
    /// Цвет инскаттера (линейный, альбедо тумана).
    pub tint: Vec3,
    /// Пиковая плотность в центре (1/м).
    pub density: f32,
    /// 0 = legacy froxel; иначе UID Volume Shader Graph.
    pub shader: u64,
    pub texture_layer: Option<u32>,
    pub atlas: [u32; 2],
    pub steps: u32,
    pub shadow_steps: u32,
    pub shadow_distance: f32,
    /// Для Shader Graph Volume: канонический bounds [-1,1]^3.
    /// Для legacy froxel игнорируется.
    pub world_to_local: Mat4,
    pub shape: VolumeShape,
}

/// Максимум туманных объёмов в кадре (uniform-буфер 16 × 32 Б).
pub const MAX_FOG_VOLUMES: usize = 16;

/// Максимум туманных лент (uniform-буфер fog_scatter, 8 × 16 Б).
pub const MAX_FOG_BANDS: usize = 8;

/// Вид туманной ленты: профиль плотности по высоте.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FogBandKind {
    /// «Река/море»: экспоненциальный спад от заданного уровня (level =
    /// уровень воды, softness = спад k, 1/м). С heightmap — только где
    /// земля ниже уровня воды (маска smoothstep(level − H)).
    River,
    /// «Слой»: гауссова полоса (level = центр, softness = ширина w, м).
    Layer,
    /// «Рельеф»: подушка над карты высот (softness = толщина/мягкость
    /// кромки, м; level не используется). Без heightmap не даёт плотности.
    Terrain,
}

/// Туманная лента: добавка плотности σ(y) к глобальному exp-профилю.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FogBandSnapshot {
    pub kind: FogBandKind,
    /// Пиковая плотность ленты (1/м).
    pub density: f32,
    /// Речь — уровень воды (м); слой — центр полосы (м).
    pub level: f32,
    /// Речь — спад k (1/м); слой — ширина w (м).
    pub softness: f32,
}

/// Дефолт дальности тома тумана (м): froxel-сетка по Z маппится на
/// [near, min(cam_far, max_distance)] — шаг срезов не растягивается на
/// игровые дальности камеры (TLoU2-стиль, temporal-стабильность тумана).
pub const FOG_MAX_DISTANCE_DEFAULT: f32 = 300.0;

/// Наложение тумана на env-небо (HDRI / шейдер-граф; процедурное небо
/// туманится всегда полным маршем). Сериализуется строкой (off/blend/full).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FogSkyMode {
    /// Небо без тумана (поведение до появления режимов).
    Off,
    /// Полный туман смешивается с сырым небом по `sky_blend` (0..1).
    Blend,
    /// Env-небо туманится тем же маршем, что и процедурное.
    Full,
}

impl Default for FogSkyMode {
    fn default() -> Self {
        Self::Off
    }
}

/// Auto retains an authored XZ texture. Explicit modes keep that texture
/// reference intact when comparing procedural noise with and without a mask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FogNoiseMode {
    #[default]
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "volume_3d")]
    Volume3d,
    #[serde(rename = "masked_3d")]
    Masked3d,
}

impl FogNoiseMode {
    pub(crate) fn shader_mode(self, has_mask: bool) -> f32 {
        match (self, has_mask) {
            (Self::Auto, true) => 1.0,     // legacy XZ
            (Self::Masked3d, true) => 2.0, // volume times mask
            _ => 0.0,                      // procedural volume alone
        }
    }

    pub fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// Keep an angular lobe finite even for an exactly axial ray. Non-finite
/// scene input has no useful directionality; use a neutral isotropic medium.
pub const FOG_MAX_ANISOTROPY: f32 = 0.95;
pub fn fog_anisotropy(g: f32) -> f32 {
    if g.is_finite() {
        g.clamp(-FOG_MAX_ANISOTROPY, FOG_MAX_ANISOTROPY)
    } else {
        0.0
    }
}

/// Настройки тумана сцены (глобальный exp-профиль + ленты + шум).
#[derive(Clone, Debug, PartialEq)]
pub struct FogSettingsSnapshot {
    /// Mean scattering cosine. Shared by Global, Layer, Box and Baked media.
    pub anisotropy: f32,
    /// Плотность у земли (1/м).
    pub density: f32,
    /// Высотный спад глобального профиля (1/м).
    pub height_falloff: f32,
    /// Ветер: скорость прокрутки шума, м/с (x, z).
    pub wind: [f32; 2],
    pub noise_mode: FogNoiseMode,
    /// Spatial frequency (cells/metre in XYZ; legacy mask uses repeats/metre on XZ).
    pub noise_scale: f32,
    /// Сила шума 0..1 (0 — выкл).
    pub noise_strength: f32,
    /// Дальность тома тумана (м): срезы по Z сгущены к началу [near,
    /// min(cam_far, max_distance)].
    pub max_distance: f32,
    /// Наложение тумана на env-небо (HDRI/граф). Процедурное небо
    /// туманится всегда — режим его не касается.
    pub sky_mode: FogSkyMode,
    /// Доля тумана в режиме смешивания (0..1; 0 — сырое небо, 1 — полный
    /// туман).
    pub sky_blend: f32,
    pub temporal_alpha: f32,
    pub spatial_filter: bool,
    pub base_height: f32,
    pub tint: Vec3,
    /// Ленты плотности (кап [`MAX_FOG_BANDS`]).
    pub bands: Vec<FogBandSnapshot>,
}

impl Default for FogSettingsSnapshot {
    fn default() -> Self {
        Self {
            density: crate::stage::FOG_DENSITY,
            anisotropy: 0.0,
            height_falloff: crate::stage::FOG_HEIGHT_FALLOFF,
            wind: [0.0; 2],
            noise_scale: 1.0,
            noise_mode: FogNoiseMode::Auto,
            noise_strength: 0.0,
            max_distance: FOG_MAX_DISTANCE_DEFAULT,
            sky_mode: FogSkyMode::Off,
            sky_blend: 0.5,
            temporal_alpha: crate::stage::FOG_TEMPORAL_ALPHA,
            spatial_filter: true,
            base_height: 0.0,
            tint: Vec3::ONE,
            bands: Vec::new(),
        }
    }
}

impl RenderSnapshot {
    /// SG volumes use a separate segment pass; they never activate the froxel march.
    pub fn has_froxel_fog(&self) -> bool {
        self.fog_enabled
            || (self.local_fog_enabled
                && (!self.fog_media.is_empty() || self.fog_volumes.iter().any(|v| v.shader == 0)))
    }
}

/// Baked extinction samples in X-major order. Scale converts samples to m^-1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FogFieldFormat {
    R8Unorm,
    R16Float,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FogFieldSnapshot {
    pub uid: u64,
    pub revision: u64,
    pub size: [u32; 3],
    pub format: FogFieldFormat,
    pub scale: f32,
    pub data: std::sync::Arc<[u8]>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FogMediumSnapshot {
    pub id: u64,
    /// Affine world position to unit cube. Supports mirrored/nonuniform transforms.
    pub world_to_uvw: Mat4,
    pub tint: Vec3,
    pub density: f32,
    pub edge: f32,
    pub noise_strength: f32,
    /// None means analytic Box. Missing/stale baked fields must not be emitted.
    pub field: Option<FogFieldSnapshot>,
}

/// Текстура шума тумана: luma8-пиксели, заливаются при смене `key`
/// (ensure_fog_noise по образцу sky env). None — шум выключен.
#[derive(Clone)]
pub struct FogNoiseSnapshot {
    /// Хэш контента; 0 зарезервирован («нет текстуры»).
    pub key: u64,
    pub width: u32,
    pub height: u32,
    /// Пиксели luma8, row-major, верхняя строка — z минимальный.
    pub gray8: std::sync::Arc<Vec<u8>>,
}

/// Максимум партикл-систем в сцене: слоты read-only storage-таблицы
/// параметров + пулы CPU-симуляции.
pub const MAX_PARTICLE_SYSTEMS: usize = 16;
/// Параметры системы для shaders/particles.wgsl: 5 × vec4f.
pub const PARTICLE_SYSTEM_FLOATS: usize = 20;
pub const PARTICLE_SYSTEM_PARAMS_BYTES: u64 = (PARTICLE_SYSTEM_FLOATS * 4) as u64;

// ─── Частицы (этап 17) ───────────────────────────────────────────────────

/// Число f32 на частицу в буфере рендера (зеркало Particle в
/// shaders/particles.wgsl: 7 × vec4).
pub const PARTICLE_RECORD_FLOATS: usize = 28;

/// Запись частицы для рендера (112 байтов): текущий и предыдущий билборды.
/// Предыдущие оси включают размер, поворот, stretch и базис прошлой камеры,
/// поэтому motion vectors не зависят от стабильного индекса после сортировки.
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
    /// Кадр flipbook, вычисленный CPU по времени жизни частицы.
    pub flipbook_frame: f32,
    /// Нормированный возраст 0..1 для flow map и других lifetime-эффектов.
    pub lifetime_t: f32,
    /// Индекс параметров системы в ParticleFrame.draws.
    pub system: u32,
    /// Мировой центр квада в предыдущем кадре.
    pub prev_pos: Vec3,
    /// Мировые смещения единичных corner.x/y предыдущего квада. Уже содержат
    /// предыдущие размер, поворот, velocity stretch и camera basis.
    pub prev_axis_x: Vec3,
    pub prev_axis_y: Vec3,
}

impl ParticleRecord {
    /// Плоская запись (порядок зеркалит shaders/particles.wgsl).
    pub fn write(&self, out: &mut Vec<f32>) {
        out.extend_from_slice(&[self.pos.x, self.pos.y, self.pos.z, self.size]);
        out.extend_from_slice(&self.color);
        out.extend_from_slice(&[self.rot, self.stretch, self.vel_view[0], self.vel_view[1]]);
        out.extend_from_slice(&[
            self.flipbook_frame,
            self.system as f32,
            self.lifetime_t,
            0.0,
        ]);
        out.extend_from_slice(&[self.prev_pos.x, self.prev_pos.y, self.prev_pos.z, 0.0]);
        out.extend_from_slice(&[
            self.prev_axis_x.x,
            self.prev_axis_x.y,
            self.prev_axis_x.z,
            0.0,
        ]);
        out.extend_from_slice(&[
            self.prev_axis_y.x,
            self.prev_axis_y.y,
            self.prev_axis_y.z,
            0.0,
        ]);
    }
}

/// Режим particle pipeline; числа — контракт shaders/particles.wgsl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum ParticleMode {
    Alpha = 0,
    Additive = 1,
    Distortion = 2,
}

/// Параметры одной системы: storage-таблица адресуется `ParticleRecord.system`.
#[derive(Clone, Debug)]
pub struct ParticleDraw {
    /// Индекс партикл-системы в списке мира (и слот GPU-параметров).
    pub system: u32,
    /// Число живых записей системы (для статистики и раннего skip).
    pub count: u32,
    /// Слой цветной текстуры в material-массиве (0 — белый).
    pub texture_layer: u32,
    /// Слой normal-карты в линейном data-массиве.
    pub normal_layer: u32,
    /// Слой RG flow map в линейном data-массиве (0 — выкл).
    pub flow_layer: u32,
    /// Слой скалярной distortion-маски в линейном data-массиве.
    pub distortion_layer: u32,
    pub mode: ParticleMode,
    /// Глубина fade мягких частиц (0 — выкл).
    pub soft: f32,
    /// Колонки/строки flipbook-атласа.
    pub flipbook_tiles: [u32; 2],
    pub normal_strength: f32,
    /// Сила UV-advection по flow map за нормированное время жизни.
    pub flow_strength: f32,
    /// Сила экранного смещения Distortion в долях высоты кадра.
    pub distortion_strength: f32,
    /// Cutout-запись глубины в стадии particles (только Alpha/Additive).
    pub depth_write: bool,
    /// Cutout CSM/point-shadow variants.
    pub cast_shadows: bool,
    /// Запись движения самой частицы и камеры в velocity target.
    pub motion_vectors: bool,
    /// Hashed alpha test с бинарным покрытием и MASK_BIT_ALPHA_HASH для TAA.
    pub alpha_hashed: bool,
    /// Общий порог alpha для depth/shadow variants.
    pub alpha_cutoff: f32,
    /// Particle Shader Graph (.gsg kind=particle); 0 — встроенный pipeline.
    pub shader: u64,
    /// Ключи страницы динамических параметров и static-варианта графа.
    pub sg_params_key: u64,
    pub sg_statics_key: u64,
    /// Редакторская видимость; симуляция скрытой системы продолжается.
    pub visible: bool,
}

/// Кадр частиц: единственное, что уходит в рендер (как skin_palette).
#[derive(Clone, Default, Debug)]
pub struct ParticleFrame {
    /// Глобально отсортированный back-to-front массив (28 f32 на частицу).
    pub records: Vec<f32>,
    /// Параметры систем, адресуемые из каждой записи.
    pub draws: Vec<ParticleDraw>,
}

impl ParticleFrame {
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[cfg(test)]
mod strict_camera_policy_tests {
    use super::*;

    #[test]
    fn only_camera_owns_temporal_history() {
        let mut settings = ShadowSettings::default();
        assert_eq!(settings.upstream_denoiser(), settings.denoiser);
        settings.dithering.camera_two_frame = true;
        settings.dithering.complementary_alpha = true;
        settings.denoiser.max_history = 48;
        let upstream = settings.upstream_denoiser();
        assert!(!upstream.temporal && !upstream.adaptive_rays);
        assert_eq!(upstream.max_history, 1);
        assert_eq!(upstream.spatial, settings.denoiser.spatial);
        assert_eq!(settings.denoiser.max_history, 48);
        assert!(settings.dithering.temporal);
        let camera = settings.dithering;
        settings.denoiser.apply_quality(0);
        assert_eq!(settings.dithering, camera);
        settings.dithering.max_history = 100;
        assert_eq!(settings.sanitized().dithering.max_history, 2);
    }

    #[test]
    fn alpha_alternates_only_with_two_frame_reprojection() {
        let mut settings = DitheringSettings {
            complementary_alpha: true,
            ..Default::default()
        };
        assert!(!settings.alternates_alpha());
        settings.camera_two_frame = true;
        assert!(!settings.alternates_alpha());
        settings.full_coverage = true;
        assert!(!settings.alternates_alpha());
        settings.alternate_phases = true;
        assert!(settings.alternates_alpha());
        settings.temporal = false;
        assert!(!settings.alternates_alpha());
        settings.temporal = true;
        settings.max_history = 1;
        assert!(!settings.alternates_alpha());
        settings.max_history = 2;
        assert!(settings.alternates_alpha());
        settings.complementary_alpha = false;
        assert!(!settings.alternates_alpha());
    }

    #[test]
    fn legacy_dithering_migrates_and_new_blocks_are_independent() {
        let old = serde_yaml_ng::to_string(&ShadowSettings::default()).unwrap();
        let old = format!(
            "{old}denoiser:\n  enabled: true\n  complementary_alpha: true\n  camera_two_frame: true\n  max_history: 16\n  atrous_iterations: 5\n"
        );
        let mut settings: ShadowSettings = serde_yaml_ng::from_str(&old).unwrap();
        assert!(settings.dithering.strict_camera());
        assert_eq!(settings.dithering.max_history, 2);
        assert_eq!(settings.dithering.atrous_iterations, 5);
        assert_eq!(settings.denoiser.max_history, 16);
        settings.denoiser.apply_quality(0);
        assert_eq!(settings.dithering.atrous_iterations, 5);
        let encoded = serde_yaml_ng::to_string(&settings).unwrap();
        assert_eq!(
            serde_yaml_ng::from_str::<ShadowSettings>(&encoded).unwrap(),
            settings
        );
        let explicit = format!("{old}dithering:\n  camera_two_frame: false\n");
        let migrated: ShadowSettings = serde_yaml_ng::from_str(&explicit).unwrap();
        assert_eq!(migrated.dithering, DitheringSettings::default());
    }
}

#[cfg(test)]
mod transparency_mode_tests {
    use super::TransparencyMode;

    #[test]
    fn auto_sorted_and_weighted_policy_and_serialization() {
        let modes = [
            (TransparencyMode::Auto, "auto"),
            (TransparencyMode::WeightedOit, "weighted_oit"),
            (TransparencyMode::Sorted, "sorted"),
            (TransparencyMode::Hybrid, "hybrid"),
        ];
        for (mode, key) in modes {
            let serialized = serde_yaml_ng::to_string(&mode).unwrap();
            assert!(serialized.contains(key), "{serialized}");
            let decoded: TransparencyMode = serde_yaml_ng::from_str(&serialized).unwrap();
            assert_eq!(decoded, mode);
            assert!(!mode.uses_weighted_oit(false, true));
            assert!(!mode.uses_weighted_oit(true, false));
        }
        assert!(TransparencyMode::Auto.uses_weighted_oit(true, true));
        assert!(TransparencyMode::WeightedOit.uses_weighted_oit(true, true));
        assert!(!TransparencyMode::Sorted.uses_weighted_oit(true, true));
        assert!(TransparencyMode::Auto.uses_hybrid(true, true));
        assert!(!TransparencyMode::Auto.uses_hybrid(true, false));
        assert!(!TransparencyMode::WeightedOit.uses_hybrid(true, true));
        assert!(!TransparencyMode::Sorted.uses_hybrid(true, true));
        assert!(TransparencyMode::Hybrid.uses_hybrid(true, false));
        assert!(!TransparencyMode::Hybrid.uses_hybrid(false, true));
        let unknown: TransparencyMode = serde_yaml_ng::from_str("new_future_mode").unwrap();
        assert_eq!(unknown, TransparencyMode::Auto);
        assert_eq!(TransparencyMode::default(), TransparencyMode::Auto);
    }
}

pub use crate::celestial::CelestialSnapshot;

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// Версия формата .gsg (несовместимые правки модели — инкремент).
/// SG8 (v2): секция `params` — именованные параметры графа; их значения
/// едут в uniform-странице кадра и в структуру варианта не входят.
pub const SG_VERSION: u32 = 3;

// Keep the spelling used by .gsf and the pin identity in one table.
// texture_2d_array<f32> retains its existing Texture2DArray variant.
macro_rules! image_pin_types {
    ($($kind:ident => $name:literal,)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
        pub enum SgImageType { $($kind,)* }

        impl SgImageType {
            pub(super) fn parse(ty: &str) -> Option<Self> {
                match ty { $($name => Some(Self::$kind),)* _ => None }
            }
            pub fn wgsl_name(self) -> &'static str {
                match self { $(Self::$kind => $name,)* }
            }
        }
    };
}

image_pin_types! {
    D1F32 => "texture_1d<f32>",
    D1I32 => "texture_1d<i32>",
    D1U32 => "texture_1d<u32>",
    D2F32 => "texture_2d<f32>",
    D2I32 => "texture_2d<i32>",
    D2U32 => "texture_2d<u32>",
    DepthD2 => "texture_depth_2d",
    D2ArrayI32 => "texture_2d_array<i32>",
    D2ArrayU32 => "texture_2d_array<u32>",
    DepthD2Array => "texture_depth_2d_array",
    D3F32 => "texture_3d<f32>",
    D3I32 => "texture_3d<i32>",
    D3U32 => "texture_3d<u32>",
    CubeF32 => "texture_cube<f32>",
    CubeI32 => "texture_cube<i32>",
    CubeU32 => "texture_cube<u32>",
    DepthCube => "texture_depth_cube",
    CubeArrayF32 => "texture_cube_array<f32>",
    CubeArrayI32 => "texture_cube_array<i32>",
    CubeArrayU32 => "texture_cube_array<u32>",
    DepthCubeArray => "texture_depth_cube_array",
    MsD2F32 => "texture_multisampled_2d<f32>",
    MsD2I32 => "texture_multisampled_2d<i32>",
    MsD2U32 => "texture_multisampled_2d<u32>",
    DepthMsD2 => "texture_depth_multisampled_2d",
}

/// Тип значения на порту. Скаляр на векторном входе сплатится.
/// Bool-семейство (SG13b) — результат сравнений и вход select/any/all:
/// булевы значения НЕ сплатятся к float и наоборот (проверка строгая).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SgType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Bool,
    BoolVec2,
    BoolVec3,
    BoolVec4,
    /// Состояние сэмплера (нода SamplerState): значение рёбра — ИМЯ
    /// пресета WGSL (статическое), живёт только на рёбрах к портам
    /// «sampler» текстурных нод. В выражения не сплатится, ширина 0.
    SamplerState,
    /// Матрица 4×4 (волна .gsf-3): тип fn-пинов .gsf — WGSL `mat4x4f`.
    /// Ширина 0 (не участвует в выводе доминирующей ширины); арифметика
    /// через полиморфные ноды — операторы `mat4x4f * mat4x4f` и
    /// `mat4x4f * vecNf` валидны в WGSL, сплат на матрицу не генерируется.
    Matrix4,
    /// Текстура-объект (волна «Texture2D-пины»): хэндл `texture_2d_array<f32>`
    /// — движковые материал-текстуры суть пресет-массивы (material_tex /
    /// material_data_tex). Ширина 0; let хэндла в WGSL невалиден — значение
    /// ребра инлайнится в потребителя (механика SamplerState). Продюсер —
    /// нода TextureObject, потребитель — SampleObject / fn-пин.
    Texture2DArray,
    Image(SgImageType),
    /// Semantic reference to one material-library 2D asset, not a WGSL resource handle.
    TextureAsset2D,
    /// A logical material array (not a raw WGSL binding).
    TextureArrayRef,
}

impl SgType {
    pub fn wgsl_name(self) -> &'static str {
        match self {
            SgType::Scalar => "f32",
            SgType::Vec2 => "vec2f",
            SgType::Vec3 => "vec3f",
            SgType::Vec4 => "vec4f",
            SgType::Bool => "bool",
            SgType::BoolVec2 => "vec2<bool>",
            SgType::BoolVec3 => "vec3<bool>",
            SgType::BoolVec4 => "vec4<bool>",
            SgType::SamplerState => "sampler",
            SgType::Matrix4 => "mat4x4f",
            SgType::Texture2DArray => "texture_2d_array<f32>",
            SgType::Image(image) => image.wgsl_name(),
            SgType::TextureAsset2D => "Texture2D",
            SgType::TextureArrayRef => "Texture2DArray",
        }
    }

    pub fn is_resource(self) -> bool {
        matches!(
            self,
            Self::SamplerState
                | Self::Texture2DArray
                | Self::Image(_)
                | Self::TextureAsset2D
                | Self::TextureArrayRef
        )
    }

    /// Число компонент (ширина) — по ней выбирается доминирующий тип.
    /// У SamplerState компонент нет: 0 не влияет на max-ширину.
    pub fn width(self) -> usize {
        match self {
            SgType::Scalar | SgType::Bool => 1,
            SgType::Vec2 | SgType::BoolVec2 => 2,
            SgType::Vec3 | SgType::BoolVec3 => 3,
            SgType::Vec4 | SgType::BoolVec4 => 4,
            SgType::SamplerState
            | SgType::Matrix4
            | SgType::Texture2DArray
            | SgType::Image(_)
            | SgType::TextureAsset2D
            | SgType::TextureArrayRef => 0,
        }
    }

    /// Float-тип по ширине (bool-семейство им не порождается).
    pub fn from_width(w: usize) -> SgType {
        match w {
            1 => SgType::Scalar,
            2 => SgType::Vec2,
            3 => SgType::Vec3,
            _ => SgType::Vec4,
        }
    }

    /// Bool-тип той же ширины (результат сравнения float-значений).
    pub fn bool_of(width: usize) -> SgType {
        match width {
            1 => SgType::Bool,
            2 => SgType::BoolVec2,
            3 => SgType::BoolVec3,
            _ => SgType::BoolVec4,
        }
    }

    /// Булев ли тип (сравнения/логика; со float не смешивается).
    pub fn is_bool(self) -> bool {
        matches!(
            self,
            SgType::Bool | SgType::BoolVec2 | SgType::BoolVec3 | SgType::BoolVec4
        )
    }
}

impl fmt::Display for SgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wgsl_name())
    }
}

// ─── Состояния сэмплеров (по образцу Sampler State в Unity Shader Graph) ──

/// Фильтрация пресета: Point — Nearest/Nearest (мип Nearest), Linear —
/// билинейная (маг/мин Linear, мип Nearest), Trilinear — Linear + линейный
/// мип (как легаси material_sampler).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgSmpFilter {
    Point,
    #[default]
    Linear,
    Trilinear,
}

impl SgSmpFilter {
    pub const ALL: &[Self] = &[Self::Point, Self::Linear, Self::Trilinear];

    pub fn label(self) -> &'static str {
        match self {
            Self::Point => "Point",
            Self::Linear => "Linear",
            Self::Trilinear => "Trilinear",
        }
    }
}

/// Адресация UV. Mirror — MirrorRepeat; MirrorOnce из Unity не переносим
/// (wgpu знает только Repeat/ClampToEdge/MirrorRepeat).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgSmpWrap {
    #[default]
    Repeat,
    Clamp,
    Mirror,
}

impl SgSmpWrap {
    pub const ALL: &[Self] = &[Self::Repeat, Self::Clamp, Self::Mirror];

    pub fn label(self) -> &'static str {
        match self {
            Self::Repeat => "Repeat",
            Self::Clamp => "Clamp",
            Self::Mirror => "Mirror",
        }
    }
}

/// Анизотропия. В таблице пресетов анизо >1 есть только у Trilinear +
/// Repeat/Clamp (бюджет слотов, см. [`SG_PRESETS`]); иной запрос —
/// ошибка компиляции со списком валидных.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgSmpAniso {
    #[default]
    None,
    A4,
    A16,
}

impl SgSmpAniso {
    pub const ALL: &[Self] = &[Self::None, Self::A4, Self::A16];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "Выкл",
            Self::A4 => "x4",
            Self::A16 => "x16",
        }
    }

    /// Множитель для wgpu anisotropy_clamp (1 = выкл).
    pub fn clamp(self) -> u16 {
        match self {
            Self::None => 1,
            Self::A4 => 4,
            Self::A16 => 16,
        }
    }

    /// Допустима ли анизотропия при данных фильтре/адресации: >1 — только
    /// у Trilinear + Repeat/Clamp (wgpu при anisotropy_clamp > 1 требует
    /// линейных фильтров на всех трёх уровнях — Point/Linear отпадают;
    /// Mirror не добили из-за бюджета слотов [`SG_PRESETS`]). Гвард-тест
    /// держит правило равным таблице.
    pub fn allowed(self, filter: SgSmpFilter, wrap: SgSmpWrap) -> bool {
        self == Self::None || (filter == SgSmpFilter::Trilinear && wrap != SgSmpWrap::Mirror)
    }

    /// Варианты для комбо UI при данных фильтре/адресации: полный список,
    /// если анизотропия достижима, иначе только «Выкл».
    pub fn choices(filter: SgSmpFilter, wrap: SgSmpWrap) -> &'static [Self] {
        if Self::A4.allowed(filter, wrap) {
            Self::ALL
        } else {
            &[Self::None]
        }
    }
}

/// Мип-режим текстурной ноды (по образцу Mip Sampling Mode у Sample
/// Texture 2D в Unity): Standard — авто по градиентам (textureSample),
/// Lod — явный уровень (textureSampleLevel; ЕДИНСТВЕННЫЙ режим, доступный
/// в vertex-стадии), Gradient — свои ddx/ddy, Bias — сдвиг автоматики.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgMipMode {
    #[default]
    Standard,
    Lod,
    Gradient,
    Bias,
}

impl SgMipMode {
    pub const ALL: &[Self] = &[Self::Standard, Self::Lod, Self::Gradient, Self::Bias];

    pub fn label(self) -> &'static str {
        match self {
            Self::Standard => "Авто (Standard)",
            Self::Lod => "LOD (явный)",
            Self::Gradient => "Gradient (ddx/ddy)",
            Self::Bias => "Bias",
        }
    }
}

/// Дефолт мип-режима сериализуем, но строку не засоряет.
pub fn is_standard_mip(m: &SgMipMode) -> bool {
    *m == SgMipMode::Standard
}

/// Тип выборки текстурной ноды (аналог Type у Sample Texture 2D Unity):
/// Default — цвет (sRGB-массив material_tex), Normal — карта нормалей
/// (линейный массив material_data_tex + распаковка *2−1). При Normal слой
/// ConstantTexture запекается в DATA-библиотеку, SampleTexture читает слот
/// нормал-карты материала (params3.x, как SampleNormal).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgTexType {
    #[default]
    Default,
    Normal,
}

impl SgTexType {
    pub const ALL: &[Self] = &[Self::Default, Self::Normal];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "По умолчанию",
            Self::Normal => "Нормаль",
        }
    }
}

/// Пространство выходной нормали (аналог Space; влияет только при
/// SgTexType::Normal): Tangent — распакованный вектор как есть; World —
/// через общий мировой TBN поверхности (Mikk или производные UV); View —
/// мировая, повёрнутая frame.view; Object — объектная, в мировую через
/// object.normal_mat (поле инстанса, objects.wgsl).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgNormalSpace {
    #[default]
    Tangent,
    World,
    View,
    Object,
}

impl SgNormalSpace {
    pub const ALL: &[Self] = &[Self::Tangent, Self::World, Self::View, Self::Object];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tangent => "Тангент",
            Self::World => "Мир",
            Self::View => "Вид",
            Self::Object => "Объект",
        }
    }
}

pub fn is_default_tex(t: &SgTexType) -> bool {
    *t == SgTexType::Default
}

pub fn is_tangent_space(s: &SgNormalSpace) -> bool {
    *s == SgNormalSpace::Tangent
}

/// Статический пресет сэмплера: (filter, wrap, aniso) → имя WGSL.
pub struct SgPreset {
    pub name: &'static str,
    pub filter: SgSmpFilter,
    pub wrap: SgSmpWrap,
    pub aniso: SgSmpAniso,
}

/// Таблица пресетов — ЕДИНЫЙ источник правды для кодогена (имена в WGSL),
/// bgl_geometry_sg (биндинги g1b11..g1b(11+N-1)) и создания wgpu-сэмплеров.
/// Сэмплеры статические: per-material не хранится, слоты не расходуются
/// (как пресеты `_SamplerState_*_sampler` у Unity).
///
/// ЛИМИТ СЛОТОВ: wgpu/D3D12 — 16 сэмплеров на стадию. Фрагмент меш-пасса:
/// material_sampler + material_sampler_clamp + linear_sampler = 3 занято,
/// 13 пресетов ниже = 16, запас 0: два слота ушли на добивку ряда
/// Trilinear × Repeat/Clamp × «Выкл» — иначе комбо UI анизотропии
/// предлагало недостижимые состояния (см. [`SgSmpAniso::allowed`]).
/// Добавление пресета сверх — нельзя без изъятия (вышли бы за 16).
pub const SG_PRESETS: &[SgPreset] = &[
    SgPreset {
        name: "sg_smp_point_repeat",
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Repeat,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_point_clamp",
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_point_mirror",
        filter: SgSmpFilter::Point,
        wrap: SgSmpWrap::Mirror,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_linear_repeat",
        filter: SgSmpFilter::Linear,
        wrap: SgSmpWrap::Repeat,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_linear_clamp",
        filter: SgSmpFilter::Linear,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_linear_mirror",
        filter: SgSmpFilter::Linear,
        wrap: SgSmpWrap::Mirror,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_trilinear_mirror",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Mirror,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_trilinear_repeat",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Repeat,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_trilinear_repeat_a4",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Repeat,
        aniso: SgSmpAniso::A4,
    },
    SgPreset {
        name: "sg_smp_trilinear_repeat_a16",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Repeat,
        aniso: SgSmpAniso::A16,
    },
    SgPreset {
        name: "sg_smp_trilinear_clamp",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::None,
    },
    SgPreset {
        name: "sg_smp_trilinear_clamp_a4",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::A4,
    },
    SgPreset {
        name: "sg_smp_trilinear_clamp_a16",
        filter: SgSmpFilter::Trilinear,
        wrap: SgSmpWrap::Clamp,
        aniso: SgSmpAniso::A16,
    },
];

/// Имя пресета по состоянию; нет в таблице — None (кодоген отвергнет
/// запрос со списком валидных, как «not all modes on all platforms» у Unity).
pub fn sg_preset_name(
    filter: SgSmpFilter,
    wrap: SgSmpWrap,
    aniso: SgSmpAniso,
) -> Option<&'static str> {
    SG_PRESETS
        .iter()
        .find(|p| p.filter == filter && p.wrap == wrap && p.aniso == aniso)
        .map(|p| p.name)
}

/// Хинт сэмплера текстурного параметра (по образцу filter/repeat-hints
/// у uniform-текстур Godot): (filter, wrap, aniso) прямо в декларации
/// параметра .gsg. Структурное поле — меняет WGSL-сэмплер нод ParamTexture
/// → пересборка варианта (как clamp-флаг ноды). В uniform-страницу и
/// оверрайды не попадает. Комбинация обязана быть в [`SG_PRESETS`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub struct SgSamplerHint {
    #[serde(default)]
    pub filter: SgSmpFilter,
    #[serde(default)]
    pub wrap: SgSmpWrap,
    #[serde(default)]
    pub aniso: SgSmpAniso,
}

impl SgSamplerHint {
    /// Имя пресета WGSL; комбинации нет в таблице — None (валидация
    /// кодогена со списком валидных).
    pub fn preset_name(self) -> Option<&'static str> {
        sg_preset_name(self.filter, self.wrap, self.aniso)
    }
}

/// Режим наложения ноды [`SgNodeKind::BlendColor`] (семейство «цвет»
/// Unity SG, SG44): формула применяется к RGB, альфа выхода = альфа base.
/// Структурное поле — ноды сериализуются в structure_key целиком, смена
/// режима пересобирает вариант.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub enum SgColorBlendMode {
    #[default]
    Multiply,
    Screen,
    Overlay,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Lighten,
    Darken,
    Add,
    Subtract,
    Divide,
}

impl SgColorBlendMode {
    pub const ALL: &[Self] = &[
        Self::Multiply,
        Self::Screen,
        Self::Overlay,
        Self::HardLight,
        Self::SoftLight,
        Self::Difference,
        Self::Exclusion,
        Self::Lighten,
        Self::Darken,
        Self::Add,
        Self::Subtract,
        Self::Divide,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Multiply => "Умножение",
            Self::Screen => "Экран",
            Self::Overlay => "Оверлей",
            Self::HardLight => "Жёсткий свет",
            Self::SoftLight => "Мягкий свет",
            Self::Difference => "Разница",
            Self::Exclusion => "Исключение",
            Self::Lighten => "Светлее",
            Self::Darken => "Темнее",
            Self::Add => "Сложение",
            Self::Subtract => "Вычитание",
            Self::Divide => "Деление",
        }
    }
}

/// Первый биндинг пресетов в bgl_geometry_sg: пресет i занимает
/// g1b(BASE + i). Единый источник для кодогена (декларации) и bgl_specs
/// (раскладка) — рассинхрон даст молчаливый фолбэк валидации.
pub const SG_PRESET_BINDING_BASE: u32 = 11;

// ─── Модель узлов ────────────────────────────────────────────────────────

/// Класс графа. SG1 реализует только Surface; Glass/Post — SG3/SG4.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgKind {
    /// Поверхность непрозрачного материала: подмена блока fs_gbuffer.
    #[default]
    Surface,
    /// Проход многопроходного материала (`.gmat` pass-list): mesh-дро с
    /// произвольным набором color targets, depth/stencil и чтением целей.
    /// Шаблон `shaders/material_pass.wgsl`; выход — `MaterialPassOutput`.
    MaterialPass,
    /// Forward-пасс стекла (этап SG3, резерв).
    Glass,
    /// Пост-эффект на весь экран (этап SG4, резерв).
    Post,
    /// Небо из графа: каждый кадр оценивается в equirect-текстуру
    /// (вход — направление луча, нода SkyDir; выход — радианс, SkyOutput),
    /// которую sky-пасс сэмплирует как обычный HDRI.
    Sky,
    /// Эпилог частицы в fs_particles/fs_particles_distortion: color/alpha,
    /// тангенсная normal, lighting, distortion и coverage; flipbook/flow/
    /// normal/soft-depth остаются в shaders/particles.wgsl (particle_shade).
    Particle,
    /// Compute-пасс на весь экран (SG15): стек сцены, пинг-понг chain.
    Compute,
    /// Объёмный материал: density/scattering внутри локального объёма.
    Volume,
    /// Deferred projected decal material evaluated per receiving pixel.
    Decal,
    /// Граф-функция (SG19, ассет .gsf): сам пайплайна не имеет — его тело
    /// кодоген эмитит как `fn sg_fn_*` в consumers' исходник (нода
    /// FunctionCall surface-графа). Выход — нода FunctionOutput.
    Function,
    /// Свободный граф (SG20a): разобран из произвольного рукописного .wgsl,
    /// не привязан к шаблонам surface/glass/post/compute. Ресурсы —
    /// собственная таблица [`ShaderGraph::resources`] (@group/@binding из
    /// исходника), вход/выход — entry-функция. До SG21 пайплайна не имеет
    /// (как Function); кодоген — [`crate::shader_graph_universal::free_source`].
    Free,
}

/// Операция атомика [`SgNodeKind::Atomic`] (П.3c): Load/Add/Exchange дают
/// значение (старое), Store — только запись.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AtomicOp {
    Load,
    Add,
    Store,
    Exchange,
}

/// Объект текстуры (волна «Texture2D-пины»): движковые материал-текстуры —
/// пресет-биндинги; выбор = идентификатор + класс-гейт (оба material_* —
/// surface-хосты).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgTextureObj {
    /// `material_tex` — цветовой (sRGB) массив материала.
    #[default]
    MaterialColor,
    /// `material_data_tex` — линейный data-массив (нормал-карты и пр.).
    MaterialData,
}

/// Операция свёртки узла [`SgNodeKind::RepeatCore`] (SG12; Set — SG25).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgFold {
    /// acc = acc + body — накопление света/цвета (типовой кейс).
    #[default]
    Add,
    /// acc = min(acc, body).
    Min,
    /// acc = max(acc, body).
    Max,
    /// acc = body (SG25): замена без чтения аккумулятора. С feedback-пином
    /// prev даёт полную shift-регистровую семантику (тело читает значение
    /// прошлой итерации через prev, пишет новое в body).
    Set,
}

impl SgFold {
    /// Все операции в порядке палитры.
    pub const ALL: &[SgFold] = &[SgFold::Add, SgFold::Min, SgFold::Max, SgFold::Set];

    /// WGSL-выражение свёртки с подставленными аккумулятором и телом.
    pub(crate) fn expr(self, acc: &str, body: &str) -> String {
        match self {
            SgFold::Add => format!("({acc} + {body})"),
            SgFold::Min => format!("min({acc}, {body})"),
            SgFold::Max => format!("max({acc}, {body})"),
            SgFold::Set => body.to_string(),
        }
    }

    /// Подпись для редактора нод (панель).
    pub fn label(self) -> &'static str {
        match self {
            SgFold::Add => "сумма",
            SgFold::Min => "минимум",
            SgFold::Max => "максимум",
            SgFold::Set => "замена",
        }
    }
}

/// Операция сравнения узла [`SgNodeKind::Compare`] (SG13b).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgCmp {
    #[default]
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
}

impl SgCmp {
    /// Все операции в порядке палитры.
    pub const ALL: &[SgCmp] = &[
        SgCmp::Less,
        SgCmp::LessEqual,
        SgCmp::Greater,
        SgCmp::GreaterEqual,
        SgCmp::Equal,
        SgCmp::NotEqual,
    ];

    /// WGSL-оператор (universal-кодоген тоже — SG20a).
    pub(crate) fn op(self) -> &'static str {
        match self {
            SgCmp::Less => "<",
            SgCmp::LessEqual => "<=",
            SgCmp::Greater => ">",
            SgCmp::GreaterEqual => ">=",
            SgCmp::Equal => "==",
            SgCmp::NotEqual => "!=",
        }
    }

    /// Подпись для редактора нод (панель).
    pub fn op_label(self) -> &'static str {
        match self {
            SgCmp::Less => "<",
            SgCmp::LessEqual => "<=",
            SgCmp::Greater => ">",
            SgCmp::GreaterEqual => ">=",
            SgCmp::Equal => "=",
            SgCmp::NotEqual => "≠",
        }
    }
}

// ─── Параметры графа (SG8) ───────────────────────────────────────────────

/// Максимум параметров на граф: страница uniform-буфера — первые
/// MAX_SG_PARAMS строк, параметр занимает одну строку (позиция — в
/// отсортированной по имени таблице).
pub const MAX_SG_PARAMS: usize = 128;
/// Лимит узлов-констант в uniform-странице (SG17a): строки сразу после
/// трансформов текстур. Константы сверх лимита инлайнятся литералами (как до SG17a)
/// и остаются структурными.
pub const MAX_SG_CONSTS: usize = 16;

/// Предел глубины цепочки вызовов функций (волна 5.3): планировщик
/// кодогена и ключи структуры обходят тела рекурсивно — глубже лимита
/// честная ошибка, а не зависание/раздувание.
pub const MAX_FN_CALL_DEPTH: usize = 8;
/// Базовая строка трансформов UV текстурных параметров: на каждый параметр-
/// текстуру — строка (позиция = слоту параметра): tiling в .xy, offset в .zw
/// (аналог Tiling/Offset материала Unity). Нейтральные значения ([1,1]/[0,0])
/// не меняют UV — старые материалы рендерятся как раньше.
pub const SG_TEX_TRANSFORM_BASE: usize = MAX_SG_PARAMS;
/// Трансформов столько же, сколько текстурных параметров может быть на граф.
pub const MAX_SG_TEX_TRANSFORMS: usize = MAX_SG_PARAMS;
/// Базовая строка констант (SG17a) — после параметров и трансформов.
pub const SG_CONST_BASE: usize = MAX_SG_PARAMS + MAX_SG_TEX_TRANSFORMS;
/// Лимит ключей ноды «Градиент» (SG26d): 4 сегмента — expression-only
/// развёртка кусочного lerp через вложенные select.
pub const MAX_GRADIENT_KEYS: usize = 4;
/// Всего строк страницы: параметры + трансформы текстур + константы.
pub const SG_PAGE_ROWS: usize = MAX_SG_PARAMS + MAX_SG_TEX_TRANSFORMS + MAX_SG_CONSTS;
/// Number of f32 per dynamic-uniform page, shared by every graph host.
pub const SG_PARAMS_PAGE_FLOATS: usize = SG_PAGE_ROWS * 4;
// WebGPU guarantees at least 16 KiB per uniform binding and 256-byte offset alignment.
const _: () = assert!(SG_PAGE_ROWS * 16 <= 16 * 1024 && (SG_PAGE_ROWS * 16) % 256 == 0);

/// Тип параметра — выводится из значения ([`SgParamValue::ty`]).
/// Serialize/Deserialize (SG22e): тип хранится в узле NamedConst (тип
/// константы может смениться независимо от узлов-чтений).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgParamType {
    Scalar,
    /// Целый (SG22a): в шейдер едет как f32 (страница хранит его в .x);
    /// «целость» — редакторская (шаг 1 в UI, целый бейдж).
    Int,
    /// u32 (SG22i): литерал с суффиксом `u`; у константы отрицательное
    /// значение клампится к 0 (отрицательных u32-литералов нет).
    #[serde(rename = "u32")]
    U32,
    /// f16 (SG22i): литерал с суффиксом `h`; модуль получает `enable f16;`.
    /// Хранится как f32 (значение страницы то же, отличаются литералы).
    #[serde(rename = "f16")]
    F16,
    /// Флаг (SG22a): нода-чтение даёт bool (`.x > 0.5`).
    Bool,
    Vec2,
    Vec3,
    Color,
    /// Векторы целых/половинных/булевых баз (SG22i): значение хранит
    /// компоненты f32, база задаёт формат литерала. Читаются в граф
    /// приведением к float-вектору (`vecNf(имя)`) — портов i/u/h нет.
    #[serde(rename = "ivec2")]
    IVec2,
    #[serde(rename = "ivec3")]
    IVec3,
    #[serde(rename = "ivec4")]
    IVec4,
    #[serde(rename = "uvec2")]
    UVec2,
    #[serde(rename = "uvec3")]
    UVec3,
    #[serde(rename = "uvec4")]
    UVec4,
    #[serde(rename = "hvec2")]
    HVec2,
    #[serde(rename = "hvec3")]
    HVec3,
    #[serde(rename = "hvec4")]
    HVec4,
    #[serde(rename = "bvec2")]
    BVec2,
    #[serde(rename = "bvec3")]
    BVec3,
    #[serde(rename = "bvec4")]
    BVec4,
    Texture,
}

impl fmt::Display for SgParamType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SgParamType::Scalar => "число",
            SgParamType::Int => "целое",
            SgParamType::Bool => "флаг",
            SgParamType::Vec2 => "vec2",
            SgParamType::Vec3 => "vec3",
            SgParamType::Color => "цвет",
            SgParamType::Texture => "текстура",
            // Новые базы (SG22i) — WGSL-имена (в меню констант они и есть
            // тип из спецификации).
            SgParamType::U32 => "u32",
            SgParamType::F16 => "f16",
            SgParamType::IVec2 => "vec2i",
            SgParamType::IVec3 => "vec3i",
            SgParamType::IVec4 => "vec4i",
            SgParamType::UVec2 => "vec2u",
            SgParamType::UVec3 => "vec3u",
            SgParamType::UVec4 => "vec4u",
            SgParamType::HVec2 => "vec2h",
            SgParamType::HVec3 => "vec3h",
            SgParamType::HVec4 => "vec4h",
            SgParamType::BVec2 => "vec2<bool>",
            SgParamType::BVec3 => "vec3<bool>",
            SgParamType::BVec4 => "vec4<bool>",
        })
    }
}

impl SgParamType {
    /// WGSL-имя типа (спецификация, §8 Types).
    pub fn wgsl_ty(self) -> &'static str {
        match self {
            SgParamType::Scalar => "f32",
            SgParamType::Int => "i32",
            SgParamType::U32 => "u32",
            SgParamType::F16 => "f16",
            SgParamType::Bool => "bool",
            SgParamType::Vec2 => "vec2f",
            SgParamType::Vec3 => "vec3f",
            SgParamType::Color => "vec4f",
            SgParamType::IVec2 => "vec2i",
            SgParamType::IVec3 => "vec3i",
            SgParamType::IVec4 => "vec4i",
            SgParamType::UVec2 => "vec2u",
            SgParamType::UVec3 => "vec3u",
            SgParamType::UVec4 => "vec4u",
            SgParamType::HVec2 => "vec2h",
            SgParamType::HVec3 => "vec3h",
            SgParamType::HVec4 => "vec4h",
            SgParamType::BVec2 => "vec2<bool>",
            SgParamType::BVec3 => "vec3<bool>",
            SgParamType::BVec4 => "vec4<bool>",
            // Не разрешён (allowed); строка нужна только для ошибок.
            SgParamType::Texture => "f32",
        }
    }

    /// Ширина типа в компонентах (Color — vec4, Texture — 1 условно).
    pub fn width(self) -> usize {
        match self {
            SgParamType::Scalar
            | SgParamType::Int
            | SgParamType::U32
            | SgParamType::F16
            | SgParamType::Bool
            | SgParamType::Texture => 1,
            SgParamType::Vec2
            | SgParamType::IVec2
            | SgParamType::UVec2
            | SgParamType::HVec2
            | SgParamType::BVec2 => 2,
            SgParamType::Vec3
            | SgParamType::IVec3
            | SgParamType::UVec3
            | SgParamType::HVec3
            | SgParamType::BVec3 => 3,
            SgParamType::Color
            | SgParamType::IVec4
            | SgParamType::UVec4
            | SgParamType::HVec4
            | SgParamType::BVec4 => 4,
        }
    }
}

/// Целое значение параметра (SG22a). В YAML целые литералы (`default: 1`)
/// неотличимы от старых float-дефолтов Scalar, поэтому Int сериализуется
/// явно тегированной формой `{ int: 5 }` — старые файлы грузятся как и
/// раньше (число → Scalar), новые целые ездят через save/load без смены типа.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SgInt(pub i32);

impl Serialize for SgInt {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Tagged<'a> {
            int: &'a i32,
        }
        Tagged { int: &self.0 }.serialize(s)
    }
}

impl<'de> Deserialize<'de> for SgInt {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Tagged {
            int: i32,
        }
        Ok(SgInt(Tagged::deserialize(d)?.int))
    }
}

/// Текстурное значение параметра: путь в библиотеке + трансформ UV
/// (Tiling/Offset материала Unity). В YAML — map `{path, tiling, offset}`;
/// голая строка читается как `path` со стандартным трансформом (старые
/// .gsg/.gsm/.gmat). Десериализация ручная: в untagged-enum SgParamValue
/// Texture стоит ДО Int и обязан отвергать map без `path` (иначе перехватил
/// бы `{int: N}`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SgTexture {
    /// Ключ в библиотеке текстур (путь от корня ассетов или `procedural:`).
    /// Пустая строка — «белый» слой 0.
    pub path: String,
    /// Множитель UV (1,1 — без изменений).
    #[serde(default = "default_tiling", skip_serializing_if = "is_default_tiling")]
    pub tiling: [f32; 2],
    /// Сдвиг UV (0,0 — без изменений).
    #[serde(default, skip_serializing_if = "is_zero_offset")]
    pub offset: [f32; 2],
}

impl Default for SgTexture {
    fn default() -> Self {
        SgTexture {
            path: String::new(),
            tiling: [1.0, 1.0],
            offset: [0.0, 0.0],
        }
    }
}

pub fn default_tiling() -> [f32; 2] {
    [1.0, 1.0]
}

pub fn is_default_tiling(t: &[f32; 2]) -> bool {
    *t == [1.0, 1.0]
}

pub fn is_zero_offset(o: &[f32; 2]) -> bool {
    *o == [0.0, 0.0]
}

impl<'de> Deserialize<'de> for SgTexture {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = SgTexture;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("строка пути текстуры или map {path, tiling, offset}")
            }
            fn visit_str<E: serde::de::Error>(self, s: &str) -> Result<SgTexture, E> {
                Ok(SgTexture {
                    path: s.to_string(),
                    ..Default::default()
                })
            }
            fn visit_string<E: serde::de::Error>(self, s: String) -> Result<SgTexture, E> {
                Ok(SgTexture {
                    path: s,
                    ..Default::default()
                })
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<SgTexture, A::Error> {
                let mut path: Option<String> = None;
                let mut tiling = default_tiling();
                let mut offset = [0.0; 2];
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "path" => path = Some(map.next_value()?),
                        "tiling" => tiling = map.next_value()?,
                        "offset" => offset = map.next_value()?,
                        other => {
                            return Err(serde::de::Error::unknown_field(
                                other,
                                &["path", "tiling", "offset"],
                            ));
                        }
                    }
                }
                let path = path.ok_or_else(|| serde::de::Error::missing_field("path"))?;
                Ok(SgTexture {
                    path,
                    tiling,
                    offset,
                })
            }
        }
        d.deserialize_any(V)
    }
}

/// Значение параметра: дефолт в .gsg или оверрайд в материале (SG9).
/// Untagged-сериализация: число — скаляр, массивы 2/3/4 — vec2/vec3/цвет
/// RGBA, строка/map — текстура (путь/трансформ), `{int: N}` — целое,
/// true/false — флаг. Порядок вариантов важен: Scalar первым (целые литералы
/// старых файлов остаются скалярами), Texture до Int (SgTexture отвергает
/// map без `path`), Int/Bool последними (ловят только свои формы).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SgParamValue {
    Scalar(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Color([f32; 4]),
    Texture(SgTexture),
    Int(SgInt),
    Bool(bool),
}

impl SgParamValue {
    pub fn ty(&self) -> SgParamType {
        match self {
            SgParamValue::Scalar(_) => SgParamType::Scalar,
            SgParamValue::Int(_) => SgParamType::Int,
            SgParamValue::Bool(_) => SgParamType::Bool,
            SgParamValue::Vec2(_) => SgParamType::Vec2,
            SgParamValue::Vec3(_) => SgParamType::Vec3,
            SgParamValue::Color(_) => SgParamType::Color,
            SgParamValue::Texture(_) => SgParamType::Texture,
        }
    }

    /// Нулевое значение того же типа — для [`ShaderGraph::structure_key`]:
    /// значения не структурны, их смена не перекомпилирует вариант.
    pub fn zeroed(&self) -> Self {
        match self {
            SgParamValue::Scalar(_) => SgParamValue::Scalar(0.0),
            SgParamValue::Int(_) => SgParamValue::Int(SgInt(0)),
            SgParamValue::Bool(_) => SgParamValue::Bool(false),
            SgParamValue::Vec2(_) => SgParamValue::Vec2([0.0; 2]),
            SgParamValue::Vec3(_) => SgParamValue::Vec3([0.0; 3]),
            SgParamValue::Color(_) => SgParamValue::Color([0.0; 4]),
            SgParamValue::Texture(_) => SgParamValue::Texture(SgTexture::default()),
        }
    }

    /// Дефолтное значение типа — для создания/конвертации параметра в
    /// панели (SG22b).
    pub fn default_of(ty: SgParamType) -> Self {
        match ty {
            SgParamType::Scalar => SgParamValue::Scalar(0.5),
            SgParamType::Int => SgParamValue::Int(SgInt(0)),
            SgParamType::Bool => SgParamValue::Bool(false),
            SgParamType::Vec2 => SgParamValue::Vec2([0.0, 0.0]),
            SgParamType::Vec3 => SgParamValue::Vec3([0.0, 0.0, 0.0]),
            SgParamType::Color => SgParamValue::Color([1.0, 1.0, 1.0, 1.0]),
            SgParamType::Texture => SgParamValue::Texture(SgTexture::default()),
            // Новые базы (SG22i) переиспользуют формы значений: база живёт
            // в SgConst::ty, значение хранит компоненты.
            SgParamType::U32 => SgParamValue::Int(SgInt(0)),
            SgParamType::F16 => SgParamValue::Scalar(0.5),
            SgParamType::IVec2 | SgParamType::UVec2 | SgParamType::HVec2 | SgParamType::BVec2 => {
                SgParamValue::Vec2([0.0, 0.0])
            }
            SgParamType::IVec3 | SgParamType::UVec3 | SgParamType::HVec3 | SgParamType::BVec3 => {
                SgParamValue::Vec3([0.0, 0.0, 0.0])
            }
            SgParamType::IVec4 | SgParamType::UVec4 | SgParamType::HVec4 | SgParamType::BVec4 => {
                SgParamValue::Color([0.0, 0.0, 0.0, 0.0])
            }
        }
    }
}

/// Параметр графа: имя + значение по умолчанию. Тип — из значения.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SgParam {
    pub name: String,
    pub default: SgParamValue,
    /// Статический параметр (SG11b, UE StaticSwitch / Unigine states):
    /// значение — ЧАСТЬ СТРУКТУРЫ ВАРИАНТА (смена = перекомпиляция, мёртвая
    /// ветка StaticSwitch не эмитится); в uniform-страницу не попадает.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_static: bool,
    /// Показывать параметр в редакторах оверрайдов материала (.gsm/.gmat/
    /// инспектор/пост-настройки). false — «внутренний»: значение всегда
    /// дефолт графа, в инстансы не пробрасывается (аналог Exposed в Unity
    /// SG). Редакторское — на кодоген и structure_key не влияет.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub exposed: bool,
    /// Варианты выбора для Int-параметра (SG27c, enum-dropdown как в
    /// Unity): редакторы значения рисуют выпадающий список, значение —
    /// индекс варианта. Редакторское — на структуру не влияет (структуру
    /// многовариантного переключателя несёт нода EnumSwitch, см. SG27d).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// Диапазон слайдера (SG22a, Unity Mode: Slider) для Scalar/Int:
    /// [min, max]; None — свободный ввод. Чисто редакторское — на кодоген
    /// и structure_key не влияет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
    /// Описание параметра (подсказка в редакторах, по образцу doc-коммента
    /// uniform'а Godot). Чисто редакторское — на кодоген и structure_key
    /// не влияет (обнуляется как range).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desc: Option<String>,
    /// Хинт сэмплера для Texture-параметра: пресет фильтрации/адресации в
    /// декларации, как filter/repeat-hints у текстур Godot. Структурное —
    /// меняет WGSL-сэмплер нод ParamTexture (приоритет: ребро SamplerState
    /// > хинт > clamp-флаг ноды). Комбинация обязана быть в SG_PRESETS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sampler: Option<SgSamplerHint>,
    /// Массив (42f): параметр занимает `count` строк страницы подряд
    /// (2..=8, только для Scalar-дефолта), читается нодой
    /// [`SgNodeKind::ParamArray`] с динамическим индексом. Структурное —
    /// меняет раскладку страницы (вариант). Статическим быть не может
    /// (валидация кодогена).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u8>,
    /// Дефолты элементов массива (len == count при канонизации; недостающие
    /// дополняются нулями, лишние усекаются). НЕ структурное — значения
    /// едут страницей (обнуляются в structure_key как дефолты).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub array_defaults: Vec<f32>,
}

/// Дефолт «параметр виден в материалах» (serde-default для exposed).
pub fn default_true() -> bool {
    true
}

/// Пропуск exposed в YAML, пока true (каноничность старых .gsg).
pub fn is_true(b: &bool) -> bool {
    *b
}

/// Константа графа (SG22e): именованная compile-time константа, запечённая
/// в WGSL шапкой модуля (`const ИМЯ: ty = литерал;`). В отличие от
/// параметра в uniform-странице не ездит — значение ЧАСТЬ СТРУКТУРЫ
/// (смена = перекомпиляция варианта). Читается узлом
/// [`SgNodeKind::NamedConst`]; в свободном графе та же константа приходит
/// из импорта исходника.
#[derive(Clone, Debug, PartialEq)]
pub struct SgConst {
    pub name: String,
    /// Значение-литерал: компоненты (форму задаёт [`Self::ty`]). Разрешены
    /// Scalar/Int/Bool/Vec2/Vec3/Color; Texture запрещён (ресурс, не литерал).
    pub value: SgParamValue,
    /// WGSL-тип константы (SG22i): у старых баз совпадает с `value.ty()`;
    /// новые (u32/f16/векторы i/u/h/bool) хранят в значении только
    /// компоненты. В structure_key входит автоматически (шапка WGSL
    /// структурна). При десериализации старых файлов восстанавливается
    /// из значения.
    pub ty: SgParamType,
}

// `ty` дублирует value.ty() у старых баз: сериализуется ТОЛЬКО когда
// отличается — каноническая форма .gsg старых графов не меняется (страж
// repo_demo_gsg_is_canonical). Читается всегда с фолбэком на значение.
impl Serialize for SgConst {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Raw<'a> {
            name: &'a String,
            value: &'a SgParamValue,
            #[serde(skip_serializing_if = "Option::is_none")]
            ty: Option<SgParamType>,
        }
        let ty = (self.ty != self.value.ty()).then_some(self.ty);
        Raw {
            name: &self.name,
            value: &self.value,
            ty,
        }
        .serialize(s)
    }
}

// `ty` выводится из значения (старые файлы поля не имеют) — derive не даёт
// такого фолбэка, поэтому десериализация ручная.
impl<'de> Deserialize<'de> for SgConst {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Raw {
            name: String,
            value: SgParamValue,
            #[serde(default)]
            ty: Option<SgParamType>,
        }
        let raw = Raw::deserialize(d)?;
        let ty = raw.ty.unwrap_or_else(|| raw.value.ty());
        Ok(Self {
            name: raw.name,
            value: raw.value,
            ty,
        })
    }
}

impl SgConst {
    /// Типы, доступные в меню добавления константы (SG22e/SG22i): все
    /// константно-выразимые типы WGSL — 5 баз × (скаляр, vec2, vec3, vec4).
    /// Текстуры/сэмплеры/atomic/ptr/runtime-массивы константой быть не
    /// могут (нет инициализатора-литерала); матрицы/массивы/структуры —
    /// вне модели значений (нет редактора и порта-потребителя).
    pub const TYPES: [SgParamType; 20] = [
        SgParamType::Scalar,
        SgParamType::Int,
        SgParamType::U32,
        SgParamType::F16,
        SgParamType::Bool,
        SgParamType::Vec2,
        SgParamType::Vec3,
        SgParamType::Color,
        SgParamType::IVec2,
        SgParamType::IVec3,
        SgParamType::IVec4,
        SgParamType::UVec2,
        SgParamType::UVec3,
        SgParamType::UVec4,
        SgParamType::HVec2,
        SgParamType::HVec3,
        SgParamType::HVec4,
        SgParamType::BVec2,
        SgParamType::BVec3,
        SgParamType::BVec4,
    ];

    pub fn allowed(value: &SgParamValue) -> bool {
        !matches!(value, SgParamValue::Texture(_))
    }

    /// Компоненты литерала по форме типа (недостающие — нули).
    fn comps(&self) -> [f32; 4] {
        let mut out = [0.0; 4];
        match &self.value {
            SgParamValue::Scalar(v) => out[0] = *v,
            SgParamValue::Int(v) => out[0] = v.0 as f32,
            SgParamValue::Bool(b) => out[0] = *b as u8 as f32,
            SgParamValue::Vec2(c) => out[..2].copy_from_slice(c),
            SgParamValue::Vec3(c) => out[..3].copy_from_slice(c),
            SgParamValue::Color(c) => out.copy_from_slice(c),
            // Не разрешён (allowed); нужен только для сообщений об ошибках.
            SgParamValue::Texture(_) => {}
        }
        out
    }

    /// WGSL-имя типа константы (спецификация, §8 Types).
    pub fn wgsl_ty(&self) -> &'static str {
        self.ty.wgsl_ty()
    }

    /// WGSL-литерал константы: база типа задаёт суффикс компонента.
    pub fn wgsl_expr(&self) -> String {
        let c = self.comps();
        if self.ty.width() == 1 {
            return fmt_comp(self.ty, c[0]);
        }
        let args: Vec<String> = c[..self.ty.width()]
            .iter()
            .map(|v| fmt_comp(self.ty, *v))
            .collect();
        format!("{}({})", self.wgsl_ty(), args.join(", "))
    }

    /// Строка WGSL-объявления: `const ИМЯ: ty = литерал;`
    pub fn wgsl_decl(&self) -> String {
        format!(
            "const {}: {} = {};",
            self.name,
            self.wgsl_ty(),
            self.wgsl_expr()
        )
    }
}

/// Формат компонента литерала по базе типа (значения хранятся f32):
/// i32 — целый, u32 — с суффиксом `u` (отрицательное клампится к 0 —
/// отрицательных u32-литералов в WGSL нет), f16 — с суффиксом `h`,
/// bool — true/false, прочее — float.
fn fmt_comp(ty: SgParamType, v: f32) -> String {
    match ty {
        SgParamType::Int | SgParamType::IVec2 | SgParamType::IVec3 | SgParamType::IVec4 => {
            format!("{}", v.round() as i64)
        }
        SgParamType::U32 | SgParamType::UVec2 | SgParamType::UVec3 | SgParamType::UVec4 => {
            format!("{}u", (v.round() as i64).max(0))
        }
        SgParamType::F16 | SgParamType::HVec2 | SgParamType::HVec3 | SgParamType::HVec4 => {
            format!("{}h", fmt_f32(v))
        }
        SgParamType::Bool | SgParamType::BVec2 | SgParamType::BVec3 | SgParamType::BVec4 => {
            (v != 0.0).to_string()
        }
        _ => fmt_f32(v),
    }
}

// ─── Функции (SG19): пины и значения портов ──────────────────────────────

/// Пин функции (SG19): имя + WGSL-тип («f32», «vec3f», «i32», «bool»…).
/// Хранится в нодах FunctionInput/FunctionOutput (.gsf) и в снапшоте пинов
/// FunctionCall — кодоген доверяет факту из .gsf, снапшот нужен только
/// для пинов/рёбер/дефолтов точки вызова.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SgFnPin {
    pub name: String,
    /// WGSL-имя типа.
    pub ty: String,
    /// Дефолт (WGSL-выражение) для входа вызова без ребра; у выходных
    /// пинов пуст.
    #[serde(default)]
    pub default: String,
}

impl SgFnPin {
    /// Проекция WGSL-типа на порт-тип редактора: int-семейство показывается
    /// скаляром (точность int-типов проверяет только naga на компиляции).
    pub fn sg_type(&self) -> SgType {
        sg_type_of_wgsl(&self.ty)
    }
}

// ─── Кастомные параметры (42a): layout кадра и слова буфера ──────────────

/// Тип слова кастомного параметра (42a): f32/i32/u32 — 4 байта в блоке
/// буфера поверхностей; зеркало `world::ParamKind` (app не виден render'у).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SgCustomKind {
    F32,
    I32,
    U32,
}

/// Кастомный параметр кадра (42a): имя + тип. Порядок = порядок слов блока
/// после built-in vec4; единый источник смещений для кодогена нод
/// «Параметры поверхности/материала» и записи буферов в stage.
#[derive(Clone, Debug, PartialEq)]
pub struct SgCustomParam {
    pub name: String,
    pub kind: SgCustomKind,
}

/// Наборы кастомных параметров кадра (42a/42b): поверхностный (у каждой
/// поверхности свои значения), материальный (общие для материала) и
/// глобальный (42e, проект целиком — слова Frame uniform, видны всем
/// классам графов).
/// Пустой набор — соответствующая нода даёт ошибку варианта (имя не
/// резолвится).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SgCustomParams {
    pub surface: Vec<SgCustomParam>,
    pub material: Vec<SgCustomParam>,
    pub global: Vec<SgCustomParam>,
}

impl SgCustomParams {
    /// Набор layout'а: поверхностный или материальный.
    pub(crate) fn set_of(&self, surface: bool) -> &[SgCustomParam] {
        if surface {
            &self.surface
        } else {
            &self.material
        }
    }

    /// Слово глобального набора (42e) по имени: i — позиция в layout'е
    /// (одно слово на параметр), значение едёт компонентой
    /// `frame.globals[i/4]`. Нет имени — None (ошибку варианта даёт
    /// кодоген).
    pub fn global_word_of(&self, name: &str) -> Option<(u32, SgCustomKind)> {
        self.global
            .iter()
            .position(|p| p.name == name)
            .map(|i| (i as u32, self.global[i].kind))
    }

    /// Слово параметра в блоке по имени: built-in vec4 (слова 0..4), далее
    /// по одному слову на параметр набора. Нет имени — None (ошибку
    /// варианта даёт кодоген).
    pub fn word_of(&self, name: &str, surface: bool) -> Option<(u32, SgCustomKind)> {
        let set = self.set_of(surface);
        set.iter()
            .position(|p| p.name == name)
            .map(|i| (4 + i as u32, set[i].kind))
    }

    /// Блок на инстанс в строках vec4<u32>: built-in vec4 + параметры,
    /// хвост — паддинг до кратности 16 байт.
    pub fn block_rows_of(&self, surface: bool) -> u32 {
        (4 + self.set_of(surface).len() as u32).div_ceil(4)
    }

    /// Размер блока в байтах (кратен 16).
    pub fn block_bytes_of(&self, surface: bool) -> u64 {
        self.block_rows_of(surface) as u64 * 16
    }

    /// Упаковка значения в слово блока (зеркало биткастов шейдера):
    /// f32 — биты, i32/u32 — усечение (Rust-каст сатурацией).
    pub fn pack_custom_value(kind: SgCustomKind, value: f32) -> u32 {
        match kind {
            SgCustomKind::F32 => value.to_bits(),
            SgCustomKind::I32 => (value as i32) as u32,
            SgCustomKind::U32 => value as u32,
        }
    }

    /// Хэш layout'а (FNV-1a): подмешивается в хэш варианта — смена layout
    /// перекомпилирует варианты, не трогая ключ их регистрации
    /// (uid + стат-хэш), чтобы поиск варианта инстансом сходился.
    pub fn layout_hash(&self) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        for set in [&self.surface, &self.material, &self.global] {
            h = h.wrapping_mul(0x100000001b3) ^ set.len() as u64;
            for p in set {
                for b in p.name.bytes() {
                    h ^= b as u64;
                    h = h.wrapping_mul(0x100000001b3);
                }
                h ^= match p.kind {
                    SgCustomKind::F32 => 0,
                    SgCustomKind::I32 => 1,
                    SgCustomKind::U32 => 2,
                };
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        h
    }
}

// ─── Ресурсы свободного графа (SG20a) ────────────────────────────────────

/// Класс ресурса свободного графа: определяет форму декларации в WGSL и
/// (SG21a) запись BindGroupLayout.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgResourceClass {
    /// var<uniform>.
    Uniform,
    /// var<storage, read>.
    StorageRead,
    /// var<storage, read_write>.
    StorageRw,
    /// var tex: texture_…<…>.
    SampledTexture,
    /// var tex: texture_depth_2d.
    DepthTexture,
    /// var tex: texture_storage_2d<f…, write> (SG21d): запись из compute.
    StorageTexture,
    /// var s: sampler.
    Sampler,
    /// var s: sampler_comparison.
    ComparisonSampler,
}

/// Декларация `@group/@binding` свободного графа, снятая с исходника при
/// импорте. Тип хранится дословной WGSL-строкой («array<PointLight, 32>»,
/// «texture_2d<f32>») — структуры приходят из `#import`, своих определений
/// свободный граф не несёт.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SgResource {
    pub name: String,
    pub class: SgResourceClass,
    /// Полный WGSL-тип (для буферов — целиком, с массивом).
    pub ty: String,
    pub group: u32,
    pub binding: u32,
    /// Минимальный размер биндинга буфера в байтах (SG21a), снимается с IR
    /// при импорте; runtime-sized массив — размер элемента. У текстур и
    /// сэмплеров 0 (BGL размер не требует).
    #[serde(default)]
    pub min_size: u64,
    /// Значения граф-собственного буфера (SG21d), f32-плоским массивом
    /// (инспектор редактирует; пусто — нули). У движковых ресурсов пусто.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub values: Vec<f32>,
    /// Назначение пользовательской текстуры (SG24e): имя в библиотеке
    /// текстур мира. Пусто — белая 1×1 заглушка пасса. Пользовательские
    /// текстуры/сэмплеры (SG24e) запускают граф без реестра движка;
    /// по назначению пасс подменяет заглушку отдельной texture_2d.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub texture: String,
    /// Ресурс пришёл из `#import`-модуля: лежит в таблице, чтобы BGL и
    /// бинд-группа покрывали всё, что декларирует скомпилированный шейдер,
    /// но декларацию free_source НЕ эмитит (её приносит сам импорт).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub imported: bool,
}

impl SgResource {
    /// Строка декларации в шапке модуля.
    pub fn decl(&self) -> String {
        let Self {
            name,
            class,
            ty,
            group,
            binding,
            ..
        } = self;
        let space = match class {
            SgResourceClass::Uniform => "var<uniform>",
            SgResourceClass::StorageRead => "var<storage, read>",
            SgResourceClass::StorageRw => "var<storage, read_write>",
            SgResourceClass::SampledTexture
            | SgResourceClass::DepthTexture
            | SgResourceClass::StorageTexture
            | SgResourceClass::Sampler
            | SgResourceClass::ComparisonSampler => "var",
        };
        format!("@group({group}) @binding({binding}) {space} {name}: {ty};")
    }
}

/// Порт как значение: статическая таблица ноды либо owned-пин функции
/// (SG19). Везде, где кодогену/редактору нужен список портов, он получает
/// именно его — статические таблицы копируются в значения.
#[derive(Clone, Debug, PartialEq)]
pub struct SgPortVal {
    pub name: String,
    pub ty: SgType,
    pub default: String,
}

impl SgPortVal {
    pub(super) fn from_static(p: &SgPort) -> Self {
        SgPortVal {
            name: p.name.to_string(),
            ty: p.ty,
            default: p.default.to_string(),
        }
    }
}

/// Цвет подложки заметки по умолчанию (SG27a) — янтарный стикер (RGBA).
pub fn default_note_color() -> [u8; 4] {
    [0xE8, 0xC5, 0x4D, 0xFF]
}

/// Режим пробы экрана (SG52): луч преломления (Снелл по поданной нормали,
/// η = 1/ior) или отражения (зеркало).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SgProbeMode {
    #[serde(rename = "refract")]
    Refract,
    #[serde(rename = "reflect")]
    Reflect,
}

/// Способ чтения цели пасса в графе. `Sample` — textureSample через
/// material_sampler (только filterable float); `Load` — textureLoad.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SgPassReadAccess {
    #[default]
    Sample,
    Load,
}

/// Вид ноды. Портовые таблицы — [`SgNodeKind::inputs`]/[`SgNodeKind::outputs`].
/// Clone без Copy: ConstantTexture несёт путь (String). PartialEq —
/// сравнение видов в избранных нодах палитры (EditorSettings.favorite_nodes).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SgNodeKind {
    // ── Входы фрагмента ──
    /// UV меша (in.uv).
    Uv,
    /// Мировая позиция (in.world).
    WorldPos,
    /// Мировая нормаль (in.normal).
    Normal,
    /// Локальная (объектная) позиция во фрагменте (SG46): varying
    /// `in.local` из VsOutGBuffer — `vs_pos` после деформаций, до
    /// model-трансформа. Трипланар в объектных координатах едет с объектом.
    LocalPosition,
    /// Мировой тангент (in.tangent.xyz, SG18a): интерполяция вершинного
    /// тангент; varying — vec4f (w — знак битангента), нода отдаёт xyz;
    /// только surface-графы (у glass/decal входа тангента нет).
    TangentWorld,
    /// Время сцены в секундах (frame.params.x).
    Time,
    /// Цвет частицы из varying (in.color), включая альфу.
    ParticleColor,
    /// Нормализованное время жизни частицы из varying (in.lifetime_t).
    ParticleLifetime,
    /// UV частицы с учётом flipbook-атласа: тот же расчёт, что у встроенного
    /// эпилога (level 0 + полтекселя inset), вход — обычный UV.
    ParticleUv,
    /// Flow-UV частицы: две фазы потока (`uv0`/`uv1`) и вес crossfade
    /// (`blend`). Каждая фаза зажата в текущую ячейку атласа.
    ParticleFlow,
    /// Тангенсная нормаль частицы → мировая через TBN вершинных
    /// tangent/bitangent/normal.
    ParticleWorldNormal,
    /// Базовый альбедо материала (object.albedo.rgb).
    ObjectAlbedo,
    /// Шероховатость материала (object.params.x).
    ObjectRoughness,
    /// Металличность материала (object.params.y).
    ObjectMetalness,
    /// Интенсивность свечения материала (object.params.z).
    ObjectEmissive,

    // ── Входы vertex-стадии (SG18b) ──
    /// Позиция вершины (vs_pos): объектное пространство, после скина,
    /// до model-трансформа и деформации графа.
    VertexPosition,
    /// Нормаль вершины (vs_nrm): объектное пространство, после скина.
    VertexNormal,
    /// Тангент вершины (vs_tan): объектное пространство, после скина.
    VertexTangent,
    /// Цвет вершины (in.color, П4 vertex paint): COLOR_0 glTF, vec4.
    /// В отличие от vs_pos/vs_nrm/vs_tan живёт и в фрагменте — varying
    /// VsOut.color (умножение альбедо, маски, покраска листвы).
    VertexColor,

    // ── Входы Volume host ──
    /// Мировая точка текущего шага raymarch. Только Volume-графы.
    VolumePosition,
    /// Нормализованные локальные координаты bounds [0,1]^3.
    VolumeUVW,

    // ── Текстуры ──
    /// Назначенная объёму 3D-текстура плотности. Только Volume-графы.
    VolumeTexture,
    /// Asset producer: authored path and explicit logical texture role.
    #[serde(rename = "texture-asset-2d")]
    TextureAsset2D {
        path: String,
        #[serde(default)]
        role: SgTextureObj,
    },
    /// Snapshot-only form of a TextureAsset2D, retaining logical (not physical) ID.
    #[serde(rename = "baked-texture-asset-2d")]
    BakedTextureAsset2D {
        layer: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
        role: SgTextureObj,
    },
    TextureArrayAsset {
        path: String,
        #[serde(default)]
        role: SgTextureObj,
    },
    BakedTextureArrayAsset {
        layer: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
        role: SgTextureObj,
    },
    TextureArrayParameter {
        name: String,
    },
    SampleTextureArray {
        #[serde(default)]
        mip: SgMipMode,
    },
    /// Reference the existing dynamic Blackboard texture without sampling it.
    TextureAssetParameter {
        name: String,
        /// Preserves the old ParamTexture sampler and override behavior for
        /// migrated readers only. New Blackboard sources leave this unset.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        legacy_clamp: Option<bool>,
    },
    /// Сэмпл альбедо-слоя материала (object.info.w). Вход uv по умолчанию —
    /// UV меша; выходы rgb (vec3, линейный после sRGB-декода) и alpha.
    /// mip — режим выборки ([`SgMipMode`]), порт «sampler» принимает
    /// SamplerState (без ребра — легаси-сэмплер: material_sampler /
    /// material_sampler_clamp по флагу clamp нод-наследников).
    SampleTexture {
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
        /// Тип выборки (SG46e): Normal — слот нормал-карты материала
        /// (data-массив) + распаковка; space — пространство результата.
        #[serde(default, skip_serializing_if = "is_default_tex")]
        ty: SgTexType,
        #[serde(default, skip_serializing_if = "is_tangent_space")]
        space: SgNormalSpace,
    },
    /// Сэмпл с ЯВНЫМ слоем (SG19): вход «слой» уходит в textureSample
    /// дословно (i32-выражение) — функции .gsf с параметром-слоем
    /// (трипланар и т.п.). Дефолт — слой материала.
    SampleTextureLayer {
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
    },
    /// Слой материала как скаляр (SG19): i32(object.info.w + 0.5) —
    /// аргумент функций, сэмплирующих слой самани.
    MaterialLayer,
    /// Текстура по пути ассета (SG7a): при сборке кадра `World::extract`
    /// переписывает ноду в [`SgNodeKind::BakedTexture`] — слой библиотеки
    /// становится константой WGSL. Ключ — как у материалов
    /// («assets/textures/x.png»); нет в библиотеке — белый слой 0.
    ConstantTexture {
        path: String,
        /// Сэмпл адресом ClampToEdge (SG26e) — выбор сэмплера на кодогене.
        #[serde(default)]
        clamp: bool,
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
        /// Хинт сэмплинга (SG28b): пресет (filter/wrap/aniso) прямо на ноде,
        /// без ноды SamplerState. Структурное (меняет WGSL-сэмплер); приоритет
        /// — ребро SamplerState, затем поле, затем флаг clamp. Комбинация
        /// обязана быть в [`SG_PRESETS`] (валидация кодогена).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampler: Option<SgSamplerHint>,
        /// Тип выборки (SG46e): Normal — путь запекается в DATA-библиотеку,
        /// выборка из material_data_tex + распаковка; space — пространство.
        #[serde(default, skip_serializing_if = "is_default_tex")]
        ty: SgTexType,
        #[serde(default, skip_serializing_if = "is_tangent_space")]
        space: SgNormalSpace,
    },
    /// Запечённая текстура (SG7a, внутренняя): результат запекания
    /// ConstantTexture; в .gsg не пишется, слой — константа в WGSL, поэтому
    /// входит в хэш графа (смена слоя = перекомпиляция варианта).
    BakedTexture {
        layer: u32,
        /// Флаг clamp запечённой ноды (SG26e) — тащится из ConstantTexture.
        #[serde(default)]
        clamp: bool,
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
        /// Хинт сэмплинга (SG28b) — тащится из ConstantTexture при запекании.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampler: Option<SgSamplerHint>,
        /// Тип/пространство (SG46e) — тащатся из ConstantTexture; ty=Normal
        /// переключает выборку на material_data_tex (слой из DATA-библиотеки).
        #[serde(default, skip_serializing_if = "is_default_tex")]
        ty: SgTexType,
        #[serde(default, skip_serializing_if = "is_tangent_space")]
        space: SgNormalSpace,
    },
    /// Equirect-окружение по пути ассета (SG26f): сэмпл по направлению
    /// (dir → equirect UV в хелпере sg_env_sample). Запекается в
    /// [`SgNodeKind::BakedCubemap`] — слой массива sg_env_tex. Только
    /// surface-графы: массив живёт в bgl_geometry_sg, у стекла слота нет
    /// (shortcut: добавить в bgl_glass_sg по потребности).
    SampleCubemap {
        path: String,
    },
    /// Трипланарная выборка (SG46): текстура проецируется на X/Y/Z-оси мировой
    /// (или объектной) позиции, бленд по весам доминантной оси нормали.
    /// Пустой путь = альбедо-слой материала (object.info.w), как у
    /// SampleTexture; заданный путь запекается в слой на extract
    /// ([`bake_textures`]) → [`SgNodeKind::TriplanarBaked`]. Хелпер — fn
    /// sg_triplanar в shaders/common.wgsl.
    TriplanarTexture {
        path: String,
        /// Сэмпл адресом ClampToEdge (SG26e) — выбор сэмплера на кодогене.
        #[serde(default)]
        clamp: bool,
        /// shortcut: Standard-мип, нода fragment_only. Lod/Bias/Gradient —
        /// апгрейд по потребности (хелпер не принимает level/bias).
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
        /// Хинт сэмплинга (SG28b) — как у ConstantTexture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampler: Option<SgSamplerHint>,
    },
    /// Запечённая трипланар (SG46, внутренняя): результат запекания
    /// TriplanarTexture; в .gsg не пишется, слой — константа в WGSL.
    TriplanarBaked {
        layer: u32,
        /// Флаг clamp запечённой ноды (SG26e) — тащится из TriplanarTexture.
        #[serde(default)]
        clamp: bool,
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
        /// Хинт сэмплинга (SG28b) — тащится из TriplanarTexture.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sampler: Option<SgSamplerHint>,
    },
    /// Запечённое окружение (SG26f, внутренняя): слой массива sg_env_tex —
    /// константа в WGSL, в .gsg не пишется.
    BakedCubemap {
        layer: u32,
    },
    /// Нормал-карта из слоя материала (SG7b): сэмпл + приближённая поправка
    /// pow(1/2.2) против sRGB-декода массива; выход — tangent-space нормаль
    /// [-1,1] на порт normal выхода поверхности.
    SampleNormal {
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
    },
    /// Состояние сэмплера (по образцу Sampler State в Unity Shader Graph):
    /// настройки Filter/Wrap/Aniso, выход «sampler» подключается к портам
    /// «sampler» текстурных нод. Выбор статический — в WGSL уходит имя
    /// пресета из [`SG_PRESETS`]; лимит слотов — см. документацию таблицы.
    SamplerState {
        #[serde(default)]
        filter: SgSmpFilter,
        #[serde(default)]
        wrap: SgSmpWrap,
        #[serde(default)]
        aniso: SgSmpAniso,
    },
    /// Цвет кадра пост-пасса (SG4): сэмпл входного HDR. Вход uv —
    /// экранные текстурные координаты.
    SceneColor,
    /// Линейная view-глубина пост-пасса (SG4): загрузка g_depth + линейзация.
    SceneDepth,
    /// Цвет кадра с явным уровнем LOD (SG13d): textureSampleLevel на
    /// scene_color — циклы фильтров (tent/радиальный блюр) по mipmap'ам.
    /// Биндинг scene_color есть только в post-шаблоне.
    SampleTextureLevel,
    /// Сырая (нелинеаризованная) глубина (SG13d): textureLoad g_depth без
    /// linear_depth — сравнения порогов (небо = 1.0) и neighbor-clamp'ы.
    TextureLoad,
    /// Размер кадра в пикселях (SG13d): vec2f(textureDimensions(scene_color))
    /// — шаг соседних сэмплов, зерно по пикселям экрана.
    TextureDimensions,

    // ── Константы (запекаются в WGSL) ──
    ConstantScalar {
        value: f32,
    },
    ConstantColor {
        value: [f32; 3],
    },
    /// vec2-константа (SG13c): инлайнится vec2f(a, b) — скорость, масштабы,
    /// UV-сдвиги.
    ConstantVec2 {
        value: [f32; 2],
    },
    /// A node-local literal, serialized with the node rather than in Blackboard.
    LiteralConstant {
        value: SgParamValue,
    },
    /// Чтение константы графа (SG22e): эмиссия ИМЕНИ — `const` объявлена
    /// шапкой модуля из [`ShaderGraph::consts`]. Тип — из `ty` узла;
    /// кодоген сверяет имя с таблицей (незнакомое — ошибка, не паника).
    /// Как Constant*: виртуальный один выход, инлайнится в позицию
    /// выражения.
    NamedConst {
        name: String,
        ty: SgParamType,
    },

    // ── Арифметика (все входы одного типа либо скаляр — сплат) ──
    Add,
    Subtract,
    Multiply,
    Divide,
    Min,
    Max,
    Power,

    // ── Функции (доминирующий тип = самый широкий вход) ──
    /// linear interpolate: a, b, t.
    Lerp,
    /// hermite: edge0, edge1, x.
    SmoothStep,
    /// remap: x, in_min, in_max, out_min, out_max.
    Remap,

    // ── Математика SG13a: ядро встроенных функций ──
    /// clamp(x, min, max).
    Clamp,
    /// sqrt(x).
    Sqrt,
    /// exp(x) = eˣ.
    Exp,
    /// exp2(x) = 2ˣ.
    Exp2,
    /// log(x) — натуральный.
    Log,
    /// log2(x).
    Log2,
    /// inverseSqrt(x) = 1/√x.
    InverseSqrt,
    /// sign(x): −1/0/+1.
    Sign,
    /// ceil(x).
    Ceil,
    /// round(x) — к ближайшему.
    Round,
    /// trunc(x) — целая часть.
    Trunc,
    /// GLSL-mod: a − b·floor(a/b). Не WGSL `%` (тот trunc-базный, у
    /// отрицательных знак делителя — эффекты переносятся с GLSL-семантикой).
    Mod,
    /// atan(x).
    Atan,
    /// atan2(y, x) — угол точки (x, y).
    Atan2,
    /// asin(x).
    Asin,
    /// acos(x).
    Acos,
    /// Расстояние между точками: distance(a, b) → скаляр (как Dot/Length).
    Distance,

    // ── Целые и битовые операции (SG23c): типы — через скалярные порты
    // (контракт «целые текут текстом», точность проверяет naga), значения —
    // WGSL-операторы дословно. Источник — импорт рукописных шейдеров. ──
    /// a % b — WGSL-остаток (trunc-базный); на целых — обычный %.
    Rem,
    /// a & b.
    BitAnd,
    /// a | b.
    BitOr,
    /// a ^ b.
    BitXor,
    /// a << b.
    ShiftLeft,
    /// a >> b.
    ShiftRight,
    /// ~x — битовое отрицание.
    BitwiseNot,

    // ── Производные и удобство (SG13f) ──
    /// dpdx(x) — производная по экранному X (валидно во фрагменте;
    /// uniform control flow — как в эпилоге TBN).
    Dpdx,
    /// dpdy(x) — производная по экранному Y.
    Dpdy,
    /// fwidth(x) = |dpdx| + |dpdy| — ширина пикселя в единицах значения.
    Fwidth,
    /// Яркость по Rec.709: dot(c, vec3(0.2126, 0.7152, 0.0722)) → скаляр.
    Luminance,

    // ── Логика SG13b: сравнения, select, булевы операции ──
    /// Сравнение a и b (та же ширина либо скаляр-сплат): выход — bool той же
    /// ширины, что доминирующий тип входов.
    Compare {
        op: SgCmp,
    },
    /// select(a, b, cond): cond — bool (скаляр или вектор ширины выхода);
    /// a/b — float одной ширины (скаляры сплатятся).
    Select,
    /// Ленивое ветвление (if/else) в рантайме: cond — строгий скалярный bool,
    /// then/else — float-значения; выход — один, доминирующей ширины (как
    /// Select). Кодоген эмитит `var sg{id}_0` + if/else с присваиваниями:
    /// вычисление невыбранной ветки рантаймом пропускается. Общие предки
    /// веток и условие поднимаются; эксклюзивные узлы эмитятся внутри своей
    /// ветки. V1: без discard/сайд-эффектов, матриц и хэндлов; внутри
    /// неоднородного условия запрещены неявные производные/sample (naga 30
    /// не проверяет uniformity — это делает кодоген).
    Branch,
    /// Логическое И (bool-входы одной ширины, скаляр-сплат).
    And,
    /// Логическое ИЛИ.
    Or,
    /// Логическое НЕ.
    Not,
    /// any(x): хоть одна компонента true — вход строго bool-ВЕКТОР
    /// (any на скаляре в WGSL не существует); выход — скалярный bool.
    Any,
    /// all(x): все компоненты true.
    All,

    // ── Унарные (тип = тип входа, любой) ──
    OneMinus,
    Saturate,
    Abs,
    Fract,
    Floor,
    Sin,
    // SG10a: расширение математики.
    Cos,
    Tan,
    /// Нормализация вектора (полиморфная).
    Normalize,
    /// Длина вектора → скаляр.
    Length,
    /// Шаг: 0 если x < edge, иначе 1.
    Step,
    /// Скалярное произведение → скаляр.
    Dot,
    /// Векторное произведение (строго vec3).
    Cross,
    /// Отражение падающего вектора a относительно направления b.
    Reflect,
    /// Шлик: f0 + (1−f0)·(1−cosθ)^5.
    Fresnel,
    /// Тангентная нормаль → мир через единый фрагментный TBN.
    /// Surface и MaterialPass используют Mikk/UV, Glass без тангента — UV.
    TangentNormalToWorld,

    // ── UV-трансформы (SG26a) ──
    /// uv·tiling + offset — тайлинг и сдвиг координат.
    TilingAndOffset,
    /// Поворот вокруг center; angle — радианы, положительный — от +x к +y
    /// (UV y-down → визуально по часовой, противоположно Unity).
    Rotate,
    /// Декартовы → полярные: out.x = r·radial, out.y = θ/2π·length.
    PolarCoordinates,
    /// Закручивание: угол поворота ∝ strength·distance(uv, center).
    Twirl,
    /// Радиальный warp «fisheye»: dir·mix(1, √(1−d²), strength) + offset.
    Spherize,
    /// Атлас кадров: сдвиг UV в ячейку frame сетки tiles; invert — ряды
    /// считать сверху (под y-down текстурные атласы с первым рядом наверху).
    Flipbook,

    // ── Прочие (SG26c) ──
    /// Преломление: refract(i, n, eta) — для стекла/«воды».
    Refract,
    /// x ≠ x, компонентно (и на векторах) — детектор NaN.
    IsNaN,
    /// (x·0 ≠ 0) ∧ (x = x), компонентно — детектор ±бесконечности.
    IsInfinite,
    /// Случайное в [min, max): 4 канала целочисленного хэша hash12
    /// (без sin — стабилен между GPU) от seed.
    RandomRange,
    /// Пила: fract(x).
    SawtoothWave,
    /// Меандр: step(fract(x), 0.5).
    SquareWave,
    /// Треугольник: abs(2·fract(x) − 1).
    TriangleWave,
    /// Смещение UV параллаксом: uv + viewTS.xy·height·scale (составляется
    /// с SampleTexture; полный POM — рецептом через Loop, SG25).
    ParallaxOffset,
    /// Typed height-map relief for opaque Surface materials (fragment stage only).
    Spom,

    // ── Экранная геометрия (SG26b): только фрагмент (in.pos/in.world) ──
    /// Экранные UV [0,1] (y-down): in.pos.xy × frame.viewport.zw —
    /// нормализация через uniform, биндинг текстур не нужен.
    ScreenPosition,
    /// Направление взгляда: normalize(camera_pos − world_pos).
    ViewDirection,
    /// Битангент мира: w·normalize(cross(in.normal, in.tangent.xyz)) — знак
    /// handedness из вершинного тангент (MikkTSpace), зеркальные UV честны.
    BitangentWorld,

    // ── Проба экрана (SG52): только glass (скоуп fs_glass) ──
    /// Экранная проба луча со СВОЕЙ нормалью (волны): преломлённый/отражённый
    /// луч по поданной нормали → марш по глубине (screen_probe с константами
    /// SG50) → сэмпл scene_color; промах — miss_radiance. Выходы color+uv
    /// (uv — для поглощения по глубине через SceneDepth). Эмиссия — два
    /// let'а (марш один, без дублей), references скоуп fs_glass:
    /// unit_rd/p_view/scene_color/linear_sampler.
    ScreenProbe {
        mode: SgProbeMode,
    },
    /// Затухание по глубине (depth fade / soft particles): мягкий стык
    /// прозрачной поверхности с геометрией сцены. Выход 0..1 —
    /// smoothstep(0, distance, scene_z − frag_z) по линейным глубинам:
    /// scene_z — textureLoad копии глубины g_depth в пикселе фрагмента
    /// (безусловный, мип 0), frag_z — linear_depth(in.pos.z). 0 в точке
    /// контакта, 1 на дистанции «distance». Эмиссия ссылается на in.pos —
    /// скоуп fs_glass, как у ScreenProbe; g_depth биндят обе glass-группы
    /// (bgl_glass/bgl_glass_sg, g1b3).
    DepthFade,
    /// Side-aware dielectric Fresnel, including total internal reflection.
    GlassFresnel,
    /// Reject screen UV samples whose color footprint contains foreground geometry.
    DepthSafeScreenUv,
    /// RGB Beer-Lambert transmittance of the sampled or camera-side medium path.
    GlassTransmittance,
    GlassTransmission,
    GlassCameraTransmittance,
    GlassReflectionTransmittance,
    /// 1 on the entering/front side of the dielectric, 0 on the exiting side.
    GlassEntering,

    // ── Planar reflections (Etaz 5 plana otrazheniy) ──
    /// Plavnoe otrazhenie: cvet zerkalnogo kadra vody v tochke poverhnosti.
    /// Proekciya mirovoy pozicii pikselya zerkalnym VP (planar_vp iz
    /// PlanarParams, g1b4) + vyborka planar_reflect_tex (g1b5). Vyklon
    /// planar-passa ili uv za predelami [0,1] - cherny. Tolko surface-
    /// skop (mesh.wgsl fs: in.world).
    PlanarReflection,

    // ── Градиент (SG26d) ──
    /// Цветовой градиент: до 4 ключей [r, g, b, a, t]; на входе t ∈ [0,1],
    /// на выходе — RGBA кусочно-линейной интерполяции. Ключи инлайнятся
    /// литералами в вариант (как NamedConst): правка ключа пересобирает
    /// пайплайн — shortcut: в uniform-страницу (5 строк/градиент), если
    /// понадобится править ключи без перекомпиляции.
    Gradient {
        keys: Vec<[f32; 5]>,
    },

    // ── Семейство нормалей (SG43) ──
    /// Усиление тангенс-нормали (Normal Strength Unity SG): xy·strength,
    /// renormalize. Вход — выход SampleNormal/NormalFromHeight/NormalBlend.
    NormalStrength,
    /// Нормаль из карты высот (Normal From Height Unity SG): 4 тапа по
    /// data-слою нормал-карты (params3.x, линейная библиотека), красный
    /// канал = высота [0,1]; симметричный градиент → тангенс-нормаль.
    /// Карта высот кладётся в слот нормал-карты материала. Знаменатель
    /// 2·offset с клампом снизу — деление на ноль не даёт NaN.
    NormalFromHeight {
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
    },
    /// Смешение тангенс-нормалей (Normal Blend Unity SG): whiteout —
    /// xy складываются, z перемножается, renormalize. base — нижний
    /// слой, detail — верхний.
    NormalBlend,

    // ── Цвет (SG44) ──
    /// Цветовое наложение (Blend Unity SG): формула режима
    /// [`SgColorBlendMode`] на RGB, альфа выхода = альфа base.
    BlendColor {
        mode: SgColorBlendMode,
    },
    /// Поворот оттенка (Hue Unity SG): вращение Родригеса вокруг серой
    /// оси (1,1,1)/√3 — компактный hue-rotate без HSV; offset в градусах.
    Hue,
    /// Насыщенность (Saturation Unity SG): lerp к BT.709-люме.
    Saturation,
    /// Поканальная инверсия (Invert Colors Unity SG): range (vec4) —
    /// доля инверсии каждого канала.
    InvertColors,
    /// Маска цвета (Color Mask Unity SG): 1, где все каналы входа в
    /// пределах range от mask_color; fuzziness смягчает край.
    ColorMask,
    /// Дизеринг (Dither Unity SG): hash-шум по экранным пикселям
    /// (движковый hash12 вместо Байера 4×4 — структура паттерна против
    /// бандинга не критична); amount — амплитуда в долях 1.
    Dither,
    /// Shared complementary screen-space threshold [0,1).
    BlueNoiseScreen,
    /// Shared complementary position-space threshold [0,1).
    BlueNoisePosition,
    /// Post-TAA reconstructed coverage, raw decision, variance, sample count.
    DitherCoverage,

    // ── Процедурные формы (SG45) ──
    /// Маска эллипса (Ellipse Unity SG): нормированное расстояние,
    /// антиалиасинг fwidth; радиусы клампятся снизу (деление на 0).
    Ellipse,
    /// Прямоугольник со скруглением (Rounded Rectangle Unity SG): box-SDF,
    /// width/height — полные размеры, roundness — радиус углов.
    RoundedRect,
    /// Маска правильного N-угольника (Polygon Unity SG): SDF через
    /// хелпер sg_poly_sdf (common.wgsl), roundness — скругление углов.
    Polygon,
    /// Шахматка (Checkerboard Unity SG): период по частоте, цвета A/B.
    Checkerboard,

    // ── Статический переключатель (SG11b) ──
    /// Статический переключатель (SG11b): значение статического параметра
    /// выбирает вход на этапе кодогена — мёртвая ветка не эмитится. Значение
    /// входит в structure_key варианта: смена = честная перекомпиляция.
    StaticSwitch {
        name: String,
    },

    // ── Многовариантный статический переключатель (SG27d) ──
    /// Enum-переключатель (enum-кейворд Unity SG): значение статического
    /// Int-параметра с options выбирает ОДИН из `cases` входов на этапе
    /// кодогена — остальные ветки не эмитятся (как StaticSwitch, но без
    /// комбинаторного взрыва 2ᴺ). Подписи вариантов денормализованы из
    /// параметра (правка options в blackboard синхронизирует ноды) —
    /// порт на вариант, структурность — через подписи в ноде.
    EnumSwitch {
        name: String,
        /// Подписи вариантов — снапшот options параметра.
        cases: Vec<String>,
    },

    // ── Оформление холста (SG27a) ──
    /// Заметка-стикер на холсте (sticky notes в Unity SG): без пинов, в
    /// кодоген не попадает (недостижима от выходных нод). Содержимое
    /// обнуляется в structure_key — правка заметки не пересобирает вариант.
    StickyNote {
        #[serde(default)]
        title: String,
        #[serde(default)]
        text: String,
        /// Цвет подложки RGBA (как у egui::Color32::to_array — без
        /// привязки модели к egui).
        #[serde(default = "default_note_color")]
        color: [u8; 4],
    },

    // ── Кастомные интерполяторы (SG27g, Custom Interpolators в URP) ──
    /// Вершинная сторона интерполятора: значение входа пишется в поле
    /// `sg_v_<имя>` выходной структуры VsOutGBuffer (маркеры
    /// %SG_VSOUT_EXTRA%/%SG_VSOUT_INIT% в mesh.wgsl). Имя — ASCII-
    /// идентификатор WGSL, тип — float-семейство. Только surface-графы.
    VaryingOut {
        name: String,
        ty: SgType,
    },
    /// Фрагментная сторона: читает `in.sg_v_<имя>` из varying'а вершинной
    /// стадии. Пара VaryingIn/VaryingOut с тем же именем и типом
    /// обязательна (проверяет кодоген).
    VaryingIn {
        name: String,
        ty: SgType,
    },

    // ── Освещение (SG12, surface-шаблон) ──
    /// Направление НА солнце (frame.sun_dir.xyz, нормализовано).
    SunDirection,
    /// Радианс солнца: цвет × интенсивность (frame.sun_color.rgb · w).
    SunColor,
    /// Цвет небесной полусферы ambient (frame.ambient_sky.rgb).
    AmbientSky,
    /// Цвет земной полусферы ambient (frame.ambient_ground.rgb).
    AmbientGround,
    /// Позиция камеры (frame.camera_pos.xyz).
    CameraPos,
    /// Тангенс половины вертикального FOV (frame.fog.z) — реконструкции
    /// и перевод пикселя в метры (GTAO, SG15d).
    FovTan,
    /// Аспект кадра (frame.misc.z).
    CameraAspect,
    /// Линеаризация сырой глубины — linear_depth() (SG15d, compute-ноды
    /// загружают глубину по пикселю без линеаризации).
    LinearDepth,
    /// Число точечных огней кадра (frame.params.w) — счётчик для узла Loop.
    NumPointLights,
    /// Точечный огонь по индексу (тело Loop): выходы pos (vec3), radius,
    /// color (vec3), dir (vec3, ось конуса), spot (0 точечный / 1 прожектор),
    /// cone (vec2: cos внешнего, cos внутреннего). Динамическая индексация
    /// uniform-массива — как в light.wgsl; биндинг уже в bgl_frame (b1),
    /// в glass/post не объявлен.
    PointLightByIndex,
    /// Полная аттенюация тени солнца по CSM (SG12c): world + normal,
    /// normal-offset, soft blocker search, blend каскадов, fade дальности
    /// и глобальная сила теней. Temporal shadow_vis ещё недоступен в этой
    /// фазе, поэтому helper использует стабильный world-space pattern.
    ShadowAtten,
    /// Current-frame contact visibility: negative index = sun, otherwise punctual light slot.
    ContactShadowAtten,
    RawShadowAtten,
    ShadowVariance,
    ShadowPenumbra,
    ShadowHitDistance,
    ShadowHistoryConfidence,
    /// Угловое затухание прожектора по индексу огня — spot_factor()
    /// (smoothstep по cos конусов; у точечного огня = 1). Входы: index,
    /// l (направление на огонь). Только surface-фрагмент (SG12).
    SpotAtten,
    /// Теневая аттенюация точечного огня по индексу — sg_point_shadow()
    /// (атлас граней 38d, ручное сравнение глубины: бюджет сэмплеров
    /// фрагментной стадии 16/16, comparison-сэмплер не влезает). Входы:
    /// index, world, n. Атлас — bgl_geometry_sg b24 (SG_POINT_SHADOW_DECLS).
    PointShadowAtten,
    /// Запечённый diffuse GI из APV: SH L2, трилинейная выборка и кроссфейд
    /// вольюмов. Возвращает сырой irradiance (без умножения на albedo).
    /// Вне вольюмов — чёрный. Только surface-фрагмент.
    SampleIrradiance,
    /// Radiance reflection-проб объекта: Blend/Off/Simple, сфера/бокс,
    /// box projection и LOD по roughness. BRDF/Fresnel применяет граф.
    /// Вне проб или при Off — чёрный. Только surface-фрагмент.
    SampleReflectionProbe,
    /// Экранный diffuse GI (SSRTGI) текущего кадра: сырой irradiance из
    /// ¼-буфера gi_trace (без albedo), depth-aware апсемпл. В deferred
    /// gbuffer-фазе данных ещё нет — материал с этой нодой получает
    /// дополнительный поздний custom-indirect проход после gi_apply;
    /// ранний (gbuffer) вариант возвращает 0, поэтому вклад подключайте
    /// аддитивно. При выключенном GI — чёрный. Только surface-фрагмент.
    SampleScreenGi,
    /// Dynamic SH L1 irradiance E in world space (late surface only).
    SampleDirectionalGi,
    /// Luminance-weighted direction toward incident light, world space.
    GiDominantDirection,
    /// Normalized first moment of the SH irradiance field [0,1].
    GiDirectionality,
    /// Temporal convergence of the validated reconstructed SH [0,1].
    GiConfidence,
    /// Baked APV L2 irradiance E, without material BRDF.
    SampleApvGi,
    /// Экранные отражения текущего кадра: накопленная SSR-дельта (готовый
    /// specular-вклад с движковым BRDF, НЕ сырой radiance). Как и
    /// SampleScreenGi, честное значение существует только в позднем
    /// custom-indirect проходе; ранний вариант — 0. При выключенном
    /// SSR — чёрный. Только surface-фрагмент.
    SampleSsr,

    // ── Хелперы движка (SG13e): вызовы готовых функций common.wgsl ──
    /// Мировая позиция пикселя по экранному uv и глубине — world_pos()
    /// (реконструкция через inv_view_proj; типовой кейс — пост-графы).
    WorldFromDepth,
    /// View-позиция пикселя по uv и глубине — view_pos().
    ViewFromDepth,
    /// Проекция view-точки в экранные uv — project_to_uv() (SSR/SSAO-марши).
    ProjectToUv,
    /// Затухание сэмплов к краям экрана — edge_fade(uv, k): против швов
    /// промахов за кадром.
    EdgeFade,
    /// hash12 Дэйва Хоскинса — стабильный float-хэш (зерно, дизеринг,
    /// вращение сэмплов SSAO).
    Hash12,
    /// Процедурное небо — sky_radiance(dir, sun_scale): градиент + диск
    /// солнца (фолбэк SSR/GI, скайбоксы).
    SkyRadiance,
    /// Направление луча неба (класс Sky): equirect-uv текселя бейка,
    /// развёрнутый в направление — тот же контракт, по которому sky.wgsl
    /// сэмплирует env-текстуру.
    SkyDir,
    /// Октаэдральная нормаль [0,1]² → vec3 — oct_decode().
    OctDecode,
    /// Октаэдральная нормаль сразу в мир — oct_normal_world().
    OctNormalWorld,
    /// Квадратичное затухание точечного огня внутри радиуса —
    /// point_light_falloff(dist, radius).
    PointLightFalloff,
    /// Френель Шлика с векторным f0 — fresnel_schlick(cos_theta, f0).
    FresnelSchlickVec,
    /// ACES-тонмап (Stephen Hill fit) — tonemap_aces(): та же кривая, что
    /// у композита (SG13e).
    AcesTonemap,
    /// Грейд пост-стека — apply_grade(): saturation/contrast/temperature из
    /// post.grade (единые с композитом).
    Grade,
    /// Виньетка пост-стека — apply_vignette(color, uv): параметры
    /// post.vignette (единые с композитом).
    Vignette,

    // ── Compute (SG15b): чтения фиксированных биндингов compute-шаблона ──
    /// Пиксель вызова: vec2f(gid.xy).
    PixelCoord,
    /// Сырая глубина по пикселю: textureLoad(g_depth, vec2i(pix), 0).
    DepthLoad,
    /// GBuffer1 по пикселю: выходы — нормаль (view, vec3) и шероховатость.
    Gbuffer1Load,
    /// Пирамида глубин по пикселю и уровню мипа (сырое значение).
    PyramidLoad,
    /// Число уровней пирамиды глубин.
    TextureLevels,
    /// Вход цепочки стека compute-графов: textureLoad(chain_in, …) → vec4.
    ChainLoad,

    // ── Циклы (SG12; каналы/предикат — SG25) ──
    /// Внутренняя форма Repeat для кодогена. В редакторе и сериализованных
    /// ассетах существует только пара Repeat Input/Output; `prepare_graph`
    /// собирает эту ноду временно. `from_gsg_str` превращает старый `kind:
    /// loop` в RepeatCore и сразу раскрывает его обратно в пользовательскую
    /// пару (`expand_repeat_cores`).
    RepeatCore {
        /// Операция свёртки (по умолчанию — сумма).
        #[serde(default)]
        fold: SgFold,
        /// Число каналов аккумуляторов (1..=[`MAX_LOOP_ACCS`]); клампится —
        /// правка YAML руками не должна ломать порты.
        #[serde(
            default = "default_loop_accs",
            skip_serializing_if = "loop_accs_is_default"
        )]
        accs: u32,
        /// Предикат continue (SG25): вход cont, break после тела.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        breakable: bool,
    },
    /// Вход Repeat-зоны (аналог Blender Repeat Input): count и начальные
    /// состояния, наружу в тело — index и значения начала итерации.
    /// Перед кодогеном пара с [`SgNodeKind::RepeatOutput`] с тем же `zone`
    /// понижается в `RepeatCore` ([`crate::shader_graph::lower_repeats`]).
    RepeatInput {
        zone: u64,
        #[serde(
            default = "default_loop_accs",
            skip_serializing_if = "loop_accs_is_default"
        )]
        accs: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        breakable: bool,
    },
    /// Выход Repeat-зоны: принимает состояния следующей итерации и отдаёт
    /// наружу результат после последней. Форма дублируется для портовой
    /// таблицы; несовпадение с Input — ошибка понижения.
    RepeatOutput {
        zone: u64,
        #[serde(
            default = "default_loop_accs",
            skip_serializing_if = "loop_accs_is_default"
        )]
        accs: u32,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        breakable: bool,
    },

    // ── Сборка/разбор векторов ──
    /// vec2 → два скаляра x, y (компоненты UV).
    SplitVec2,
    /// vec3 → три скаляра x, y, z.
    SplitVec3,
    /// vec4 → четыре скаляра x, y, z, w (SG13c).
    SplitVec4,
    /// Три скаляра → vec3.
    CombineVec3,
    /// Два скаляра → vec2 (SG13c).
    CombineVec2,
    /// Четыре скаляра → vec4 (SG13c).
    CombineVec4,
    /// Свизл (SG13c): произвольная маска компонент («zyx», «xy», «xyx» —
    /// hash12 требует именно повторные маски). Вход vec2/3/4, выход —
    /// ширина маски; валидация маски — на кодогене ([`SgError::BadSwizzle`]).
    Swizzle {
        mask: String,
    },

    // ── Компоновка ──
    /// Точка перенаправления (аналог Reroute в Blender): чистый pass-through —
    /// выход = вход любого типа, тип наследует от источника. Нужна только
    /// редактору (разводит провода без нод-обёрток); WGSL-след — один let.
    Reroute,

    // ── Параметры графа (SG8) ──
    /// Скалярный параметр: чтение из uniform-страницы кадра
    /// (sg_params.data[i].x); значение в структуру варианта не входит —
    /// смена дефолта/оверрайда не перекомпилирует.
    ParamScalar {
        name: String,
    },
    /// Цветовой параметр (выход rgb из vec4-страницы).
    ParamColor {
        name: String,
    },
    /// Текстурный параметр: extract резолвит путь в слой библиотеки
    /// (динамический индекс сэмпла — смена текстуры без перекомпиляции).
    /// clamp (SG26e) — сэмпл адресом ClampToEdge вместо Repeat: флаг ноды
    /// (не параметра), выбор сэмплера — на кодогене (статически).
    ParamTexture {
        name: String,
        #[serde(default)]
        clamp: bool,
        #[serde(default, skip_serializing_if = "is_standard_mip")]
        mip: SgMipMode,
    },
    /// Целый параметр (SG22a): читается как f32 из страницы (значения
    /// < 2²⁴ точны); «целость» — редакторская (шаг 1, целый бейдж).
    ParamInt {
        name: String,
    },
    /// Флаг (SG22a): выход bool — `.x > 0.5` из страницы.
    ParamBool {
        name: String,
    },
    /// vec2-параметр (SG22a): выход `.xy` строки страницы.
    ParamVec2 {
        name: String,
    },
    /// vec3-параметр (SG22a): выход `.xyz` строки страницы.
    ParamVec3 {
        name: String,
    },

    // ── Выход (ровно одна нода на граф, класс по kind графа) ──
    /// density, scattering albedo, emission и HG anisotropy.
    VolumeOutput,
    /// PBR decal contribution (tangent-space normal, opacity and fades).
    DecalOutput,
    SurfaceOutput,
    /// Выход прохода многопроходного материала: по пину на color target
    /// (vec4f, кодоген адаптирует под формат) + опциональный frag_depth.
    MaterialPassOutput {
        outputs: Vec<SgFnPin>,
        #[serde(default)]
        depth: bool,
    },
    /// Чтение render target'а, объявленного в pass-list материала. Имя должно
    /// совпасть с `reads[].name` layout'а; группа 2, binding по порядку reads.
    PassTargetRead {
        name: String,
        #[serde(default)]
        access: SgPassReadAccess,
    },
    /// Цвет стекла (SG3): tint умножается на смесь преломления/отражения.
    GlassOutput,
    /// Цвет кадра после эффекта (SG4).
    PostOutput,
    /// Радианс неба по направлению (класс Sky): vec3 пишется в equirect-
    /// бейк, который sky-пасс сэмплирует как HDRI.
    SkyOutput,
    /// Выход частицы до soft coverage: color/alpha (индексы 0/1 прежние) и
    /// append-only normal/lighting/distortion/coverage (этап 6).
    ParticleOutput,
    /// Результат compute-графа (SG15): vec4 пишется в chain_out по gid.
    ComputeOutput,
    /// Выход vertex-стадии (SG18b, master stack как в Unity): пины —
    /// смещения позиции/нормали/тангента в объектном пространстве.
    /// Ровно одна нода при наличии, только surface-графы.
    VertexOutput,

    // ── Функции (SG19, .gsf) ──
    /// Аргумент функции: только в .gsf-графах. Выход — значение параметра
    /// эмиттированной `fn sg_fn_*` (голый идентификатор в теле).
    FunctionInput {
        /// Имя аргумента = идентификатор WGSL (валидация на кодогене).
        name: String,
        /// WGSL-тип аргумента («f32», «vec3f», «i32»…).
        ty: String,
        /// Дефолт точки вызова (WGSL-выражение): пин вызова без ребра.
        #[serde(default)]
        default: String,
    },
    /// Выход функции: только в .gsf-графах, ровно одна нода. Входы —
    /// возвращаемые пины (их порядок = порядок полей return-структуры).
    FunctionOutput {
        outputs: Vec<SgFnPin>,
    },
    /// Вызов функции-графа (.gsf) из surface-графа: только фрагментная
    /// стадия, только surface-корни. `args`/`rets` — снапшот сигнатуры
    /// на момент связывания (правка .gsf обновляет снапшоты при загрузке).
    FunctionCall {
        /// Имя функции (для отображения и имени `fn sg_fn_*`).
        name: String,
        /// uid ассета .gsf (0 — резолв только по пути).
        #[serde(default)]
        uid: u64,
        /// Относительный путь к .gsf (как в GesRef .gsm).
        path: String,
        #[serde(default)]
        args: Vec<SgFnPin>,
        #[serde(default)]
        rets: Vec<SgFnPin>,
    },

    /// Raw WGSL-тело (волна 5.2, UE Custom): код присваивает выходы через
    /// `let {имя} = …;` (промежуточные let свободны), `{имя}` входа
    /// заменяется выражением ребра, `{имя}` выхода — именем let результата
    /// (`sg{id}_{порт}`; первое вхождение — объявление, остальные — ссылки,
    /// выходы могут строиться друг на друге). Только в .gsf — тело
    /// инлайнится потребителю, ссылки на его биндинги легальны (как у
    /// прочих нод тела); в шаблонных классах нода запрещена (гейт кодогена,
    /// как FunctionInput/Output).
    CustomExpr {
        /// WGSL-стейтменты; `let {имя}` — объявление выхода.
        code: String,
        /// Входы: имя = плейсхолдер кода, тип = WGSL-тип порта.
        #[serde(default)]
        inputs: Vec<SgFnPin>,
        /// Выходы (порядок = порты); `{имя}` кода → let результата.
        #[serde(default)]
        outputs: Vec<SgFnPin>,
        /// Legacy волны 5.2 (один выход-выражение): читается для миграции
        /// при загрузке (в `outputs` + `let {out} = (…)`), в запись не идёт.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        out_ty: String,
    },

    /// Текстура-объект (волна «Texture2D-пины»): хэндл пресет-биндинга
    /// материала — значение ребра, инлайнится в потребителя (let хэндла
    /// невалиден). Источник текстурных fn-пинов; только surface-хосты
    /// (material_* биндит geometry-группа surface-пайплайнов).
    TextureObject {
        /// Какой массив материала отдать.
        obj: SgTextureObj,
    },
    /// Сэмпл текстуры-объекта (волна «Texture2D-пины»): потребитель
    /// текстурного пина в теле функции — tex с ребра (TextureObject /
    /// FunctionInput{texture_2d_array}), слой i32, сэмплер — пресет.
    /// Lod-сэмпл (0.0) — безопасен в любом управлении потоком.
    SampleObject,
    /// Direct native texture and sampler bindings (Free graph / typed .gsf).
    SampleImage {
        view: SgSampleView,
        mip: SgMipMode,
    },

    // ── Кастомные параметры (42a) ──
    /// Параметры поверхности: built-in идентификаторы снапшота (object_id,
    /// surface_index, instance, material_slot) + по выходу-скаляру на каждый
    /// параметр layout'а проекта («Мир → Кастомные параметры»). Читает
    /// storage-буфер блоков по obj (flat-индекс инстанса из vs); только
    /// surface-графы, только фрагмент. `params` — снапшот layout'а на момент
    /// создания ноды (пины/подписи редактора); смещения кодоген резолвит по
    /// живому layout'у кадра — устаревшее имя даёт ошибку варианта.
    SurfaceParameters {
        /// Снапшот поверхностного набора: имя + WGSL-тип («f32»/«i32»/«u32»).
        #[serde(default)]
        params: Vec<SgFnPin>,
    },

    // ── Кастомные параметры (42b) ──
    /// Параметры материала: те же built-in идентификаторы снапшота и чтение
    /// буфера блоков по obj, но слова параметров — материальный набор
    /// layout'а (общие для всех поверхностей материала). `params` — снапшот
    /// на момент создания ноды; смещения — по живому layout'у, как у
    /// «Параметров поверхности».
    MaterialParameters {
        /// Снапшот материального набора: имя + WGSL-тип.
        #[serde(default)]
        params: Vec<SgFnPin>,
    },

    // ── Кастомные параметры (42e) ──
    /// Глобальный параметр проекта: слово Frame uniform (frame.globals) —
    /// виден ВСЕМ классам графов (surface/glass/post/sky/compute) и в
    /// vertex-стадии (uniform читается везде). Значение — дефолт набора
    /// «Мир → Кастомные параметры → Глобальные» (v1: дефолт = значение);
    /// смена значения вариант не перекомпилирует, переименование/удаление
    /// в layout даёт ошибку варианта (как у 42a).
    ParamGlobal {
        /// Имя в глобальном наборе layout'а проекта.
        name: String,
    },

    // ── Массивы параметров (42f) ──
    /// Чтение элемента массива-параметра с ДИНАМИЧЕСКИМ индексом:
    /// `sg_params.data[slot + idx]` — индекс едет ребром (loop-счётчик,
    /// id слоя сплатов). Вход: индекс (скаляр); выход: элемент (скаляр).
    /// Индекс клампится кодогеном к [0, count-1] — мимо страницы нельзя.
    ParamArray {
        /// Имя массива-параметра (SgParam.count задан).
        name: String,
    },

    // ── Свободные графы (SG20a) ──
    /// Поле входа entry-функции свободного графа («in.uv» свободного
    /// .wgsl). `name` — путь поля без корня «in.» («uv», «pos»);
    /// корень всегда называется «in» — кодоген экспорта нормализует имя
    /// параметра.
    FreeIn {
        name: String,
        /// WGSL-тип поля.
        ty: String,
    },
    /// Глобальный ресурс свободного графа или его статический путь
    /// («frame», «frame.camera_pos»): поле структуры/компонента вектора —
    /// статический AccessIndex; динамическая индексация массивов —
    /// отдельные ноды (SG20d).
    FreeGlobal {
        /// Дословный путь от имени ресурса.
        path: String,
        /// WGSL-тип значения.
        ty: String,
    },
    /// Выход свободного графа: ровно одна нода, входы — возвращаемые
    /// значения по порядку @location.
    FreeOutput {
        outputs: Vec<SgFnPin>,
    },
    /// Вершинная стадия свободного графа (SG24f): те же пины-смещения, что
    /// у VertexOutput surface-графов (position/normal/tangent — объектное
    /// пространство, прибавляются к vs_pos/vs_nrm/vs_tan после скина).
    /// Осмысленна только в material-режиме (SG21e): тело инжектится в
    /// %SG_VS%-маркеры mesh.wgsl; standalone free_source её не выражает.
    FreeVertexOutput,

    // ── Свободные графы (SG20c) ──
    /// Приведение скаляра: `i32(x)`, `u32(x)`, `f32(x)` — целые значения
    /// текут через скалярные порты (точность типов проверяет naga).
    /// Биткасты (convert=None) — отдельная нода Bitcast (SG24d).
    Cast {
        /// WGSL-имя целевого скалярного типа («i32», «u32», «f32»).
        ty: String,
    },

    // ── Покрытие языка (SG24d) ──
    /// Биткаст: `bitcast<i32>(x)` — реинтерпретация битов той же ширины
    /// (i32↔u32↔f32 и vecN-формы). Не путать с Cast — тот арифметический.
    Bitcast {
        /// WGSL-имя целевого типа («i32», «vec2<u32>»…).
        ty: String,
    },
    /// discard (SG24d): эмиссия «if (cond) { discard; }»; непоключённый
    /// cond = false — discard не срабатывает. Импорт форм «if (c) {
    /// discard; }» и безусловного `discard;` (cond=true).
    Discard,
    /// Матричные функции (SG24d): `transpose(m)`, `determinant(m)`.
    /// Матрицы текут через скалярные порты-заглушки — реальные типы
    /// проверяет naga. `inverse` недоступен: его нет во фронте WGSL
    /// naga 30 (Parse «unknown identifier»), узел был бы мёртвым.
    MatTranspose,
    MatDeterminant,

    // ── Свободные графы (SG20d) ──
    /// Вызов именованной WGSL-функции: textureSampleLevel/textureLoad/
    /// textureDimensions и движковые хелперы (point_shadow_factor…).
    /// Порты a0..a{args-1} — скаляры в редакторе; реальные типы проверяет
    /// naga на компиляции.
    FreeCall {
        /// Имя функции (дословно в WGSL).
        name: String,
        /// Число аргументов (= число портов).
        args: u32,
    },
    /// Цепочка доступов с динамическими индексами: «point_lights[{0}].
    /// pos_radius» — статические члены запечены в путь, каждый индекс —
    /// порт i0..iN (ребро). Только для свободных графов.
    FreeAccess {
        /// Путь с дырками {0},{1}… под индексы.
        path: String,
    },
    /// Запись свободного compute-графа (SG21d): «data[{0}] = v» или
    /// «textureStore(цель, {0}, v)». Порты i0..iN — дырки пути (у текстуры
    /// i0 — координата), последний порт v — значение.
    FreeStore {
        /// Путь цели записи; у текстуры — имя ресурса целиком.
        path: String,
        /// true — textureStore (i0 = координата), false — присваивание.
        texture: bool,
    },
    /// Атомик-операция свободного compute-графа (П.3c): «atomicAdd(&path[...], v)».
    /// Порты i0..iN — дырки пути, последний порт v — значение (у Load его нет).
    /// Load/Add/Exchange дают let (результат — старое значение), Store — стейтмент.
    Atomic {
        op: AtomicOp,
        /// Путь цели без «&» («counts[{0}]», «sg_wg0»).
        path: String,
    },
    /// Барьер рабочей группы (П.3c): workgroupBarrier(); — стейтмент.
    WorkgroupBarrier,
    /// Переменная рабочей группы (П.3c): var<workgroup> sg_wg{id}: {ty}; —
    /// объявление кодоген собирает на уровень модуля, доступ — FreeAccess
    /// по имени sg_wg{id} / Atomic.
    WorkgroupVar {
        ty: String,
    },

    // ── Подграфы (SG10c): свёрнутая группа нод того же .gsg ──
    /// Нода-подграф в ОСНОВНОМ списке: заменяет группу нод, спрятанную в
    /// [`ShaderGraph::subgraphs`] под тем же id. Пины зафиксированы на
    /// момент сворачивания (граница = перерезанные рёбра).
    Subgraph {
        /// id записи в [`ShaderGraph::subgraphs`] (поле не «id»: под
        /// serde(flatten) оно дублировало бы SgNode.id в .gsg).
        sub: u64,
        name: String,
        /// Входные пины (снаружи внутрь) — типы портов, в которые ребра
        /// входили при сворачивании.
        inputs: Vec<SgFnPin>,
        /// Выходные пины (изнутри наружу).
        outputs: Vec<SgFnPin>,
    },
    /// Псевдо-нода «Вход подграфа» ВНУТРИ записи: выходы = пины ноды
    /// Subgraph (i-й выход читает то, что подано на i-й вход ноды).
    /// В палитре нет, кодоген не видит (флэттен снимает запись).
    SubIn {
        pins: Vec<SgFnPin>,
    },
    /// Псевдо-нода «Выход подграфа» внутри записи: входы = пины ноды
    /// Subgraph; неподключённый вход — дефолт пина.
    SubOut {
        pins: Vec<SgFnPin>,
    },
}

/// Предел каналов аккумуляторов цикла (SG25): каждый канал — var + let prev
/// + let out; выше — давление на регистры без пользы.
pub const MAX_LOOP_ACCS: u32 = 8;

/// Сериализация Loop: дефолт числа каналов — 1 (не сериализуется).
fn default_loop_accs() -> u32 {
    1
}

/// Сериализация Loop: accs = 1 — дефолт, в YAML не пишется (нулевые диффы).
fn loop_accs_is_default(accs: &u32) -> bool {
    *accs == 1
}

impl SgNodeKind {
    /// Число каналов аккумуляторов цикла (SG25), кламп 1..=MAX_LOOP_ACCS.
    /// У не-цикловых нод — 1 (порты init/body легаси-раскладки).
    pub fn loop_accs(&self) -> u32 {
        match self {
            SgNodeKind::RepeatCore { accs, .. } => (*accs).clamp(1, MAX_LOOP_ACCS),
            _ => 1,
        }
    }

    /// Есть ли у цикла предикат continue (SG25, вход cont).
    pub fn loop_breakable(&self) -> bool {
        matches!(
            self,
            SgNodeKind::RepeatCore {
                breakable: true,
                ..
            }
        )
    }

    /// Порт входа body канала k (SG25: init_k = 1+2k, body_k = 2+2k).
    pub fn loop_body_port(k: u32) -> u32 {
        2 + 2 * k
    }

    /// Порт выхода index цикла (SG25: после out_0..out_{N-1}).
    pub fn loop_index_port(accs: u32) -> u32 {
        accs
    }

    /// Порт выхода prev канала k (SG25: после index).
    pub fn loop_prev_port(accs: u32, k: u32) -> u32 {
        accs + 1 + k
    }

    /// Общий идентификатор Repeat-зоны; у остальных видов его нет.
    pub fn repeat_zone(&self) -> Option<u64> {
        match self {
            SgNodeKind::RepeatInput { zone, .. } | SgNodeKind::RepeatOutput { zone, .. } => {
                Some(*zone)
            }
            _ => None,
        }
    }

    /// Переназначить зону при спавне/вставке пары. Возвращает false у не-Repeat.
    pub fn set_repeat_zone(&mut self, new_zone: u64) -> bool {
        match self {
            SgNodeKind::RepeatInput { zone, .. } | SgNodeKind::RepeatOutput { zone, .. } => {
                *zone = new_zone;
                true
            }
            _ => false,
        }
    }

    /// Форма Repeat-ноды: (zone, число состояний, наличие Continue).
    pub fn repeat_shape(&self) -> Option<(u64, u32, bool)> {
        match self {
            SgNodeKind::RepeatInput {
                zone,
                accs,
                breakable,
            }
            | SgNodeKind::RepeatOutput {
                zone,
                accs,
                breakable,
            } => Some((*zone, (*accs).clamp(1, MAX_LOOP_ACCS), *breakable)),
            _ => None,
        }
    }
}

/// Описание входного порта: имя, тип и WGSL-выражение по умолчанию
/// (когда ребро не подключено). Контекст выражений — тело fs_gbuffer:
/// доступны `in` (VsOutGBuffer), `object` (Object), `frame`.
#[derive(Clone, Copy, Debug)]
pub struct SgPort {
    pub name: &'static str,
    pub ty: SgType,
    pub default: &'static str,
}

/// Узел графа: стабильный id (переиспользуется в undo и рёбрах), позиция
/// для редактора и вид.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SgNode {
    pub id: u64,
    /// Позиция на канвасе редактора (в единицах графа).
    pub pos: [f32; 2],
    #[serde(flatten)]
    pub kind: SgNodeKind,
    /// Дефолты входов этой ноды (аналог «Default Value» в UE): имя порта →
    /// WGSL-выражение, используется когда ребро не подключено. Пусто —
    /// статический дефолт портовой таблицы ([`SgPort::default`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
    /// Тело свернуто до шапки (шеврон в правом углу шапки, как в Unity):
    /// инлайн-редакторы и превью скрыты, пины и рёбра живы. Редакторское
    /// состояние, но едет в .gsg — раскладка переживает перезагрузку.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub collapsed: bool,
    /// Превью скрыто отдельно (кнопка «▲» на превью), тело живо. None —
    /// видовой дефолт (развёрнуты только текстуры и текстурные самплы —
    /// sg_node_preview::preview_default_shown), Some — явный выбор в UI.
    /// Старые записи `true`/`false` читаются как Some.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_hidden: Option<bool>,
}

impl SgNode {
    /// Новый узел без переопределённых дефолтов входов.
    pub fn new(id: u64, pos: [f32; 2], kind: SgNodeKind) -> Self {
        SgNode {
            id,
            pos,
            kind,
            defaults: BTreeMap::new(),
            collapsed: false,
            preview_hidden: None,
        }
    }
}

/// Ребро: выход (узел, порт) → вход (узел, порт). На вход — не более одного.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SgEdge {
    pub from_node: u64,
    pub from_port: u32,
    pub to_node: u64,
    pub to_port: u32,
}

/// Свёрнутая группа нод (SG10c): внутренности подграфа + граница
/// (псевдо-ноды SubIn/SubOut внутри). Кодогену разворачивается флэттеном —
/// WGSL не меняется (golden-инвариант: collapse → flatten ≡ исходный).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SgSubgraph {
    /// Совпадает с id ноды [`SgNodeKind::Subgraph`] в основном списке.
    pub id: u64,
    pub name: String,
    /// Ноды записи (включая SubIn/SubOut); id уникальны в масштабе графа.
    pub nodes: Vec<SgNode>,
    /// Внутренние рёбра записи.
    pub edges: Vec<SgEdge>,
}

/// Diagnostic output for a Glass graph; disabled by default.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum SgProbeDebugView {
    #[default]
    Off = 0,
    ReflectionHit = 1,
    RefractionHit = 2,
    ReflectionDistance = 3,
    RefractionDistance = 4,
}

impl SgProbeDebugView {
    pub fn from_code(code: u32) -> Self {
        match code {
            1 => Self::ReflectionHit,
            2 => Self::RefractionHit,
            3 => Self::ReflectionDistance,
            4 => Self::RefractionDistance,
            _ => Self::Off,
        }
    }
}

/// Настройки пробы экрана glass-графа (SG50): константы марша
/// screen_probe в glass.wgsl. Частичный YAML допустим — недостающие поля
/// берутся дефолтом; нефинитные/неположительные санитизируются при эмиссии.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SgProbe {
    pub steps: u32,
    pub step0: f32,
    pub max_t: f32,
    pub refine_steps: u32,
    pub depth_bias: f32,
    pub reflection_miss_color: [f32; 3],
    pub refraction_miss_color: [f32; 3],
    pub reflection_miss_sky: bool,
    pub refraction_miss_sky: bool,
    pub debug_view: SgProbeDebugView,
}

impl Default for SgProbe {
    fn default() -> Self {
        Self {
            steps: 16,
            step0: 0.12,
            max_t: 30.72,
            refine_steps: 4,
            depth_bias: 0.001,
            reflection_miss_color: [0.02, 0.05, 0.07],
            refraction_miss_color: [0.02, 0.05, 0.07],
            reflection_miss_sky: true,
            refraction_miss_sky: true,
            debug_view: SgProbeDebugView::Off,
        }
    }
}

impl SgProbe {
    pub fn sanitized(self) -> Self {
        let d = Self::default();
        let finite = |v: f32, fallback: f32, lo: f32, hi: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            }
        };
        let color = |c: [f32; 3], default: [f32; 3]| {
            std::array::from_fn(|i| finite(c[i], default[i], 0.0, 100.0))
        };
        Self {
            steps: self.steps.clamp(1, 256),
            step0: finite(self.step0, d.step0, 0.01, 2.0),
            max_t: finite(self.max_t, d.max_t, 0.01, 1000.0),
            refine_steps: self.refine_steps.min(16),
            depth_bias: finite(self.depth_bias, d.depth_bias, 0.0, 1.0),
            reflection_miss_color: color(self.reflection_miss_color, d.reflection_miss_color),
            refraction_miss_color: color(self.refraction_miss_color, d.refraction_miss_color),
            reflection_miss_sky: self.reflection_miss_sky,
            refraction_miss_sky: self.refraction_miss_sky,
            debug_view: self.debug_view,
        }
    }
}

/// Color domain and insertion point of a scene-global Post material.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PostStage {
    /// Linear scene color; the effect participates in temporal accumulation.
    BeforeTaa,
    /// Linear HDR stack, before the display transform (legacy behavior).
    #[default]
    HdrStack,
    /// Display color after tonemapping and before final AA / sharpening.
    BeforeFinalAa,
}

impl PostStage {
    pub const ALL: [Self; 3] = [Self::BeforeTaa, Self::HdrStack, Self::BeforeFinalAa];

    fn is_default(&self) -> bool {
        *self == Self::HdrStack
    }
}

/// Шейдер-граф как ассет .gsg.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderGraph {
    pub version: u32,
    pub kind: SgKind,
    #[serde(default, skip_serializing_if = "PostStage::is_default")]
    pub post_stage: PostStage,
    #[serde(default)]
    pub name: String,
    /// Именованные параметры (SG8): узлы Param* читают их значения из
    /// uniform-страницы кадра. В структуре варианта — только объявления
    /// (имена), значения — нет ([`ShaderGraph::structure_key`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<SgParam>,
    /// Именованные константы (SG22e): запекаются в WGSL шапкой модуля,
    /// читаются узлами NamedConst. В structure_key НЕ обнуляются —
    /// значение константы структурно (смена = перекомпиляция).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consts: Vec<SgConst>,
    #[serde(default)]
    pub nodes: Vec<SgNode>,
    #[serde(default)]
    pub edges: Vec<SgEdge>,
    /// Свёрнутые подграфы (SG10c): основной список держит ноды Subgraph,
    /// внутренности — здесь. Пусто у графов без подграфов.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subgraphs: Vec<SgSubgraph>,
    /// Состояние растеризации (SG27f, как Target Settings в Unity SG):
    /// cull/zwrite для Surface, +blend для Glass. Пайплайны вариантов
    /// строятся с этим состоянием. Не-дефолт сериализуется и входит в
    /// structure_key — смена состояния пересобирает вариант (код WGSL при
    /// этом тот же; shortcut: редкая правка, избыточная перекомпиляция
    /// дешевле отдельного state_key — при частых правках вынести).
    #[serde(default, skip_serializing_if = "SgRenderState::is_default")]
    pub render_state: SgRenderState,
    /// Настройки пробы экрана (SG50, только Glass): шаги/шаг/кап марша
    /// screen_probe в glass.wgsl. None — дефолты шаблона (прежнее
    /// поведение: 16 шагов, шаг 0.12, кап 30.72). Сериализуется → входит
    /// в structure_key: смена значения перекомпилирует вариант.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<SgProbe>,
    // ── Свободные графы (SG20a): пусто у всех остальных классов ──
    /// Ресурсы (@group/@binding), снятые с исходника; кодоген free_source
    /// эмитит их шапкой модуля, SG21a строит по ним BGL.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resources: Vec<SgResource>,
    /// Имя entry-функции («fs_deferred_light»).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry: String,
    /// WGSL-тип единственного структурного параметра entry («VsOut»);
    /// кодоген экспорта нормализует имя параметра в «in».
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry_param_ty: String,
    /// WGSL-тип результата entry с location («vec4f»).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub entry_result_ty: String,
    /// Модули `#import`, необходимые исходнику (порядок исходника).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    /// Workgroup свободного compute-entry (SG21d); [0,0,0] — фрагментный
    /// граф (дефолт: старые ассеты целы).
    #[serde(default, skip_serializing_if = "is_zero_workgroup")]
    pub entry_workgroup: [u32; 3],
    /// Builtin-параметры compute-entry (SG21d): «@builtin(global_
    /// invocation_id) gid: vec3<u32>» по порядку объявления.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entry_args: Vec<SgEntryArg>,
    /// Пользовательские структуры исходника (SG21d) — дословные WGSL-
    /// определения (типы собственных ресурсов). Структуры #import-модулей
    /// не дублируются (приносит сам импорт).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub structs: Vec<String>,
}

/// Отсечение граней пайплайна варианта (SG27f). Дефолт — Off: движок
/// исторически двусторонний (cull_mode нигде не задавали — раньше был
/// PrimitiveState::default() wgpu = None; двусторонность ткани живёт
/// флипом нормали в шейдере). Включение отсечения — оптимизация под
/// замкнутые меши.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SgCull {
    /// Задние грани (opt-in).
    #[serde(rename = "back")]
    Back,
    /// Передние (инвертированный меш).
    #[serde(rename = "front")]
    Front,
    /// Без отсечения — прежнее поведение движка (дефолт).
    #[serde(rename = "off")]
    Off,
}

impl Default for SgCull {
    fn default() -> Self {
        SgCull::Off
    }
}

/// Блендинг цвета forward-пайплайна (SG27f): к Glass применяется всегда,
/// к gbuffer-Surface — нет (MRT deferred, UI поле не показывает).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SgBlend {
    /// Без блендинга (opaque-замена; дефолт).
    #[serde(rename = "replace")]
    Replace,
    /// Классическая альфа: src·a + dst·(1−a).
    #[serde(rename = "alpha")]
    Alpha,
    /// Аддитивное свечение: src·1 + dst·1.
    #[serde(rename = "additive")]
    Additive,
}

impl Default for SgBlend {
    fn default() -> Self {
        SgBlend::Replace
    }
}

/// Depth comparison for the Glass color pass. The separate merged-depth
/// pass always retains the nearest participating surface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgGlassDepthCompare {
    Never,
    #[default]
    Less,
    LessEqual,
    Equal,
    GreaterEqual,
    Greater,
    NotEqual,
    Always,
}
impl SgGlassDepthCompare {
    pub fn is_default(v: &Self) -> bool { *v == Self::default() }
    pub fn wgpu(self) -> wgpu::CompareFunction {
        use wgpu::CompareFunction as C;
        match self {
            Self::Never => C::Never, Self::Less => C::Less, Self::LessEqual => C::LessEqual,
            Self::Equal => C::Equal, Self::GreaterEqual => C::GreaterEqual, Self::Greater => C::Greater,
            Self::NotEqual => C::NotEqual, Self::Always => C::Always,
        }
    }
}

/// Raster state for Surface and Glass. Glass color depth writes are opt-in
/// and use a separate writable attachment to preserve opaque probe depth.
/// Glass blend and sort_priority do not affect deferred Surface MRTs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SgRenderState {
    /// Отсечение граней (дефолт Off — прежнее поведение движка).
    #[serde(default, skip_serializing_if = "is_cull_off")]
    pub cull: SgCull,
    /// Запись глубины (gbuffer; для glass не применяется — см. выше).
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub zwrite: bool,
    /// Allow screen-space reflection rays for this shader. Legacy graphs receive SSR.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub screen_space_reflections: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub glass_zwrite: bool,
    #[serde(default, skip_serializing_if = "SgGlassDepthCompare::is_default")]
    pub glass_depth_compare: SgGlassDepthCompare,
    /// Блендинг цвета forward-пайплайна (glass).
    #[serde(default, skip_serializing_if = "is_blend_replace")]
    pub blend: SgBlend,
    /// Lower values draw first when two Glass sections of the same mesh
    /// share exactly the same depth. Other depths retain back-to-front order.
    #[serde(default, skip_serializing_if = "is_zero_sort_priority")]
    pub sort_priority: i16,
}

impl Default for SgRenderState {
    fn default() -> Self {
        SgRenderState {
            cull: SgCull::Off,
            zwrite: true,
            screen_space_reflections: true,
            glass_zwrite: false,
            glass_depth_compare: SgGlassDepthCompare::Less,
            blend: SgBlend::Replace,
            sort_priority: 0,
        }
    }
}

impl SgRenderState {
    /// Каноничность: дефолтное состояние в YAML не пишется (старые .gsg
    /// остаются каноничными — страж repo_demo_gsg_is_canonical).
    pub fn is_default(s: &SgRenderState) -> bool {
        *s == SgRenderState::default()
    }
}

/// Пропуск cull в YAML, пока Off (дефолт).
pub fn is_cull_off(c: &SgCull) -> bool {
    *c == SgCull::Off
}

/// Пропуск blend в YAML, пока Replace.
pub fn is_blend_replace(b: &SgBlend) -> bool {
    *b == SgBlend::Replace
}

fn is_zero_sort_priority(priority: &i16) -> bool {
    *priority == 0
}

/// Builtin-параметр compute-entry (SG21d).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SgEntryArg {
    /// Дословный WGSL-атрибут («@builtin(global_invocation_id)»).
    pub attr: String,
    pub name: String,
    pub ty: String,
}

fn is_zero_workgroup(w: &[u32; 3]) -> bool {
    w[0] == 0 && w[1] == 0 && w[2] == 0
}

/// Совместимость со старыми ассетами: `kind: loop` читается как внутренний
/// RepeatCore и на следующем шаге разворачивается в Repeat Input/Output.
fn migrate_legacy_loop_yaml(value: &mut serde_yaml_ng::Value) {
    match value {
        serde_yaml_ng::Value::Mapping(map) => {
            let kind_key = serde_yaml_ng::Value::String("kind".into());
            let legacy = matches!(
                map.get(&kind_key),
                Some(serde_yaml_ng::Value::String(kind)) if kind == "loop"
            );
            if legacy {
                map.insert(kind_key, serde_yaml_ng::Value::String("repeat-core".into()));
            }
            for child in map.values_mut() {
                migrate_legacy_loop_yaml(child);
            }
        }
        serde_yaml_ng::Value::Sequence(items) => {
            for child in items {
                migrate_legacy_loop_yaml(child);
            }
        }
        _ => {}
    }
}

impl ShaderGraph {
    /// Whether this generated graph has an explicit vertex master stack.
    pub fn has_vertex_output(&self) -> bool {
        self.nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::VertexOutput))
    }

    /// Any authored vertex deformation, including raw Naga-composed WGSL
    /// without a Shader Graph VertexOutput node. Culling and RT geometry
    /// eligibility must agree on this classification.
    pub fn has_vertex_deformation(&self) -> bool {
        self.has_vertex_output() || self.vertex_module_source().is_some()
    }

    /// Пустой surface-граф: один выход без подключений — все входы по
    /// умолчанию, генерирует дефолтную поверхность.
    pub fn new_surface(name: &str) -> Self {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: name.to_string(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![SgNode::new(1, [360.0, 160.0], SgNodeKind::SurfaceOutput)],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: SgRenderState::default(),
            probe: None,
        }
    }

    /// Пустой граф прохода материала: N color-пинов (vec4f) и опциональный
    /// frag_depth. Форматы целей задаёт pass-list `.gmat`.
    pub fn new_material_pass(name: &str, colors: usize, depth: bool) -> Self {
        let mut g = Self::new_surface(name);
        g.kind = SgKind::MaterialPass;
        let outputs = (0..colors)
            .map(|i| SgFnPin {
                name: format!("color{i}"),
                ty: "vec4f".into(),
                default: String::new(),
            })
            .collect();
        g.nodes = vec![SgNode::new(
            1,
            [360.0, 160.0],
            SgNodeKind::MaterialPassOutput { outputs, depth },
        )];
        g
    }

    /// Пустой sky-граф: выход с дефолтом «процедурное небо по направлению»
    /// — отправная точка для правки в редакторе.
    pub fn new_sky(name: &str) -> Self {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Sky,
            name: name.to_string(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![SgNode::new(1, [360.0, 160.0], SgNodeKind::SkyOutput)],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: SgRenderState::default(),
            probe: None,
        }
    }

    /// Пустой particle-граф: по умолчанию сохраняет sampled color × in.color.
    pub fn new_particle(name: &str) -> Self {
        let mut g = Self::new_surface(name);
        g.kind = SgKind::Particle;
        g.nodes = vec![SgNode::new(1, [360.0, 160.0], SgNodeKind::ParticleOutput)];
        g
    }

    /// Объёмный граф: density по умолчанию берётся из 3D-текстуры.
    pub fn new_volume(name: &str) -> Self {
        let mut g = Self::new_surface(name);
        g.kind = SgKind::Volume;
        g.nodes = vec![
            SgNode::new(1, [80.0, 140.0], SgNodeKind::VolumeTexture),
            SgNode::new(2, [400.0, 160.0], SgNodeKind::VolumeOutput),
        ];
        g.edges = vec![SgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        }];
        g
    }

    /// Projected decal graph: neutral PBR output, local UV and receiver inputs.
    pub fn new_decal(name: &str) -> Self {
        let mut g = Self::new_surface(name);
        g.kind = SgKind::Decal;
        g.nodes = vec![SgNode::new(1, [360.0, 160.0], SgNodeKind::DecalOutput)];
        g
    }

    /// Пустая граф-функция (SG19, ассет .gsf): выход с одним пином «out» —
    /// стартовая сигнатура правится в редакторе (FunctionInput нодами).
    pub fn new_function(name: &str) -> Self {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Function,
            name: name.to_string(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![SgNode::new(
                1,
                [360.0, 160.0],
                SgNodeKind::FunctionOutput {
                    outputs: vec![SgFnPin {
                        name: "out".into(),
                        ty: "vec3f".into(),
                        default: String::new(),
                    }],
                },
            )],
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: SgRenderState::default(),
            probe: None,
        }
    }

    /// Пресет «Unlit» (аналог Unlit Shader Graph в Unity): цвет слота
    /// материала × Tint напрямую в свет, без освещения. Режим 2
    /// (custom_lighting) гасит движку и прямой свет, и GI; туман и пост-стек
    /// остаются общими. Emissive обязан быть подключён — в deferred финальный
    /// цвет пикселя это light-буфер, без него поверхность чёрная.
    pub fn new_unlit(name: &str) -> Self {
        let mut g = Self::new_surface(name);
        g.nodes = vec![
            SgNode::new(1, [360.0, 160.0], SgNodeKind::SurfaceOutput),
            SgNode::new(
                2,
                [20.0, 40.0],
                SgNodeKind::SampleTexture {
                    mip: Default::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            SgNode::new(3, [190.0, 100.0], SgNodeKind::Multiply),
            SgNode::new(
                4,
                [20.0, 260.0],
                SgNodeKind::ParamColor {
                    name: "Tint".into(),
                },
            ),
        ];
        g.edges = vec![
            SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 3,
                to_port: 0,
            },
            SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 3,
                to_port: 1,
            },
            SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            },
            SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 1,
                to_port: 3,
            },
        ];
        g.nodes[0]
            .defaults
            .insert("custom_lighting".into(), "2.0".into());
        g.params = vec![SgParam {
            name: "Tint".into(),
            default: SgParamValue::Color([1.0, 1.0, 1.0, 1.0]),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }];
        g
    }

    /// Пресет «Custom Lighting» (аналог Unity Shader Graph Custom Lighting,
    /// Cyanilux Simple Lambert): освещение считается прямо в графе из нод
    /// кадра — ламберт от солнца × тень атласа + ambient + цикл точечных
    /// огней (затухание по dist²/r² × спот-конус × тень точечного из атласа
    /// граней 38d), итог × albedo идёт в emissive. Режим 2
    /// гасит движковый свет, чтобы не суммировался с кастомным. Калибровка
    /// ×0.35 — та же, что у demo_toon (SG12): радианс без /π при ярком
    /// ambient уезжает в белый.
    pub fn new_custom_lighting(name: &str) -> Self {
        let mut g = Self::new_surface(name);
        g.nodes = vec![
            SgNode::new(1, [2260.0, 160.0], SgNodeKind::SurfaceOutput),
            SgNode::new(
                2,
                [20.0, 40.0],
                SgNodeKind::SampleTexture {
                    mip: Default::default(),
                    ty: Default::default(),
                    space: Default::default(),
                },
            ),
            SgNode::new(
                3,
                [20.0, 160.0],
                SgNodeKind::ParamColor {
                    name: "Tint".into(),
                },
            ),
            SgNode::new(4, [190.0, 100.0], SgNodeKind::Multiply),
            SgNode::new(5, [20.0, 300.0], SgNodeKind::Normal),
            SgNode::new(6, [20.0, 400.0], SgNodeKind::SunDirection),
            SgNode::new(7, [360.0, 340.0], SgNodeKind::Dot),
            SgNode::new(8, [480.0, 340.0], SgNodeKind::Saturate),
            SgNode::new(9, [20.0, 500.0], SgNodeKind::ShadowAtten),
            SgNode::new(10, [620.0, 400.0], SgNodeKind::Multiply),
            SgNode::new(11, [620.0, 520.0], SgNodeKind::SunColor),
            SgNode::new(12, [770.0, 450.0], SgNodeKind::Multiply),
            SgNode::new(13, [20.0, 620.0], SgNodeKind::AmbientSky),
            SgNode::new(
                14,
                [20.0, 720.0],
                SgNodeKind::ConstantScalar { value: 0.35 },
            ),
            SgNode::new(15, [190.0, 660.0], SgNodeKind::Multiply),
            SgNode::new(16, [930.0, 500.0], SgNodeKind::Add),
            SgNode::new(17, [20.0, 860.0], SgNodeKind::NumPointLights),
            SgNode::new(
                18,
                [1090.0, 780.0],
                SgNodeKind::RepeatCore {
                    fold: SgFold::Add,
                    accs: 1,
                    breakable: false,
                },
            ),
            SgNode::new(
                19,
                [900.0, 920.0],
                SgNodeKind::ConstantColor { value: [0.0; 3] },
            ),
            SgNode::new(20, [1260.0, 920.0], SgNodeKind::PointLightByIndex),
            SgNode::new(21, [900.0, 1060.0], SgNodeKind::WorldPos),
            SgNode::new(22, [1430.0, 960.0], SgNodeKind::Subtract),
            SgNode::new(23, [1570.0, 960.0], SgNodeKind::Normalize),
            SgNode::new(24, [1700.0, 900.0], SgNodeKind::Dot),
            SgNode::new(25, [1820.0, 900.0], SgNodeKind::Saturate),
            SgNode::new(26, [1570.0, 1120.0], SgNodeKind::Dot),
            SgNode::new(27, [1700.0, 1240.0], SgNodeKind::Multiply),
            SgNode::new(28, [1840.0, 1120.0], SgNodeKind::Divide),
            SgNode::new(29, [1970.0, 1120.0], SgNodeKind::OneMinus),
            SgNode::new(30, [2090.0, 1120.0], SgNodeKind::Saturate),
            SgNode::new(31, [2220.0, 960.0], SgNodeKind::Multiply),
            SgNode::new(32, [2360.0, 880.0], SgNodeKind::Multiply),
            SgNode::new(33, [1250.0, 560.0], SgNodeKind::Add),
            SgNode::new(34, [1420.0, 220.0], SgNodeKind::Multiply),
            SgNode::new(
                35,
                [1420.0, 340.0],
                SgNodeKind::ConstantScalar { value: 0.35 },
            ),
            SgNode::new(36, [1590.0, 270.0], SgNodeKind::Multiply),
            // Дубль Normal для тела цикла: ноды тела не делятся с внешним
            // графом (LoopBodyLeak, SG12) — как в demo_toon.
            SgNode::new(37, [1430.0, 840.0], SgNodeKind::Normal),
            // Спот-конус и тень точечного в теле цикла (паритет с deferred:
            // spot_factor + атлас граней 38d).
            SgNode::new(38, [1740.0, 1360.0], SgNodeKind::SpotAtten),
            SgNode::new(39, [1740.0, 1500.0], SgNodeKind::PointShadowAtten),
            SgNode::new(40, [2080.0, 1240.0], SgNodeKind::Multiply),
            SgNode::new(41, [2220.0, 1100.0], SgNodeKind::Multiply),
            // Шероховатость — параметром наружу (оверрайдится в .gmat/.gsm).
            SgNode::new(
                42,
                [1997.8025, 103.234116],
                SgNodeKind::ParamScalar {
                    name: "roughness".into(),
                },
            ),
        ];
        g.edges = vec![
            // Albedo: текстура × Tint (vec3) — и в GBuffer, и в кастомный свет.
            SgEdge {
                from_node: 2,
                from_port: 0,
                to_node: 4,
                to_port: 0,
            },
            SgEdge {
                from_node: 3,
                from_port: 0,
                to_node: 4,
                to_port: 1,
            },
            SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 1,
                to_port: 0,
            },
            // Прямой свет: saturate(dot(N, L)) × тень атласа × цвет солнца.
            SgEdge {
                from_node: 5,
                from_port: 0,
                to_node: 7,
                to_port: 0,
            },
            SgEdge {
                from_node: 6,
                from_port: 0,
                to_node: 7,
                to_port: 1,
            },
            SgEdge {
                from_node: 7,
                from_port: 0,
                to_node: 8,
                to_port: 0,
            },
            SgEdge {
                from_node: 8,
                from_port: 0,
                to_node: 10,
                to_port: 0,
            },
            SgEdge {
                from_node: 9,
                from_port: 0,
                to_node: 10,
                to_port: 1,
            },
            SgEdge {
                from_node: 10,
                from_port: 0,
                to_node: 12,
                to_port: 0,
            },
            SgEdge {
                from_node: 11,
                from_port: 0,
                to_node: 12,
                to_port: 1,
            },
            // Ambient.
            SgEdge {
                from_node: 13,
                from_port: 0,
                to_node: 15,
                to_port: 0,
            },
            SgEdge {
                from_node: 14,
                from_port: 0,
                to_node: 15,
                to_port: 1,
            },
            SgEdge {
                from_node: 12,
                from_port: 0,
                to_node: 16,
                to_port: 0,
            },
            SgEdge {
                from_node: 15,
                from_port: 0,
                to_node: 16,
                to_port: 1,
            },
            // Цикл точечных огней: saturate(dot(N, L_i)) × falloff × цвет.
            SgEdge {
                from_node: 17,
                from_port: 0,
                to_node: 18,
                to_port: 0,
            },
            SgEdge {
                from_node: 19,
                from_port: 0,
                to_node: 18,
                to_port: 1,
            },
            SgEdge {
                from_node: 32,
                from_port: 0,
                to_node: 18,
                to_port: 2,
            },
            SgEdge {
                from_node: 18,
                from_port: 1,
                to_node: 20,
                to_port: 0,
            },
            SgEdge {
                from_node: 20,
                from_port: 0,
                to_node: 22,
                to_port: 0,
            },
            SgEdge {
                from_node: 21,
                from_port: 0,
                to_node: 22,
                to_port: 1,
            },
            SgEdge {
                from_node: 22,
                from_port: 0,
                to_node: 23,
                to_port: 0,
            },
            SgEdge {
                from_node: 37,
                from_port: 0,
                to_node: 24,
                to_port: 0,
            },
            SgEdge {
                from_node: 23,
                from_port: 0,
                to_node: 24,
                to_port: 1,
            },
            SgEdge {
                from_node: 24,
                from_port: 0,
                to_node: 25,
                to_port: 0,
            },
            SgEdge {
                from_node: 22,
                from_port: 0,
                to_node: 26,
                to_port: 0,
            },
            SgEdge {
                from_node: 22,
                from_port: 0,
                to_node: 26,
                to_port: 1,
            },
            SgEdge {
                from_node: 20,
                from_port: 1,
                to_node: 27,
                to_port: 0,
            },
            SgEdge {
                from_node: 20,
                from_port: 1,
                to_node: 27,
                to_port: 1,
            },
            SgEdge {
                from_node: 26,
                from_port: 0,
                to_node: 28,
                to_port: 0,
            },
            SgEdge {
                from_node: 27,
                from_port: 0,
                to_node: 28,
                to_port: 1,
            },
            SgEdge {
                from_node: 28,
                from_port: 0,
                to_node: 29,
                to_port: 0,
            },
            SgEdge {
                from_node: 29,
                from_port: 0,
                to_node: 30,
                to_port: 0,
            },
            SgEdge {
                from_node: 25,
                from_port: 0,
                to_node: 31,
                to_port: 0,
            },
            SgEdge {
                from_node: 30,
                from_port: 0,
                to_node: 31,
                to_port: 1,
            },
            // Спот-конус и тень точечного: index от цикла, L от Normalize,
            // world/n — дубли тела (LoopBodyLeak).
            SgEdge {
                from_node: 18,
                from_port: 1,
                to_node: 38,
                to_port: 0,
            },
            SgEdge {
                from_node: 23,
                from_port: 0,
                to_node: 38,
                to_port: 1,
            },
            SgEdge {
                from_node: 18,
                from_port: 1,
                to_node: 39,
                to_port: 0,
            },
            SgEdge {
                from_node: 21,
                from_port: 0,
                to_node: 39,
                to_port: 1,
            },
            SgEdge {
                from_node: 37,
                from_port: 0,
                to_node: 39,
                to_port: 2,
            },
            SgEdge {
                from_node: 31,
                from_port: 0,
                to_node: 40,
                to_port: 0,
            },
            SgEdge {
                from_node: 38,
                from_port: 0,
                to_node: 40,
                to_port: 1,
            },
            SgEdge {
                from_node: 40,
                from_port: 0,
                to_node: 41,
                to_port: 0,
            },
            SgEdge {
                from_node: 39,
                from_port: 0,
                to_node: 41,
                to_port: 1,
            },
            SgEdge {
                from_node: 41,
                from_port: 0,
                to_node: 32,
                to_port: 0,
            },
            SgEdge {
                from_node: 20,
                from_port: 2,
                to_node: 32,
                to_port: 1,
            },
            // Итог: (direct + ambient + Σ огней) × albedo × 0.35 → emissive.
            SgEdge {
                from_node: 16,
                from_port: 0,
                to_node: 33,
                to_port: 0,
            },
            SgEdge {
                from_node: 18,
                from_port: 0,
                to_node: 33,
                to_port: 1,
            },
            SgEdge {
                from_node: 4,
                from_port: 0,
                to_node: 34,
                to_port: 0,
            },
            SgEdge {
                from_node: 33,
                from_port: 0,
                to_node: 34,
                to_port: 1,
            },
            SgEdge {
                from_node: 34,
                from_port: 0,
                to_node: 36,
                to_port: 0,
            },
            SgEdge {
                from_node: 35,
                from_port: 0,
                to_node: 36,
                to_port: 1,
            },
            SgEdge {
                from_node: 36,
                from_port: 0,
                to_node: 1,
                to_port: 12,
            },
            // Шероховатость параметром → выход roughness.
            SgEdge {
                from_node: 42,
                from_port: 0,
                to_node: 1,
                to_port: 1,
            },
        ];
        g.nodes[0]
            .defaults
            .insert("custom_lighting".into(), "2.0".into());
        g.nodes[0]
            .defaults
            .insert("emissive".into(), "vec3f(0.0)".into());
        g.params = vec![
            SgParam {
                name: "Tint".into(),
                default: SgParamValue::Color([1.0, 1.0, 1.0, 1.0]),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "roughness".into(),
                default: SgParamValue::Scalar(0.9),
                is_static: false,
                range: Some([0.0, 1.0]),
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
        ];
        crate::shader_graph::expand_repeat_cores(&g)
    }

    /// Optional raw WGSL vertex module attached to a generated graph.
    ///
    /// The serialized storage reuses the already versioned free-graph struct
    /// string sidecar, so the public ShaderGraph shape and old .gsg files stay
    /// source-compatible. The prefix makes the entry unambiguous and keeps
    /// normal user structs untouched.
    pub fn vertex_module_source(&self) -> Option<&str> {
        self.structs
            .iter()
            .find_map(|source| source.strip_prefix(crate::vertex_composition::VERTEX_MODULE_PREFIX))
    }

    /// Set or clear the raw WGSL vertex module. Its text is structural and is
    /// therefore already covered by structure_key and variant invalidation.
    pub fn set_vertex_module_source(&mut self, source: Option<&str>) {
        self.structs
            .retain(|entry| !entry.starts_with(crate::vertex_composition::VERTEX_MODULE_PREFIX));
        if let Some(source) = source.filter(|source| !source.trim().is_empty()) {
            self.structs.push(format!(
                "{}{}",
                crate::vertex_composition::VERTEX_MODULE_PREFIX,
                source
            ));
        }
    }

    /// Каркас под рукописный код (SG16): класс важен, узлов нет — вариант
    /// компилируется из текста файла целиком, кодоген не вызывается.
    /// Снапшот-записи raw носят его вместо запечённого графа.
    pub fn code_shell(kind: SgKind) -> Self {
        ShaderGraph {
            version: SG_VERSION,
            kind,
            name: String::new(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: Vec::new(),
            edges: Vec::new(),
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: SgRenderState::default(),
            probe: None,
        }
    }

    /// Каноническая запись .gsg (узлы по id, рёбра по назначению) —
    /// byte-stable диффы в git, как у .ges. RepeatCore не покидает кодоген:
    /// сериализуется только пользовательская Repeat-пара.
    pub fn to_gsg_string(&self) -> Result<String, serde_yaml_ng::Error> {
        let mut g = crate::shader_graph::expand_repeat_cores(self);
        g.canonicalize();
        serde_yaml_ng::to_string(&g)
    }

    pub fn from_gsg_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        let mut value: serde_yaml_ng::Value = serde_yaml_ng::from_str(s)?;
        migrate_legacy_loop_yaml(&mut value);
        let mut g: Self = serde_yaml_ng::from_value(value)?;
        g.migrate_custom_expr();
        if g.version < 3 {
            for node in &mut g.nodes {
                if !matches!(node.kind, SgNodeKind::SurfaceOutput) {
                    continue;
                }
                if node.defaults.contains_key("subsurface_weight")
                    || g.edges
                        .iter()
                        .any(|e| e.to_node == node.id && e.to_port == 8)
                {
                    continue;
                }
                if let Some(edge) = g
                    .edges
                    .iter()
                    .find(|e| e.to_node == node.id && e.to_port == 7)
                    .copied()
                {
                    g.edges.push(SgEdge { to_port: 8, ..edge });
                } else if let Some(value) = node.defaults.get("translucency").cloned() {
                    node.defaults.insert("subsurface_weight".into(), value);
                }
            }
            g.version = SG_VERSION;
        }
        Ok(crate::shader_graph::expand_repeat_cores(&g))
    }

    /// Миграция CustomExpr волны 5.2 (один выход-выражение `out_ty`) к
    /// let-стейтментам: пин `out` из `out_ty`, код оборачивается
    /// `let {out} = (…)` (скобки сохраняют приоритет выражения).
    /// Идемпотентно: после миграции `out_ty` вычищен и не пишется.
    fn migrate_custom_expr(&mut self) {
        for n in &mut self.nodes {
            if let SgNodeKind::CustomExpr {
                code,
                inputs: _,
                outputs,
                out_ty,
            } = &mut n.kind
            {
                if outputs.is_empty() && !out_ty.is_empty() {
                    *code = format!("let {{out}} = ({code});");
                    outputs.push(SgFnPin {
                        name: "out".into(),
                        ty: out_ty.clone(),
                        default: String::new(),
                    });
                    out_ty.clear();
                }
            }
        }
    }

    /// Канонизация: узлы по возрастанию id, рёбра по (to_node, to_port),
    /// параметры по имени (индекс строки uniform-страницы — позиция здесь).
    pub fn canonicalize(&mut self) {
        self.params.sort_by(|a, b| a.name.cmp(&b.name));
        self.nodes.sort_by_key(|n| n.id);
        self.edges
            .sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
    }

    /// Структурный ключ варианта (SG8): канонический текст графа, где
    /// значения дефолтов параметров и констант в uniform-странице (SG17a)
    /// обнулены. Параметры и буферизованные константы едут в
    /// uniform-странице кадра — смена значения не перекомпилирует вариант.
    /// Всё остальное — ноды, рёбра, имена, константы сверх лимита
    /// [`MAX_SG_CONSTS`] (инлайн-фолбэк) и запечённые слои BakedTexture
    /// (инлайнятся в WGSL) — структурно.
    pub fn structure_key(&self) -> String {
        self.structure_key_with(&BTreeMap::new(), &NoFnSource)
    }

    /// То же с оверрайдами статических параметров (SG11b): значения статов —
    /// часть структуры (смена = перекомпиляция варианта), динамика — нули.
    /// `fns` (SG19): структура всех вызванных функций — тоже часть ключа,
    /// правка .gsf перекомпилирует потребителей.
    pub fn structure_key_with(
        &self,
        statics: &BTreeMap<String, SgParamValue>,
        fns: &dyn SgFnSource,
    ) -> String {
        let mut out = String::new();
        self.append_structure_key(statics, fns, &mut BTreeSet::new(), &mut out);
        out
    }

    fn append_structure_key(
        &self,
        statics: &BTreeMap<String, SgParamValue>,
        fns: &dyn SgFnSource,
        visited: &mut BTreeSet<(u64, String)>,
        out: &mut String,
    ) {
        let mut g = self.clone();
        g.canonicalize();
        for p in &mut g.params {
            p.range = None; // слайдер — редакторское, структуру не меняет
            p.exposed = true; // «внутренний» параметр — редакторское
            p.options = None; // варианты выбора — редакторское
            p.desc = None; // описание-подсказка — редакторское
                           // p.sampler/p.count НЕ обнуляются: структурны (сэмплер — WGSL,
                           // count — раскладка страницы). Дефолты элементов массива —
                           // значения страницы, обнуляются как прочие дефолты.
            p.array_defaults.clear();
            if p.is_static {
                if let Some(v) = statics.get(&p.name) {
                    p.default = v.clone();
                }
            } else {
                p.default = p.default.zeroed();
            }
        }
        // У функций (SG19) и свободных графов (SG20a) страницы нет —
        // константы всегда литералы, то есть структурны: в ключе не
        // обнуляются.
        let slotted: BTreeSet<u64> = if matches!(self.kind, SgKind::Function | SgKind::Free) {
            BTreeSet::new()
        } else {
            self.buffered_consts()
                .into_iter()
                .map(|(id, ..)| id)
                .collect()
        };
        for n in &mut g.nodes {
            if !slotted.contains(&n.id) {
                continue;
            }
            match &mut n.kind {
                SgNodeKind::ConstantScalar { value } => *value = 0.0,
                SgNodeKind::ConstantColor { value } => *value = [0.0; 3],
                SgNodeKind::ConstantVec2 { value } => *value = [0.0; 2],
                _ => {}
            }
        }
        // Заметки (SG27a) — чисто редакторские: заголовок/текст/цвет не
        // должны пересобирать вариант (как range выше).
        for n in &mut g.nodes {
            if let SgNodeKind::StickyNote { title, text, color } = &mut n.kind {
                title.clear();
                text.clear();
                *color = default_note_color();
            }
        }
        out.push_str(&serde_yaml_ng::to_string(&g).unwrap_or_default());
        // Тела вызванных функций (SG19) — рекурсивно, с защитой от циклов
        // (FnCycle поймает кодоген, ключ должен просто не зависнуть).
        let calls: Vec<(u64, String)> = g
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::FunctionCall { uid, path, .. } => Some((*uid, path.clone())),
                _ => None,
            })
            .collect();
        for key in calls {
            if !visited.insert(key.clone()) {
                continue;
            }
            let Some(fg) = fns.resolve_fn(key.0, &key.1) else {
                out.push_str(&format!("fn-missing: {}\n", key.1));
                continue;
            };
            // Волна 5.3: тело — ХЭШ своего ключа, не полный текст: ключ
            // потребителя не раздувается цепочками больших функций
            // (семантика та же — правка тела меняет хэш, variant
            // перекомпилируется).
            let mut body_key = String::new();
            fg.append_structure_key(&BTreeMap::new(), fns, visited, &mut body_key);
            out.push_str(&format!(
                "fn {} {:016x}\n",
                key.1,
                crate::hash::fnv1a(body_key.as_bytes())
            ));
        }
    }

    /// Узлы-константы в uniform-странице (SG17a): (id, суффикс чтения,
    /// значения) в порядке слотов — сортировка по id, лимит
    /// [`MAX_SG_CONSTS`]. Единый источник раскладки для кодогена,
    /// [`Self::structure_key`] и [`params_page`]: раскладка страницы
    /// зависит только от графа, не от статов/достижимости.
    pub fn buffered_consts(&self) -> Vec<(u64, &'static str, [f32; 4])> {
        let mut consts: Vec<(u64, &'static str, [f32; 4])> = self
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                SgNodeKind::ConstantScalar { value } => Some((n.id, "x", [*value, 0.0, 0.0, 0.0])),
                SgNodeKind::ConstantColor { value } => {
                    Some((n.id, "rgb", [value[0], value[1], value[2], 0.0]))
                }
                SgNodeKind::ConstantVec2 { value } => {
                    Some((n.id, "xy", [value[0], value[1], 0.0, 0.0]))
                }
                _ => None,
            })
            .collect();
        consts.sort_by_key(|(id, ..)| *id);
        consts.truncate(MAX_SG_CONSTS);
        consts
    }

    /// Хэш набора статических значений (ключ варианта: одинаковые статы —
    /// один вариант пайплайнов). Пустой набор — 0 (дефолты и так в
    /// structure_key).
    pub fn static_hash_of(statics: &BTreeMap<String, SgParamValue>) -> u64 {
        Self::static_hash(statics)
    }

    /// См. [`Self::static_hash_of`].
    pub fn static_hash(statics: &BTreeMap<String, SgParamValue>) -> u64 {
        if statics.is_empty() {
            return 0;
        }
        let mut buf = Vec::new();
        for (k, v) in statics {
            buf.extend_from_slice(k.as_bytes());
            buf.push(0);
            match v {
                SgParamValue::Scalar(x) => buf.extend_from_slice(&x.to_bits().to_le_bytes()),
                SgParamValue::Int(x) => buf.extend_from_slice(&x.0.to_le_bytes()),
                SgParamValue::Bool(b) => buf.push(*b as u8),
                SgParamValue::Vec2(c) => {
                    for f in c {
                        buf.extend_from_slice(&f.to_bits().to_le_bytes());
                    }
                }
                SgParamValue::Vec3(c) => {
                    for f in c {
                        buf.extend_from_slice(&f.to_bits().to_le_bytes());
                    }
                }
                SgParamValue::Color(c) => {
                    for f in c {
                        buf.extend_from_slice(&f.to_bits().to_le_bytes());
                    }
                }
                SgParamValue::Texture(t) => {
                    buf.extend_from_slice(t.path.as_bytes());
                    // Трансформ часть значения: смена tiling/offset должна
                    // менять ключ (иначе кэш страницы не инвалидируется).
                    for f in t.tiling.iter().chain(t.offset.iter()) {
                        buf.extend_from_slice(&f.to_bits().to_le_bytes());
                    }
                }
            }
        }
        crate::hash::fnv1a(&buf)
    }

    /// Статические значения графа: оверрайды `overrides` поверх дефолтов.
    pub fn resolve_statics(
        &self,
        overrides: &BTreeMap<String, SgParamValue>,
    ) -> BTreeMap<String, SgParamValue> {
        let mut out = BTreeMap::new();
        let mut g = self.clone();
        g.canonicalize();
        for p in &g.params {
            if !p.is_static {
                continue;
            }
            let v = overrides.get(&p.name).unwrap_or(&p.default);
            out.insert(p.name.clone(), v.clone());
        }
        out
    }

    /// Входящие рёбра: (узел, порт) → источник.
    pub(super) fn incoming(&self) -> HashMap<(u64, u32), SgEdge> {
        let mut map: HashMap<_, _> = self
            .edges
            .iter()
            .map(|edge| ((edge.to_node, edge.to_port), *edge))
            .collect();
        // Shader Graph once kept stale numeric mip wires on missing ports.
        // The newly appended Texture2D port cannot resurrect such sources:
        // prune them before dependency walks, cycle detection and code emission.
        let texture_inputs: Vec<_> = self
            .nodes
            .iter()
            .filter_map(|node| {
                let key = (node.id, node.kind.texture_asset_input()? as u32);
                map.get(&key).copied().map(|edge| (key, edge))
            })
            .collect();
        if texture_inputs.is_empty() {
            return map;
        }
        let nodes: HashMap<_, _> = self.nodes.iter().map(|node| (node.id, node)).collect();
        let stale = |mut edge: SgEdge| -> bool {
            for _ in 0..nodes.len() {
                let Some(node) = nodes.get(&edge.from_node) else {
                    return false;
                };
                if !matches!(node.kind, SgNodeKind::Reroute) {
                    return node
                        .kind
                        .outputs()
                        .get(edge.from_port as usize)
                        .is_some_and(|ty| !ty.is_resource());
                }
                let Some(next) = map.get(&(node.id, 0)) else {
                    return true; // An open reroute is equivalent to an unconnected optional pin.
                };
                edge = *next;
            }
            false // Preserve cycles for the ordinary graph diagnostic.
        };
        let removed: Vec<_> = texture_inputs
            .into_iter()
            .filter_map(|(key, edge)| stale(edge).then_some(key))
            .collect();
        for key in removed {
            map.remove(&key);
        }
        map
    }

    /// Стабильный свободный id узла.
    pub fn free_node_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }

    /// Нужна ли декларация sg_params (SG8): узлы-параметры или константы в
    /// uniform-странице (SG17a).
    pub fn params_use(&self) -> bool {
        self.nodes
            .iter()
            .chain(self.subgraphs.iter().flat_map(|group| &group.nodes))
            .any(|n| {
                matches!(
                    n.kind,
                    SgNodeKind::ParamScalar { .. }
                        | SgNodeKind::ParamInt { .. }
                        | SgNodeKind::ParamBool { .. }
                        | SgNodeKind::ParamVec2 { .. }
                        | SgNodeKind::ParamVec3 { .. }
                        | SgNodeKind::ParamColor { .. }
                        | SgNodeKind::ParamTexture { .. }
                        | SgNodeKind::TextureAssetParameter { .. }
                        | SgNodeKind::TextureArrayParameter { .. }
                        | SgNodeKind::ConstantScalar { .. }
                        | SgNodeKind::ConstantColor { .. }
                        | SgNodeKind::ConstantVec2 { .. }
                )
            })
    }
}

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum SgError {
    /// Цикл в графе — кодогенерация невозможна.
    Cycle { node: u64 },
    /// Тип входа не согласован с доминирующим типом ноды.
    TypeMismatch {
        node: u64,
        port: String,
        want: SgType,
        got: SgType,
    },
    /// Ребро ссылается на несуществующий узел или порт.
    BadEdge { edge: SgEdge },
    /// Выходных нод не ровно одна.
    OutputCount { found: usize },
    /// NaN/бесконечность в константе — YAML их допускает, WGSL нет.
    BadConstant { node: u64 },
    /// Узел NamedConst (SG22e) ссылается на имя вне ShaderGraph::consts
    /// (или константа удалена) — эмиссия невозможна.
    UnknownConst { node: u64, name: String },
    /// Секция params некорректна: дубль имени, превышен лимит, NaN-дефолт.
    BadParams { reason: String },
    /// Узел-параметр ссылается на неописанное имя или не тот тип.
    BadParam {
        node: u64,
        name: String,
        reason: String,
    },
    /// Кастомный интерполятор (SG27g): имя не является валидным
    /// ASCII-идентификатором WGSL.
    BadVaryingName { node: u64, name: String },
    /// VaryingIn без пары VaryingOut с тем же именем (SG27g).
    UnknownVarying { node: u64, name: String },
    /// Бюджет кастомных интерполяторов исчерпан: максимум 8 слотов
    /// (location 8..15) и 36 компонент inter-stage (из 60 занято 24).
    VaryingBudget { node: u64, reason: String },
    /// Узел тела Loop потребляется снаружи цикла (SG12): тело эмитится
    /// внутри for-блока — внешний читатель видел бы let вне скоупа.
    LoopBodyLeak { node: u64, loop_node: u64 },
    /// Выход index цикла прочитан вне тела этого цикла (SG12): индекс
    /// существует только внутри for-блока.
    LoopIndexLeak { node: u64, loop_node: u64 },
    /// Feedback-выход prev канала (SG25) прочитан вне тела цикла: prev-let
    /// живёт внутри for-блока — значение прошлой итерации снаружи это out.
    LoopPrevLeak { node: u64, loop_node: u64 },
    /// Выход out канала прочитан из тела своего цикла (в т.ч. из тела цикла,
    /// вложенного в него, SG12-v2): out-лет объявляется ПОСЛЕ for-блока.
    LoopOutLeak { node: u64, loop_node: u64 },
    /// Repeat-зона не образует корректную пару Input/Output или половины
    /// имеют разную форму. До понижения кодоген эти ноды не исполняет.
    BadRepeat { node: u64, reason: String },
    /// Свизл (SG13c): маска не из xyzw / длиннее 4 / компонента за шириной
    /// входа.
    BadSwizzle {
        node: u64,
        mask: String,
        reason: String,
    },
    /// Нода недоступна в классе графа (SG15): compute-шаблон не биндит
    /// фрагментные ресурсы (и наоборот), производные в compute запрещены.
    NodeKindForbidden { node: u64, reason: String },
    /// Вызов функции (SG19): .gsf не найден по (uid, путь).
    FnMissing { node: u64, path: String },
    /// Цикл в цепочке вызовов функций (SG19): функция вызывает сама себя.
    FnCycle { path: String },
    /// Функция некорректна (SG19): нет FunctionOutput, параметры внутри
    /// функции, вызов вне surface-корня и т.п.
    BadFunction { node: u64, reason: String },
    /// У класса графа нет шаблона (SG24a): Function — эмиссия через
    /// FunctionCall, Free — через `free_source`. Ошибка вместо паники:
    /// класс приходит из ассета, а не из кода.
    NoTemplate { kind: SgKind, reason: String },
    /// Ветвление (if/else) некорректно: не скалярный bool в cond, bool/
    /// матрица/handle в then/else, несколько выходов и т.п. V1-ограничения
    /// фиксируются здесь, а не мусорным WGSL для naga.
    BadBranch { node: u64, reason: String },
    /// Значение, вычисленное внутри ветки if/else, прочитано вне её
    /// (или вне вложенной области): его `let`/`var` живёт только в блоке.
    BranchBodyLeak { node: u64, branch_node: u64 },
    /// В ветке с неоднородным условием недопустим узел: неявный
    /// `textureSample`/Bias, производные `dpdx/dpdy/fwidth`, барьер compute —
    /// naga 30 не проверяет uniformity, это делает кодоген. Сюда же —
    /// сайд-эффекты, которые V1-ветвление не поддерживает.
    BranchFlowForbidden {
        node: u64,
        branch_node: u64,
        reason: String,
    },
}

impl fmt::Display for SgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SgError::Cycle { node } => write!(f, "цикл в графе через узел {node}"),
            SgError::TypeMismatch {
                node,
                port,
                want,
                got,
            } => {
                write!(
                    f,
                    "узел {node}, вход «{port}»: ожидается {want}, приходит {got}"
                )
            }
            SgError::BadEdge { edge } => write!(
                f,
                "ребро {:#x}.{} → {:#x}.{} ведёт в никуда",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port
            ),
            SgError::OutputCount { found } => {
                write!(
                    f,
                    "выходных нод (по классу графа) должно быть ровно одна, найдено {found}"
                )
            }
            SgError::BadConstant { node } => {
                write!(f, "узел {node}: константа NaN/∞ недопустима")
            }
            SgError::UnknownConst { node, name } => {
                write!(
                    f,
                    "узел {node}: константы «{name}» нет в графе — добавь её в Blackboard \
                     или удали ноду"
                )
            }
            SgError::BadParams { reason } => write!(f, "параметры графа: {reason}"),
            SgError::BadParam { node, name, reason } => {
                write!(f, "узел {node}: параметр «{name}»: {reason}")
            }
            SgError::BadVaryingName { node, name } => {
                write!(
                    f,
                    "узел {node}: имя интерполятора «{name}» не является                      ASCII-идентификатором WGSL (a-z, 0-9, _; начало — буква/подчёркивание)"
                )
            }
            SgError::UnknownVarying { node, name } => {
                write!(
                    f,
                    "узел {node}: интерполятора «{name}» нет на вершинной стадии —                      добавь парную ноду «Интерполятор → {name}»"
                )
            }
            SgError::VaryingBudget { node, reason } => {
                write!(f, "узел {node}: интерполяторы: {reason}")
            }
            SgError::LoopBodyLeak { node, loop_node } => write!(
                f,
                "узел {node} из тела цикла {loop_node} используется снаружи цикла — \
                 продублируй ноду для внешнего потребителя"
            ),
            SgError::LoopIndexLeak { node, loop_node } => write!(
                f,
                "узел {node} читает index цикла {loop_node} вне его тела — \
                 index доступен только нодам тела"
            ),
            SgError::LoopPrevLeak { node, loop_node } => write!(
                f,
                "узел {node} читает prev цикла {loop_node} вне его тела — \
                 значение прошлой итерации снаружи это выход out"
            ),
            SgError::LoopOutLeak { node, loop_node } => write!(
                f,
                "узел {node} из тела цикла {loop_node} читает его выход out — \
                 out существует только после for-блока (внутри тела берите prev)"
            ),
            SgError::BadRepeat { node, reason } => {
                write!(f, "узел {node}: Repeat-зона: {reason}")
            }
            SgError::BadSwizzle { node, mask, reason } => {
                write!(f, "узел {node}: свизл «{mask}»: {reason}")
            }
            SgError::NodeKindForbidden { node, reason } => {
                write!(f, "узел {node}: {reason}")
            }
            SgError::FnMissing { node, path } => {
                write!(f, "узел {node}: функция не найдена: {path}")
            }
            SgError::FnCycle { path } => {
                write!(f, "цикл вызовов функций через {path}")
            }
            SgError::BadFunction { node, reason } => {
                write!(f, "узел {node}: функция: {reason}")
            }
            SgError::NoTemplate { kind, reason } => write!(f, "класс {kind:?}: {reason}"),
            SgError::BadBranch { node, reason } => {
                write!(f, "ветвление (узел {node}): {reason}")
            }
            SgError::BranchBodyLeak { node, branch_node } => write!(
                f,
                "узел {node} вычислен внутри ветки узла {branch_node} и прочитан снаружи — перенеси вычисление до ветвления или внутрь той же ветки"
            ),
            SgError::BranchFlowForbidden {
                node,
                branch_node,
                reason,
            } => write!(f, "узел {node} в ветке узла {branch_node}: {reason}"),
        }
    }
}

impl std::error::Error for SgError {}

// ─── Кодогенерация ───────────────────────────────────────────────────────

/// Источник графов-функций (SG19): кодоген резолвит ноду FunctionCall по
/// (uid, путь) к телу .gsf. Мир реализует по своим картам; импортёр и
/// тесты — по локальным таблицам. [`NoFnSource`] — «функций нет».
pub trait SgFnSource {
    fn resolve_fn(&self, uid: u64, path: &str) -> Option<&ShaderGraph>;
}

/// Пустой источник: любой вызов даёт [`SgError::FnMissing`].
pub struct NoFnSource;
impl SgFnSource for NoFnSource {
    fn resolve_fn(&self, _uid: u64, _path: &str) -> Option<&ShaderGraph> {
        None
    }
}

/// Карта «(uid, путь) → граф» — реализация [`SgFnSource`] для тестов,
/// импортёра и панели (владеет графами).
pub struct FnMap(pub HashMap<(u64, String), ShaderGraph>);
impl SgFnSource for FnMap {
    fn resolve_fn(&self, uid: u64, path: &str) -> Option<&ShaderGraph> {
        self.0.get(&(uid, path.to_string()))
    }
}

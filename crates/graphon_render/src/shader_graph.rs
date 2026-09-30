//! Шейдер-графы (этап SG1) — модель узлов, кодогенерация WGSL, формат .gsg.
//!
//! Граф — чистый dataflow-DAG (пул-модель, без exec-линий): рёбра несут
//! значения, вычисление идёт от выхода [`SgNodeKind::SurfaceOutput`] назад.
//! Кодогенерация — сшивка выражений: каждая достижимая нода даёт `let
//! sg{id}_{порт} = …;` в топологическом порядке, блок между маркерами
//! `%SG_BEGIN%`/`%SG_END%` в mesh.wgsl заменяется на сгенерированный.
//! Пустой граф регенерирует семантику дефолтного пути (тот же набор
//! переменных sg_albedo/sg_rough/sg_metal/sg_emissive).
//!
//! Файл .gsg — YAML (serde_yaml_ng, канонический писатель как у .ges):
//! узел несёт `kind` (внутренний тег enum) + собственные параметры,
//! рёбра — ссылки (узел, порт). Порты нумеруются с 0.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// Версия формата .gsg (несовместимые правки модели — инкремент).
pub const SG_VERSION: u32 = 1;

/// Маркеры заменяемого блока поверхности в mesh.wgsl.
pub const SG_BEGIN: &str = "//%SG_BEGIN%";
pub const SG_END: &str = "//%SG_END%";

/// Эпилог surface-блока (SG7b): tangent-space нормаль графа → мир через
/// screen-space TBN (cotangent frame по производным мировой позиции и UV).
/// Читает sg_normal (порт normal выхода; (0,0,1) — «карты нет»), пишет
/// n_view — его код ниже маркеров ждёт так же, как раньше ждала строка с
/// in.normal. Эпилог в шаблоне не живёт: дефолтный пайплайн (без графа)
/// компилирует mesh.wgsl как есть, а генератор дописывает его в блок.
/// select, не ветвление — dpdx обязаны быть в uniform control flow.
pub const SURFACE_EPILOGUE: &str = concat!(
    "    // Нормаль графа (SG7b): screen-space TBN; (0,0,1) — бит-в-бит геометрия.\n",
    "    let sg_t1 = dpdx(in.world);\n",
    "    let sg_t2 = dpdy(in.world);\n",
    "    let sg_u1 = dpdx(in.uv);\n",
    "    let sg_u2 = dpdy(in.uv);\n",
    "    let sg_tan = normalize(sg_t1 * sg_u2.y - sg_t2 * sg_u1.y);\n",
    "    let sg_bit = normalize(sg_t2 * sg_u1.x - sg_t1 * sg_u2.x);\n",
    "    let sg_n_world = normalize(sg_tan * sg_normal.x + sg_bit * sg_normal.y + in.normal * sg_normal.z);\n",
    "    let sg_n = select(in.normal, sg_n_world, any(sg_normal != vec3f(0.0, 0.0, 1.0)));\n",
    "    let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;\n",
);

/// Базовый исходник object-шейдера — шаблон кодогенерации surface-графов
/// (вариант пайплайна = mesh.wgsl с заменённым блоком между маркерами).
pub const MESH_WGSL: &str = include_str!("../../../shaders/mesh.wgsl");
/// Шаблон forward-пасса стекла (графы [`SgKind::Glass`], SG3).
pub const GLASS_WGSL: &str = include_str!("../../../shaders/glass.wgsl");
/// Шаблон пост-пасса (графы [`SgKind::Post`], SG4).
pub const POST_WGSL: &str = include_str!("../../../shaders/post_graph.wgsl");

/// Шаблон под класс графа: исходник + имена финальных переменных,
/// которые блок обязан определить (их читает код после маркеров).
pub fn template_for(kind: SgKind) -> (&'static str, &'static [&'static str]) {
    match kind {
        SgKind::Surface => (
            MESH_WGSL,
            &["sg_albedo", "sg_rough", "sg_metal", "sg_emissive", "sg_normal"],
        ),
        SgKind::Glass => (GLASS_WGSL, &["sg_glass_color"]),
        SgKind::Post => (POST_WGSL, &["sg_color"]),
    }
}

// ─── Типы портов ─────────────────────────────────────────────────────────

/// Тип значения на порту. Скаляр на векторном входе сплатится.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SgType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
}

impl SgType {
    pub fn wgsl_name(self) -> &'static str {
        match self {
            SgType::Scalar => "f32",
            SgType::Vec2 => "vec2f",
            SgType::Vec3 => "vec3f",
            SgType::Vec4 => "vec4f",
        }
    }

    /// Число компонент (ширина) — по ней выбирается доминирующий тип.
    pub fn width(self) -> usize {
        match self {
            SgType::Scalar => 1,
            SgType::Vec2 => 2,
            SgType::Vec3 => 3,
            SgType::Vec4 => 4,
        }
    }

    fn from_width(w: usize) -> SgType {
        match w {
            1 => SgType::Scalar,
            2 => SgType::Vec2,
            3 => SgType::Vec3,
            _ => SgType::Vec4,
        }
    }
}

impl fmt::Display for SgType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.wgsl_name())
    }
}

// ─── Модель узлов ────────────────────────────────────────────────────────

/// Класс графа. SG1 реализует только Surface; Glass/Post — SG3/SG4.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SgKind {
    /// Поверхность непрозрачного материала: подмена блока fs_gbuffer.
    #[default]
    Surface,
    /// Forward-пасс стекла (этап SG3, резерв).
    Glass,
    /// Пост-эффект на весь экран (этап SG4, резерв).
    Post,
}

/// Вид ноды. Портовые таблицы — [`SgNodeKind::inputs`]/[`SgNodeKind::outputs`].
/// Clone без Copy: ConstantTexture несёт путь (String).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SgNodeKind {
    // ── Входы фрагмента ──
    /// UV меша (in.uv).
    Uv,
    /// Мировая позиция (in.world).
    WorldPos,
    /// Мировая нормаль (in.normal).
    Normal,
    /// Время сцены в секундах (frame.params.x).
    Time,
    /// Базовый альбедо материала (object.albedo.rgb).
    ObjectAlbedo,
    /// Шероховатость материала (object.params.x).
    ObjectRoughness,
    /// Металличность материала (object.params.y).
    ObjectMetalness,
    /// Интенсивность свечения материала (object.params.z).
    ObjectEmissive,

    // ── Текстуры ──
    /// Сэмпл альбедо-слоя материала (object.info.w). Вход uv по умолчанию —
    /// UV меша; выходы rgb (vec3, линейный после sRGB-декода) и alpha.
    SampleTexture,
    /// Текстура по пути ассета (SG7a): при сборке кадра `World::extract`
    /// переписывает ноду в [`SgNodeKind::BakedTexture`] — слой библиотеки
    /// становится константой WGSL. Ключ — как у материалов
    /// («assets/textures/x.png»); нет в библиотеке — белый слой 0.
    ConstantTexture {
        path: String,
    },
    /// Запечённая текстура (SG7a, внутренняя): результат запекания
    /// ConstantTexture; в .gsg не пишется, слой — константа в WGSL, поэтому
    /// входит в хэш графа (смена слоя = перекомпиляция варианта).
    BakedTexture {
        layer: u32,
    },
    /// Нормал-карта из слоя материала (SG7b): сэмпл + приближённая поправка
    /// pow(1/2.2) против sRGB-декода массива; выход — tangent-space нормаль
    /// [-1,1] на порт normal выхода поверхности.
    SampleNormal,
    /// Цвет кадра пост-пасса (SG4): сэмпл входного HDR. Вход uv —
    /// экранные текстурные координаты.
    SceneColor,
    /// Линейная view-глубина пост-пасса (SG4): загрузка g_depth + линейзация.
    SceneDepth,

    // ── Константы (запекаются в WGSL) ──
    ConstantScalar {
        value: f32,
    },
    ConstantColor {
        value: [f32; 3],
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

    // ── Унарные (тип = тип входа, любой) ──
    OneMinus,
    Saturate,
    Abs,
    Fract,
    Floor,
    Sin,

    // ── Сборка/разбор векторов ──
    /// vec2 → два скаляра x, y (компоненты UV).
    SplitVec2,
    /// vec3 → три скаляра x, y, z.
    SplitVec3,
    /// Три скаляра → vec3.
    CombineVec3,

    // ── Выход (ровно одна нода на граф, класс по kind графа) ──
    SurfaceOutput,
    /// Цвет стекла (SG3): tint умножается на смесь преломления/отражения.
    GlassOutput,
    /// Цвет кадра после эффекта (SG4).
    PostOutput,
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

impl SgNodeKind {
    /// Отображаемое имя (палитра редактора, SG6).
    pub fn title(&self) -> &'static str {
        match self {
            SgNodeKind::Uv => "UV",
            SgNodeKind::WorldPos => "Позиция (мир)",
            SgNodeKind::Normal => "Нормаль",
            SgNodeKind::Time => "Время",
            SgNodeKind::ObjectAlbedo => "Цвет материала",
            SgNodeKind::ObjectRoughness => "Шероховатость материала",
            SgNodeKind::ObjectMetalness => "Металличность материала",
            SgNodeKind::ObjectEmissive => "Свечение материала",
            SgNodeKind::SampleTexture => "Образец текстуры",
            SgNodeKind::ConstantTexture { .. } => "Текстура (путь)",
            SgNodeKind::BakedTexture { .. } => "Текстура (слой)",
            SgNodeKind::SampleNormal => "Нормал-карта",
            SgNodeKind::SceneColor => "Цвет кадра",
            SgNodeKind::SceneDepth => "Глубина (линейная)",
            SgNodeKind::ConstantScalar { .. } => "Число",
            SgNodeKind::ConstantColor { .. } => "Цвет",
            SgNodeKind::Add => "Сложить",
            SgNodeKind::Subtract => "Вычесть",
            SgNodeKind::Multiply => "Умножить",
            SgNodeKind::Divide => "Разделить",
            SgNodeKind::Min => "Минимум",
            SgNodeKind::Max => "Максимум",
            SgNodeKind::Power => "Степень",
            SgNodeKind::Lerp => "Смешать",
            SgNodeKind::SmoothStep => "SmoothStep",
            SgNodeKind::Remap => "Перевести диапазон",
            SgNodeKind::OneMinus => "1 − x",
            SgNodeKind::Saturate => "Saturate",
            SgNodeKind::Abs => "Модуль",
            SgNodeKind::Fract => "Дробная часть",
            SgNodeKind::Floor => "Пол",
            SgNodeKind::Sin => "Синус",
            SgNodeKind::SplitVec2 => "Разобрать vec2",
            SgNodeKind::SplitVec3 => "Разобрать vec3",
            SgNodeKind::CombineVec3 => "Собрать vec3",
            SgNodeKind::SurfaceOutput => "Поверхность (выход)",
            SgNodeKind::GlassOutput => "Стекло (выход)",
            SgNodeKind::PostOutput => "Пост (выход)",
        }
    }

    /// Входные порты. У каждого есть значение по умолчанию — граф без
    /// подключений валиден и регенерирует дефолтную поверхность.
    pub fn inputs(&self) -> &'static [SgPort] {
        const UV: &[SgPort] = &[];
        const SCALAR_IN: &[SgPort] = &[SgPort {
            name: "x",
            ty: SgType::Scalar,
            default: "0.0",
        }];
        const VEC3_IN: &[SgPort] = &[SgPort {
            name: "x",
            ty: SgType::Vec3,
            default: "vec3f(0.0)",
        }];
        match self {
            SgNodeKind::SampleTexture
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. }
            | SgNodeKind::SampleNormal => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SceneColor | SgNodeKind::SceneDepth => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max => &[
                SgPort { name: "a", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "b", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::Power => &[
                SgPort { name: "base", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "exp", ty: SgType::Scalar, default: "2.0" },
            ],
            SgNodeKind::Lerp => &[
                SgPort { name: "a", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "b", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "t", ty: SgType::Scalar, default: "0.5" },
            ],
            SgNodeKind::SmoothStep => &[
                SgPort { name: "edge0", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "edge1", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "x", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::Remap => &[
                SgPort { name: "x", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "in_min", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "in_max", ty: SgType::Scalar, default: "1.0" },
                SgPort { name: "out_min", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "out_max", ty: SgType::Scalar, default: "1.0" },
            ],
            SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin => SCALAR_IN,
            SgNodeKind::SplitVec2 => &[SgPort {
                name: "v",
                ty: SgType::Vec2,
                default: "vec2f(0.0)",
            }],
            SgNodeKind::SplitVec3 => VEC3_IN,
            SgNodeKind::CombineVec3 => &[
                SgPort { name: "x", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "y", ty: SgType::Scalar, default: "0.0" },
                SgPort { name: "z", ty: SgType::Scalar, default: "0.0" },
            ],
            SgNodeKind::SurfaceOutput => &[
                SgPort { name: "base_color", ty: SgType::Vec3, default: "object.albedo.rgb" },
                SgPort { name: "roughness", ty: SgType::Scalar, default: "object.params.x" },
                SgPort { name: "metallic", ty: SgType::Scalar, default: "object.params.y" },
                // Особый случай: дефолт ссылается на уже сгенерированный
                // sg_albedo (эмитится строкой раньше) — семантика дефолтного
                // пути «albedo × интенсивность» сохраняется.
                SgPort { name: "emissive", ty: SgType::Vec3, default: "sg_albedo * object.params.z" },
                // Нормал-карта (SG7b): tangent-space, (0,0,1) — геометрическая
                // нормаль (epilogue select возвращает бит-в-бит прежний путь).
                SgPort { name: "normal", ty: SgType::Vec3, default: "vec3f(0.0, 0.0, 1.0)" },
            ],
            SgNodeKind::GlassOutput => &[SgPort {
                name: "tint",
                ty: SgType::Vec3,
                default: "vec3f(1.0)",
            }],
            SgNodeKind::PostOutput => &[SgPort {
                name: "color",
                ty: SgType::Vec3,
                default: "textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb",
            }],
            _ => &[],
        }
    }

    /// Типы выходных портов по индексу.
    pub fn outputs(&self) -> &'static [SgType] {        match self {
            SgNodeKind::Uv => &[SgType::Vec2],
            SgNodeKind::WorldPos | SgNodeKind::Normal | SgNodeKind::ObjectAlbedo => &[SgType::Vec3],
            SgNodeKind::Time
            | SgNodeKind::ObjectRoughness
            | SgNodeKind::ObjectMetalness
            | SgNodeKind::ObjectEmissive => &[SgType::Scalar],
            SgNodeKind::SampleTexture
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. } => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::SampleNormal => &[SgType::Vec3],
            SgNodeKind::SceneColor => &[SgType::Vec3],
            // Линейная глубина — скаляр (полиморфная арифметика с ней
            // доминируется правильно, без «везения» vec*scalar).
            SgNodeKind::SceneDepth => &[SgType::Scalar],
            SgNodeKind::SplitVec2 => &[SgType::Scalar, SgType::Scalar],
            SgNodeKind::SplitVec3 => &[SgType::Scalar, SgType::Scalar, SgType::Scalar],
            SgNodeKind::CombineVec3 => &[SgType::Vec3],
            SgNodeKind::ConstantScalar { .. } => &[],
            SgNodeKind::ConstantColor { .. } => &[],
            SgNodeKind::SurfaceOutput => &[],
            SgNodeKind::GlassOutput => &[],
            SgNodeKind::PostOutput => &[],
            // Арифметика и унарные — полиморфные, тип выводится при генерации.
            _ => &[SgType::Scalar],
        }
    }

    /// Число выходов для валидации рёбер: константы имеют один «виртуальный»
    /// выход (инлайнятся литералом, без let — потому outputs() пуст).
    pub fn output_count(&self) -> usize {
        match self {
            SgNodeKind::ConstantScalar { .. } | SgNodeKind::ConstantColor { .. } => 1,
            _ => self.outputs().len(),
        }
    }

    /// WGSL-выражение ноды с подставленными выражениями входов.
    /// Возвращает None для узлов без выходов (SurfaceOutput).
    fn expr(&self, ins: &[String], out: usize) -> String {
        match self {
            SgNodeKind::Uv => "in.uv".into(),
            SgNodeKind::WorldPos => "in.world".into(),
            SgNodeKind::Normal => "in.normal".into(),
            SgNodeKind::Time => "frame.params.x".into(),
            SgNodeKind::ObjectAlbedo => "object.albedo.rgb".into(),
            SgNodeKind::ObjectRoughness => "object.params.x".into(),
            SgNodeKind::ObjectMetalness => "object.params.y".into(),
            SgNodeKind::ObjectEmissive => "object.params.z".into(),
            SgNodeKind::SampleTexture
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. } => {
                // Слой: у SampleTexture — материал (info.w); запечённая —
                // константа; незапечённый ConstantTexture (панель/тесты до
                // extract) — белый слой 0.
                let layer = match self {
                    SgNodeKind::SampleTexture => "i32(object.info.w + 0.5)".to_string(),
                    SgNodeKind::BakedTexture { layer } => format!("{layer}"),
                    _ => "0".to_string(),
                };
                let sample = format!(
                    "textureSample(material_tex, material_sampler, {}, {layer})",
                    ins[0]
                );
                match out {
                    0 => format!("{sample}.rgb"),
                    _ => format!("{sample}.a"),
                }
            }
            SgNodeKind::SampleNormal => {
                // Массив sRGB: декод уже съел гамму — pow(1/2.2) возвращает
                // закодированный байт, *2−1 → tangent-space [-1,1].
                format!(
                    "normalize(pow(textureSample(material_tex, material_sampler, {}, i32(object.info.w + 0.5)).rgb, vec3f(0.4545454545454545)) * 2.0 - vec3f(1.0))",
                    ins[0]
                )
            }
            SgNodeKind::SceneColor => format!(
                "textureSampleLevel(scene_color, linear_sampler, {}, 0.0).rgb",
                ins[0]
            ),
            SgNodeKind::SceneDepth => format!(
                "linear_depth(textureLoad(g_depth, vec2i({} * vec2f(textureDimensions(g_depth))), 0))",
                ins[0]
            ),
            SgNodeKind::ConstantScalar { value } => fmt_f32(*value),
            SgNodeKind::ConstantColor { value } => format!(
                "vec3f({}, {}, {})",
                fmt_f32(value[0]),
                fmt_f32(value[1]),
                fmt_f32(value[2])
            ),
            SgNodeKind::Add => format!("({} + {})", ins[0], ins[1]),
            SgNodeKind::Subtract => format!("({} - {})", ins[0], ins[1]),
            SgNodeKind::Multiply => format!("({} * {})", ins[0], ins[1]),
            SgNodeKind::Divide => format!("({} / {})", ins[0], ins[1]),
            SgNodeKind::Min => format!("min({}, {})", ins[0], ins[1]),
            SgNodeKind::Max => format!("max({}, {})", ins[0], ins[1]),
            SgNodeKind::Power => format!("pow({}, {})", ins[0], ins[1]),
            SgNodeKind::Lerp => format!("mix({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::SmoothStep => format!("smoothstep({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Remap => format!(
                "(({} - {}) / max({} - {}, 1e-5)) * ({} - {}) + {}",
                ins[0], ins[1], ins[2], ins[1], ins[4], ins[3], ins[3]
            ),
            SgNodeKind::OneMinus => format!("(1.0 - {})", ins[0]),
            SgNodeKind::Saturate => format!("saturate({})", ins[0]),
            SgNodeKind::Abs => format!("abs({})", ins[0]),
            SgNodeKind::Fract => format!("fract({})", ins[0]),
            SgNodeKind::Floor => format!("floor({})", ins[0]),
            SgNodeKind::Sin => format!("sin({})", ins[0]),
            SgNodeKind::SplitVec2 => format!("{}.{}", ins[0], ["x", "y"][out]),
            SgNodeKind::SplitVec3 => format!("{}.{}", ins[0], ["x", "y", "z"][out]),
            SgNodeKind::CombineVec3 => format!("vec3f({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::SurfaceOutput => String::new(),
            SgNodeKind::GlassOutput => String::new(),
            SgNodeKind::PostOutput => String::new(),
        }
    }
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
}

/// Ребро: выход (узел, порт) → вход (узел, порт). На вход — не более одного.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SgEdge {
    pub from_node: u64,
    pub from_port: u32,
    pub to_node: u64,
    pub to_port: u32,
}

/// Шейдер-граф как ассет .gsg.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderGraph {
    pub version: u32,
    pub kind: SgKind,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub nodes: Vec<SgNode>,
    #[serde(default)]
    pub edges: Vec<SgEdge>,
}

impl ShaderGraph {
    /// Пустой surface-граф: один выход без подключений — все входы по
    /// умолчанию, генерирует дефолтную поверхность.
    pub fn new_surface(name: &str) -> Self {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: name.to_string(),
            nodes: vec![SgNode {
                id: 1,
                pos: [360.0, 160.0],
                kind: SgNodeKind::SurfaceOutput,
            }],
            edges: Vec::new(),
        }
    }

    /// Каноническая запись .gsg (узлы по id, рёбра по назначению) —
    /// byte-stable диффы в git, как у .ges.
    pub fn to_gsg_string(&self) -> Result<String, serde_yaml_ng::Error> {
        let mut g = self.clone();
        g.canonicalize();
        serde_yaml_ng::to_string(&g)
    }

    pub fn from_gsg_str(s: &str) -> Result<Self, serde_yaml_ng::Error> {
        serde_yaml_ng::from_str(s)
    }

    /// Канонизация: узлы по возрастанию id, рёбра по (to_node, to_port).
    pub fn canonicalize(&mut self) {
        self.nodes.sort_by_key(|n| n.id);
        self.edges
            .sort_by_key(|e| (e.to_node, e.to_port, e.from_node, e.from_port));
    }

    fn node(&self, id: u64) -> Option<&SgNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    /// Входящие рёбра: (узел, порт) → источник.
    fn incoming(&self) -> HashMap<(u64, u32), SgEdge> {
        let mut map = HashMap::new();
        for e in &self.edges {
            map.insert((e.to_node, e.to_port), *e);
        }
        map
    }

    /// Стабильный свободный id узла.
    pub fn free_node_id(&self) -> u64 {
        self.nodes.iter().map(|n| n.id).max().unwrap_or(0) + 1
    }
}

// ─── Ошибки ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub enum SgError {
    /// Цикл в графе — кодогенерация невозможна.
    Cycle { node: u64 },
    /// Тип входа не согласован с доминирующим типом ноды.
    TypeMismatch { node: u64, port: &'static str, want: SgType, got: SgType },
    /// Ребро ссылается на несуществующий узел или порт.
    BadEdge { edge: SgEdge },
    /// Выходных нод не ровно одна.
    OutputCount { found: usize },
    /// NaN/бесконечность в константе — YAML их допускает, WGSL нет.
    BadConstant { node: u64 },
}

impl fmt::Display for SgError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SgError::Cycle { node } => write!(f, "цикл в графе через узел {node}"),
            SgError::TypeMismatch { node, port, want, got } => {
                write!(f, "узел {node}, вход «{port}»: ожидается {want}, приходит {got}")
            }
            SgError::BadEdge { edge } => write!(
                f,
                "ребро {:#x}.{} → {:#x}.{} ведёт в никуда",
                edge.from_node, edge.from_port, edge.to_node, edge.to_port
            ),
            SgError::OutputCount { found } => {
                write!(f, "выходных нод (по классу графа) должно быть ровно одна, найдено {found}")
            }
            SgError::BadConstant { node } => {
                write!(f, "узел {node}: константа NaN/∞ недопустима")
            }
        }
    }
}

impl std::error::Error for SgError {}

// ─── Кодогенерация ───────────────────────────────────────────────────────

/// Человекочитаемое имя f32 для WGSL-литерала («3» → «3.0»).
fn fmt_f32(v: f32) -> String {
    if !v.is_finite() {
        return format!("{v:?}");
    }
    let s = format!("{v}");
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        s
    } else {
        format!("{s}.0")
    }
}

/// Слат скаляра к векторному типу: WGSL не плюёт типы в `+`/`-` сам.
fn splat(expr: &str, from: SgType, to: SgType) -> String {
    if from == to {
        return expr.to_string();
    }
    format!("{}({})", to.wgsl_name(), expr)
}

/// Полный исходник фрагментного модуля: базовый текст mesh.wgsl с заменённым
/// блоком поверхности. `None` — источник без изменений (быстрый путь).
pub fn fragment_source(base: &str, graph: Option<&ShaderGraph>) -> Result<String, SgError> {
    match graph {
        None => Ok(base.to_string()),
        Some(g) => generate_fragment(base, g),
    }
}

fn generate_fragment(base: &str, graph: &ShaderGraph) -> Result<String, SgError> {
    let begin = base
        .find(SG_BEGIN)
        .expect("mesh.wgsl: нет маркера %SG_BEGIN%");
    let end = base
        .find(SG_END)
        .expect("mesh.wgsl: нет маркера %SG_END%");
    assert!(begin < end, "mesh.wgsl: маркеры %SG_*% перепутаны");

    let block = surface_block(graph)?;
    let mut out = String::with_capacity(base.len() + block.len());
    out.push_str(&base[..begin]);
    out.push_str(&block);
    out.push_str(&base[end + SG_END.len()..]);
    Ok(out)
}

/// Тело блока поверхности: под ним fs_gbuffer ждёт sg_albedo/sg_rough/
/// sg_metal/sg_emissive. Отступ — как у кода fs_gbuffer (4 пробела).
fn surface_block(graph: &ShaderGraph) -> Result<String, SgError> {
    let ctx = Codegen::new(graph)?;
    let mut lines = Vec::new();
    lines.push(format!(
        "    // Шейдер-граф «{}»: {} нод, {} связей (сгенерировано, не правится руками).",
        graph.name,
        ctx.reachable.len(),
        graph.edges.len()
    ));
    // Топологический порядок — готовое множество выбирается по минимальному
    // id: генерация детерминирована при любом порядке узлов в файле.
    let mut emitted = BTreeSet::new();
    let mut ready: BTreeSet<u64> = ctx
        .reachable
        .iter()
        .copied()
        .filter(|&id| ctx.deps_ready(id, &emitted))
        .collect();
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        let node = ctx.node(id);
        for out_port in 0..node.kind.outputs().len() {
            let expr = ctx.out_expr(id, out_port)?;
            lines.push(format!("    let sg{id}_{out_port} = {expr};"));
        }
        emitted.insert(id);
        for dep in ctx.dependents(id) {
            let dep = *dep;
            if ctx.reachable.contains(&dep) && ctx.deps_ready(dep, &emitted) {
                ready.insert(dep);
            }
        }
    }
    // Kahn выдал не всё достижимое множество → остаток зациклен.
    if emitted.len() != ctx.reachable.len() {
        let stuck = ctx
            .reachable
            .iter()
            .find(|id| !emitted.contains(*id))
            .copied()
            .unwrap();
        return Err(SgError::Cycle { node: stuck });
    }
    // Финальные переменные (под маркерами их читает выход шаблона).
    let out_id = ctx.output_id;
    let final_names = template_for(graph.kind).1;
    for (port, name) in ctx.node(out_id).kind.inputs().iter().zip(final_names) {
        let expr = ctx.input_expr(out_id, port)?;
        lines.push(format!("    let {name} = {expr};"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    if graph.kind == SgKind::Surface {
        // Эпилог TBN (SG7b): n_view обязан определить и блок графа, и
        // дефолтное тело шаблона (внутри маркеров).
        s.push_str(SURFACE_EPILOGUE);
    }
    Ok(s)
}

/// Контекст кодогенерации одного графа.
struct Codegen<'g> {
    graph: &'g ShaderGraph,
    nodes: BTreeMap<u64, &'g SgNode>,
    incoming: HashMap<(u64, u32), SgEdge>,
    /// Достижимое множество от выходной ноды (обратный обход).
    reachable: BTreeSet<u64>,
    /// Обратные списки Кана: источник → зависимые узлы.
    dependents: HashMap<u64, Vec<u64>>,
    output_id: u64,
}

impl<'g> Codegen<'g> {
    fn new(graph: &'g ShaderGraph) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        // Выходная нода — по классу графа (Surface/Glass; Post — SG4).
        let out_kind = match graph.kind {
            SgKind::Surface => SgNodeKind::SurfaceOutput,
            SgKind::Glass => SgNodeKind::GlassOutput,
            SgKind::Post => SgNodeKind::PostOutput,
        };
        let output_id = graph
            .nodes
            .iter()
            .filter(|n| std::mem::discriminant(&n.kind) == std::mem::discriminant(&out_kind))
            .map(|n| n.id)
            .collect::<Vec<_>>();
        if output_id.len() != 1 {
            return Err(SgError::OutputCount { found: output_id.len() });
        }
        let output_id = output_id[0];

        let incoming = graph.incoming();
        // Валидность рёбер + достижимость (обратный DFS от выхода).
        let mut reachable = BTreeSet::new();
        let mut stack = vec![output_id];
        while let Some(id) = stack.pop() {
            if !reachable.insert(id) {
                continue;
            }
            let kind = &nodes.get(&id).expect("reachable: узел графа").kind;
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    if nodes.get(&e.from_node).is_none()
                        || (e.from_port as usize) >= nodes[&e.from_node].kind.output_count()
                    {
                        return Err(SgError::BadEdge { edge: *e });
                    }
                    stack.push(e.from_node);
                }
            }
        }

        // Обратные списки для Кана (только по достижимым).
        let mut dependents: HashMap<u64, Vec<u64>> = HashMap::new();
        for &id in &reachable {
            let kind = &nodes[&id].kind;
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    dependents.entry(e.from_node).or_default().push(id);
                }
            }
        }

        // Константы не проходят через out_expr (без let) — конечность
        // проверяем сканом достижимого множества.
        for &id in &reachable {
            match &nodes[&id].kind {
                SgNodeKind::ConstantScalar { value } if !value.is_finite() => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantColor { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                _ => {}
            }
        }

        Ok(Codegen { graph, nodes, incoming, reachable, dependents, output_id })
    }

    fn node(&self, id: u64) -> &'g SgNode {
        *self.nodes.get(&id).expect("node: узел графа")
    }

    /// Зависимости узла (источники подключённых рёбер) в достижимом множестве.
    fn deps_ready(&self, id: u64, done: &BTreeSet<u64>) -> bool {
        let kind = &self.nodes[&id].kind;
        kind.inputs().iter().enumerate().all(|(port_idx, _)| {
            match self.incoming.get(&(id, port_idx as u32)) {
                Some(e) => done.contains(&e.from_node),
                None => true,
            }
        })
    }

    fn dependents(&self, id: u64) -> &[u64] {
        self.dependents.get(&id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Тип выхода (узел, порт) с учётом полиморфных нод.
    fn out_type(&self, id: u64, port: u32) -> SgType {
        let node = self.node(id);
        match &node.kind {
            // Константы: тип из вида (инлайнятся без let).
            SgNodeKind::ConstantScalar { .. } => SgType::Scalar,
            SgNodeKind::ConstantColor { .. } => SgType::Vec3,
            // Полиморфная арифметика/функции: доминирующий тип входов.
            SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max
            | SgNodeKind::Power
            | SgNodeKind::Lerp
            | SgNodeKind::SmoothStep
            | SgNodeKind::Remap
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate() {
                    let t = self.input_type(id, i as u32, p);
                    w = w.max(t.width());
                }
                SgType::from_width(w)
            }
            _ => node.kind.outputs()[port as usize],
        }
    }

    /// Тип значения на входе: подключённого ребра либо порта по умолчанию.
    fn input_type(&self, id: u64, port: u32, decl: &SgPort) -> SgType {
        match self.incoming.get(&(id, port)) {
            Some(e) => self.out_type(e.from_node, e.from_port),
            None => decl.ty,
        }
    }

    /// Выражение источника ребра: константы инлайнятся литералом,
    /// остальные — ссылка на let sg{id}_{порт}.
    fn src_expr(&self, e: SgEdge) -> String {
        match &self.node(e.from_node).kind {
            SgNodeKind::ConstantScalar { value } => fmt_f32(*value),
            SgNodeKind::ConstantColor { value } => format!(
                "vec3f({}, {}, {})",
                fmt_f32(value[0]),
                fmt_f32(value[1]),
                fmt_f32(value[2])
            ),
            _ => format!("sg{}_{}", e.from_node, e.from_port),
        }
    }

    /// Выражение входа: константа-литерал / ссылка на let источника либо
    /// дефолт порта. Для типизированных нод скаляр-источник сплатится до
    /// типа порта; вектор несовместимого типа — ошибка. Полиморфные ноды
    /// сплатятся позже, до доминирующего типа (см. [`Codegen::out_expr`]).
    fn input_expr(&self, id: u64, port: &SgPort) -> Result<String, SgError> {
        let port_idx = self.node(id).kind.inputs().iter().position(|p| p.name == port.name)
            .expect("input_expr: порт есть в таблице") as u32;
        match self.incoming.get(&(id, port_idx)) {
            Some(e) => {
                let src = self.src_expr(*e);
                // Полиморфные ноды принимают любой тип (доминирующий
                // выводится в out_expr); типизированные проверяют строго.
                if self.is_polymorphic(&self.node(id).kind) {
                    return Ok(src);
                }
                let got = self.out_type(e.from_node, e.from_port);
                if got == port.ty {
                    return Ok(src);
                }
                if got == SgType::Scalar && port.ty != SgType::Scalar {
                    return Ok(splat(&src, got, port.ty));
                }
                Err(SgError::TypeMismatch { node: id, port: port.name, want: port.ty, got })
            }
            None => Ok(port.default.to_string()),
        }
    }

    fn is_polymorphic(&self, kind: &SgNodeKind) -> bool {
        matches!(
            kind,
            SgNodeKind::Add
                | SgNodeKind::Subtract
                | SgNodeKind::Multiply
                | SgNodeKind::Divide
                | SgNodeKind::Min
                | SgNodeKind::Max
                | SgNodeKind::Power
                | SgNodeKind::Lerp
                | SgNodeKind::SmoothStep
                | SgNodeKind::Remap
                | SgNodeKind::OneMinus
                | SgNodeKind::Saturate
                | SgNodeKind::Abs
                | SgNodeKind::Fract
                | SgNodeKind::Floor
                | SgNodeKind::Sin
        )
    }

    /// Выражение выхода (узел, порт) с проверкой типов входов.
    fn out_expr(&self, id: u64, out_port: usize) -> Result<String, SgError> {
        let node = self.node(id);
        let poly = self.is_polymorphic(&node.kind);
        let dominant = self.out_type(id, 0);
        let mut ins = Vec::with_capacity(node.kind.inputs().len());
        for p in node.kind.inputs() {
            let expr = self.input_expr(id, p)?;
            // Полиморфные ноды: скаляры сплатятся до доминирующего типа
            // (для + и − WGSL требует совпадения типов; для * и / — безвредно).
            let t = self.input_type(id, self.port_index(id, p.name) as u32, p);
            ins.push(if poly { splat(&expr, t, dominant) } else { expr });
        }
        Ok(node.kind.expr(&ins, out_port))
    }

    fn port_index(&self, id: u64, name: &str) -> usize {
        self.node(id)
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == name)
            .expect("port_index: порт есть в таблице")
    }
}

// ─── Валидация сгенерированного WGSL (naga) ──────────────────────────────

/// Синтаксис + типы сгенерированного модуля. `#import` раскрывается здесь же
/// (как в shader() в resources.rs) — нaga не знает директиву движка.
pub fn validate_wgsl(src: &str) -> Result<(), String> {
    let resolved = crate::resources::resolve_imports(src);
    let module =
        naga::front::wgsl::parse_str(&resolved).map_err(|e| e.emit_to_string(&resolved))?;
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

/// Запекание текстур (SG7a): ноды `ConstantTexture { path }` переписываются
/// в `BakedTexture { layer }` — слой библиотеки текстур становится константой
/// WGSL (новых биндингов нет). Вызывается на клоне графа при сборке кадра
/// (`World::extract`) и при запросе превью; мировая копия остаётся сырой.
/// `resolve` — ключ → слой (None — нет в библиотеке: слой 0, белый).
/// Возвращает ненайденные пути (для warn вызывающего).
pub fn bake_textures(
    graph: &mut ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
) -> Vec<String> {
    let mut missing = Vec::new();
    for n in &mut graph.nodes {
        if let SgNodeKind::ConstantTexture { path } = &mut n.kind {
            match resolve(path) {
                Some(layer) => n.kind = SgNodeKind::BakedTexture { layer },
                None => {
                    missing.push(path.clone());
                    n.kind = SgNodeKind::BakedTexture { layer: 0 };
                }
            }
        }
    }
    missing
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const MESH_WGSL: &str = include_str!("../../../shaders/mesh.wgsl");

    fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
        SgNode { id, pos: [x, y], kind }
    }

    fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
        SgEdge { from_node, from_port, to_node, to_port }
    }

    /// Без графа источник возвращается байт-в-байт (дефолтный путь не трогаем).
    #[test]
    fn no_graph_returns_source_verbatim() {
        assert_eq!(fragment_source(MESH_WGSL, None).unwrap(), MESH_WGSL);
    }

    /// Пустой граф (один выход без связей) генерирует валидный блок:
    /// дефолты портов выхода воспроизводят дефолтную поверхность.
    #[test]
    fn empty_graph_generates_valid_default_surface() {
        let g = ShaderGraph::new_surface("пустой");
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_albedo = object.albedo.rgb;"));
        assert!(src.contains("let sg_rough = object.params.x;"));
        assert!(src.contains("let sg_emissive = sg_albedo * object.params.z;"));
        assert!(!src.contains(SG_BEGIN) && !src.contains(SG_END));
    }

    /// Демо-граф: альбедо = цвет × текстура, roughness = полосы по uv.x,
    /// emissive = пульс времени. Полный модуль парсится и валидируется.
    #[test]
    fn demo_graph_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "демо".into(),
            nodes: vec![
                n(1, 40.0, 40.0, SgNodeKind::ObjectAlbedo),
                n(2, 40.0, 160.0, SgNodeKind::SampleTexture),
                n(3, 260.0, 90.0, SgNodeKind::Multiply),
                n(4, 40.0, 300.0, SgNodeKind::Uv),
                n(13, 200.0, 300.0, SgNodeKind::SplitVec2),
                n(5, 340.0, 300.0, SgNodeKind::Multiply),
                n(6, 200.0, 380.0, SgNodeKind::ConstantScalar { value: 8.0 }),
                n(7, 480.0, 300.0, SgNodeKind::Fract),
                n(8, 620.0, 160.0, SgNodeKind::SurfaceOutput),
                n(9, 40.0, 470.0, SgNodeKind::Time),
                n(10, 200.0, 470.0, SgNodeKind::Sin),
                n(11, 340.0, 470.0, SgNodeKind::Abs),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1), // texture.rgb → multiply.b
                e(4, 0, 13, 0),
                e(13, 0, 5, 0), // uv.x
                e(6, 0, 5, 1),
                e(5, 0, 7, 0),
                e(3, 0, 8, 0),  // base_color
                e(7, 0, 8, 1),  // roughness
                e(9, 0, 10, 0),
                e(10, 0, 11, 0),
                e(11, 0, 8, 3), // emissive
            ],
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        // textureSample попадает в блок, полосы — в roughness, константа —
        // инлайн литералом.
        assert!(src.contains("textureSample(material_tex, material_sampler, in.uv,"));
        assert!(src.contains("let sg_rough = sg7_0;"));
        assert!(src.contains("let sg5_0 = (sg13_0 * 8.0);"));
        assert!(src.contains("let sg7_0 = fract(sg5_0);"));
    }

    /// Ромб (две ноды читают один источник) — let источника один, ссылки оба.
    #[test]
    fn diamond_shares_source_let() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ромб".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::OneMinus),
                n(5, 0.0, 0.0, SgNodeKind::Add),
                n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(3, 0, 4, 0),
                e(3, 0, 5, 0),
                e(4, 0, 5, 1),
                e(5, 0, 6, 0),
            ],
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert_eq!(src.matches("let sg3_0 = ").count(), 1);
        assert!(src.contains("let sg4_0 = (1.0 - sg3_0);"));
        // Константа инлайнится литералом, без собственного let.
        assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(2.0));"));
        assert!(!src.contains("let sg2_0"));
    }

    /// Скаляр сплатится до vec3 при слиянии с вектором (WGSL сам не плюёт).
    #[test]
    fn scalar_is_splatted_to_dominant_vector() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "сплат".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)],
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(0.5));"));
    }

    /// vec3 в скалярный вход roughness — ошибка типов, а не мусорный WGSL.
    #[test]
    fn vector_into_scalar_is_type_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ошибка".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 1)],
        };
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert_eq!(
            err,
            SgError::TypeMismatch { node: 2, port: "roughness", want: SgType::Scalar, got: SgType::Vec3 }
        );
    }

    /// Цикл детектится, а не вешает генератор.
    #[test]
    fn cycle_is_detected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "цикл".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Multiply),
                n(2, 0.0, 0.0, SgNodeKind::Multiply),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 1, 1),
                e(1, 0, 3, 0),
            ],
        };
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert_eq!(err, SgError::Cycle { node: 1 });
    }

    /// Две выходных ноды — ошибка конфигурации.
    #[test]
    fn multiple_outputs_rejected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "двойной".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![],
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::OutputCount { found: 2 }
        );
    }

    /// Ребро в несуществующий узел/порт — BadEdge, не паника.
    #[test]
    fn dangling_edge_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "висячий".into(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
            edges: vec![e(99, 0, 1, 0)],
        };
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert!(matches!(err, SgError::BadEdge { .. }));
    }

    /// NaN-константа отклоняется до генерации.
    #[test]
    fn nan_constant_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "nan".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: f32::NAN }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 1)],
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::BadConstant { node: 1 }
        );
    }

    /// Порядок узлов в файле не влияет на сгенерированный текст.
    #[test]
    fn generation_is_order_independent() {
        let mut g = ShaderGraph::new_surface("порядок");
        g.nodes = vec![
            n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            n(3, 0.0, 0.0, SgNodeKind::Time),
            n(2, 0.0, 0.0, SgNodeKind::Fract),
            n(1, 0.0, 0.0, SgNodeKind::Multiply),
        ];
        g.edges = vec![e(3, 0, 1, 0), e(1, 0, 2, 0), e(2, 0, 5, 1)];
        let mut h = g.clone();
        h.nodes.reverse();
        let a = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        let b = fragment_source(MESH_WGSL, Some(&h)).unwrap();
        assert_eq!(a, b);
        validate_wgsl(&a).unwrap();
    }

    /// Канонический round-trip .gsg: узлы/рёбра/позиции байт-в-байт.
    #[test]
    fn gsg_round_trip_is_canonical() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "round: trip".into(),
            nodes: vec![
                n(7, 12.5, -3.0, SgNodeKind::ConstantColor { value: [1.0, 0.5, 0.25] }),
                n(2, 0.0, 0.0, SgNodeKind::CombineVec3),
                n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(2, 0, 1, 0)],
        };
        let s = g.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&s).unwrap();
        assert_eq!(back.version, SG_VERSION);
        assert_eq!(back.kind, SgKind::Surface);
        assert_eq!(back.nodes.len(), 3);
        assert_eq!(back.edges, g.edges);
        // Канонизация: узлы отсортированы по id.
        let ids: Vec<u64> = back.nodes.iter().map(|n| n.id).collect();
        assert_eq!(ids, vec![1, 2, 7]);
        // Повторная запись — байт-в-байт (стабильные диффы).
        assert_eq!(back.to_gsg_string().unwrap(), s);
    }

    /// YAML-ловушки (строки «on», «1.10», кавычки) не ломают round-trip.
    #[test]
    fn gsg_trap_strings_survive() {
        let mut g = ShaderGraph::new_surface("on");
        g.name = "1.10".into();
        let s = g.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&s).unwrap();
        assert_eq!(back.name, "1.10");
    }

    /// Стекло (SG3): пустой glass-граф валиден на шаблоне glass.wgsl,
    /// дефолт — чистая смесь (sg_glass_color = mix(...) без tint).
    #[test]
    fn glass_graph_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Glass,
            name: "стекло".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
        };
        let src = fragment_source(GLASS_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_glass_color = sg1_0;"));
        // UV доступен и стеклу (этап SG3 добавил uv в VsIn).
        let mut g2 = g.clone();
        g2.nodes.push(n(3, 0.0, 0.0, SgNodeKind::SampleTexture));
        g2.edges = vec![e(3, 0, 2, 0)];
        validate_wgsl(&fragment_source(GLASS_WGSL, Some(&g2)).unwrap()).unwrap();
    }

    /// Surface-выход в glass-графе — не найден: ошибка конфигурации.
    #[test]
    fn wrong_output_kind_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Glass,
            name: "перепутал".into(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
            edges: vec![],
        };
        assert_eq!(
            fragment_source(GLASS_WGSL, Some(&g)).unwrap_err(),
            SgError::OutputCount { found: 0 }
        );
    }

    /// Пост-граф (SG4): пустой — identity-копия входа; с цепочкой узлов —
    /// валидный модуль поверх шаблона post_graph.wgsl.
    #[test]
    fn post_graph_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "пост".into(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::PostOutput)],
            edges: vec![],
        };
        let src = fragment_source(POST_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains(
            "let sg_color = textureSampleLevel(scene_color, linear_sampler, in.uv, 0.0).rgb;"
        ));
        // Пульс яркости: color × (|sin(t)| × 0.3 + 0.7).
        let g2 = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "пульс".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SceneColor),
                n(2, 0.0, 0.0, SgNodeKind::Time),
                n(3, 0.0, 0.0, SgNodeKind::Sin),
                n(4, 0.0, 0.0, SgNodeKind::Abs),
                n(5, 0.0, 0.0, SgNodeKind::Multiply),
                n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.3 }),
                n(7, 0.0, 0.0, SgNodeKind::Add),
                n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.7 }),
                n(9, 0.0, 0.0, SgNodeKind::Multiply),
                n(10, 0.0, 0.0, SgNodeKind::PostOutput),
            ],
            edges: vec![
                e(1, 0, 9, 0),
                e(2, 0, 3, 0),
                e(3, 0, 4, 0),
                e(4, 0, 5, 0),
                e(6, 0, 5, 1),
                e(5, 0, 7, 0),
                e(8, 0, 7, 1),
                e(7, 0, 9, 1),
                e(9, 0, 10, 0),
            ],
        };
        validate_wgsl(&fragment_source(POST_WGSL, Some(&g2)).unwrap()).unwrap();
    }

    /// Формат f32-литерала всегда содержит точку (WGSL требует).
    #[test]
    fn f32_literals_have_decimal_point() {
        assert_eq!(fmt_f32(3.0), "3.0");
        assert_eq!(fmt_f32(-0.25), "-0.25");
        assert_eq!(fmt_f32(0.0), "0.0");
    }

    /// SG7a: ConstantTexture запекается в BakedTexture — слой становится
    /// константой WGSL (новых биндингов нет).
    #[test]
    fn constant_texture_bakes_to_layer_constant() {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "текстура".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantTexture { path: "assets/textures/grid.png".into() }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
        };
        let missing = bake_textures(&mut g, &mut |p| {
            (p == "assets/textures/grid.png").then_some(3)
        });
        assert!(missing.is_empty());
        assert!(matches!(g.nodes[0].kind, SgNodeKind::BakedTexture { layer: 3 }));
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("textureSample(material_tex, material_sampler, in.uv, 3).rgb"));
        // Запечённый слой входит в канонический текст (и значит в хэш
        // варианта — смена слоя перекомпилирует).
        assert!(g.to_gsg_string().unwrap().contains("layer: 3"));
    }

    /// SG7a: нет пути в библиотеке — белый слой 0 + путь в отчёте.
    #[test]
    fn missing_texture_bakes_to_white_layer() {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "мимо".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantTexture { path: "assets/textures/нет.png".into() }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
        };
        let missing = bake_textures(&mut g, &mut |_| None);
        assert_eq!(missing, vec!["assets/textures/нет.png".to_string()]);
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains(", in.uv, 0).rgb"));
    }

    /// SG7b: нода нормал-карты — сэмпл + sRGB-поправка, выход на порт normal
    /// выхода поверхности; эпилог TBN попадает в блок.
    #[test]
    fn sample_normal_feeds_tbn_epilogue() {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "рельеф".into(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SampleNormal),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 4)],
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("pow(textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).rgb"));
        assert!(src.contains("let sg_normal = sg1_0;"));
        assert!(src.contains("select(in.normal, sg_n_world"));
        // Незапечённый ConstantTexture (панель до extract) валиден: белый слой.
        let mut g2 = g.clone();
        g2.nodes[0].kind = SgNodeKind::ConstantTexture { path: "x.png".into() };
        validate_wgsl(&fragment_source(MESH_WGSL, Some(&g2)).unwrap()).unwrap();
    }

    /// SG7b: пустой граф определяет sg_normal по умолчанию — эпилог
    /// возвращает геометрическую нормаль (select-ветка «карты нет»).
    #[test]
    fn empty_graph_default_normal_is_geometric() {
        let g = ShaderGraph::new_surface("пустой");
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_normal = vec3f(0.0, 0.0, 1.0);"));
        assert!(src.contains("let n_view = (frame.view * vec4f(sg_n, 0.0)).xyz;"));
    }

    /// Демо-ассеты в репо каноничны и генерируют валидные модули (все .gsg
    /// дерева assets/shader_graphs).
    #[test]
    fn repo_demo_gsg_is_canonical_and_valid() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs");
        let mut checked = 0;
        let Ok(read) = std::fs::read_dir(&root) else {
            panic!("нет {} — прогони: cargo run --bin gsgdump", root.display());
        };
        for entry in read.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("gsg") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                panic!("нет {} — прогони: cargo run --bin gsgdump", path.display());
            };
            let g = ShaderGraph::from_gsg_str(&text)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert_eq!(
                g.to_gsg_string().unwrap(),
                text,
                "{} не каноничен",
                path.display()
            );
            let template = template_for(g.kind).0;
            let src = fragment_source(template, Some(&g))
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            validate_wgsl(&src)
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            checked += 1;
        }
        assert!(checked >= 3, "демо-ассеты .gsg пропали ({checked})");
    }
}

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
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

/// Версия формата .gsg (несовместимые правки модели — инкремент).
/// SG8 (v2): секция `params` — именованные параметры графа; их значения
/// едут в uniform-странице кадра и в структуру варианта не входят.
pub const SG_VERSION: u32 = 2;

/// Маркеры заменяемого блока поверхности в mesh.wgsl.
pub const SG_BEGIN: &str = "//%SG_BEGIN%";
pub const SG_END: &str = "//%SG_END%";

/// Маркеры заменяемого блока vertex-стадии (SG18b) — в ОБЕИХ vs-функциях
/// mesh.wgsl (vs_mesh и vs_mesh_skinned); кодоген вставляет между ними
/// вычисление смещений и операторы `vs_pos = vs_pos + …` и т.д.
pub const SG_VS_BEGIN: &str = "//%SG_VS_BEGIN%";
pub const SG_VS_END: &str = "//%SG_VS_END%";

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

/// Декларации теней (SG12c): инжектятся в surface-вариант ТОЛЬКО когда граф
/// использует ноду [`SgNodeKind::ShadowAtten`] — лимит
/// `max_sampled_textures_per_shader_stage` (16) wgpu считает по БИНД-ЛЕЙАУТУ
/// (не по использованию шейдером), поэтому атлас не может жить в общем
/// bgl_frame. Биндинг — группа 1 b6/b7 (`bgl_geometry_sg`, только у
/// SG-вариантов). Вставляется ПОСЛЕ последнего `#import`: хелпер зовёт
/// cascade_* из common.wgsl (WGSL требует объявления до использования).
pub const SG_SHADOW_DECLS: &str = concat!(
    "\n// Теневой атлас (SG12): только для графов с shadow-atten.\n",
    "@group(1) @binding(6) var sg_shadow_atlas: texture_depth_2d;\n",
    "@group(1) @binding(7) var sg_shadow_sampler: sampler;\n\n",
    // Один тап атласа по каскаду текущей view-дистанции — жёсткая тень
    // (сглаженное поле shadow_vis в gbuffer-фазе ещё не существует).
    // Вне диапазона каскадов — считаем освещённым.
    "fn sg_custom_shadow(world: vec3f) -> f32 {\n",
    "    let view_dist = -(frame.view * vec4f(world, 1.0)).z;\n",
    "    let k = cascade_index(view_dist);\n",
    "    if (view_dist > cascade_split_far(k) || view_dist < cascade_split_near(k)) {\n",
    "        return 1.0;\n",
    "    }\n",
    "    let pos = frame.csm[k] * vec4f(world, 1.0);\n",
    "    let ndc = pos.xyz / pos.w;\n",
    "    let tile = cascade_tile(k);\n",
    "    let tuv = tile + vec2f(ndc.x * 0.5 + 0.5, 0.5 - ndc.y * 0.5) * 0.5;\n",
    "    return select(0.0, 1.0, textureSampleLevel(sg_shadow_atlas, sg_shadow_sampler, tuv, 0) >= ndc.z - 0.002);\n",
    "}\n\n",
);

/// Базовый исходник object-шейдера — шаблон кодогенерации surface-графов
/// (вариант пайплайна = mesh.wgsl с заменённым блоком между маркерами).
pub const MESH_WGSL: &str = include_str!("../../../shaders/mesh.wgsl");
/// Шаблон forward-пасса стекла (графы [`SgKind::Glass`], SG3).
pub const GLASS_WGSL: &str = include_str!("../../../shaders/glass.wgsl");
/// Шаблон пост-пасса (графы [`SgKind::Post`], SG4).
pub const POST_WGSL: &str = include_str!("../../../shaders/post_graph.wgsl");
/// Шаблон compute-пасса (графы [`SgKind::Compute`], SG15).
pub const COMPUTE_WGSL: &str = include_str!("../../../shaders/compute_graph.wgsl");

/// Шаблон под класс графа: исходник + имена финальных переменных,
/// которые блок обязан определить (их читает код после маркеров).
pub fn template_for(kind: SgKind) -> (&'static str, &'static [&'static str]) {
    match kind {
        SgKind::Surface => (
            MESH_WGSL,
            &[
                "sg_albedo",
                "sg_rough",
                "sg_metal",
                "sg_emissive",
                "sg_normal",
                // Кастомное освещение (SG12): 0/1/2 → канал gbuffer2.b (×0.5).
                "sg_shading_model",
            ],
        ),
        SgKind::Glass => (GLASS_WGSL, &["sg_glass_color"]),
        SgKind::Post => (POST_WGSL, &["sg_color"]),
        SgKind::Compute => (COMPUTE_WGSL, &["sg_color"]),
        // Функция (SG19) рендерится только через вызов (FunctionCall);
        // верхнеуровневого шаблона у неё нет.
        SgKind::Function => {
            panic!(
                "template_for(Function): у функции нет своего шаблона — эмиссия через FunctionCall"
            )
        }
        // Свободный граф (SG20a): источник — собственная кодоген-ветка
        // shader_graph_universal::free_source, шаблон не нужен.
        SgKind::Free => {
            panic!("template_for(Free): у свободного графа нет шаблона — эмиссия через free_source")
        }
    }
}

// ─── Типы портов ─────────────────────────────────────────────────────────

/// Тип значения на порту. Скаляр на векторном входе сплатится.
/// Bool-семейство (SG13b) — результат сравнений и вход select/any/all:
/// булевы значения НЕ сплатятся к float и наоборот (проверка строгая).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SgType {
    Scalar,
    Vec2,
    Vec3,
    Vec4,
    Bool,
    BoolVec2,
    BoolVec3,
    BoolVec4,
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
        }
    }

    /// Число компонент (ширина) — по ней выбирается доминирующий тип.
    pub fn width(self) -> usize {
        match self {
            SgType::Scalar | SgType::Bool => 1,
            SgType::Vec2 | SgType::BoolVec2 => 2,
            SgType::Vec3 | SgType::BoolVec3 => 3,
            SgType::Vec4 | SgType::BoolVec4 => 4,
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
    /// Compute-пасс на весь экран (SG15): стек сцены, пинг-понг chain.
    Compute,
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

/// Операция свёртки узла [`SgNodeKind::Loop`] (SG12).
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
}

impl SgFold {
    /// WGSL-выражение свёртки с подставленными аккумулятором и телом.
    fn expr(self, acc: &str, body: &str) -> String {
        match self {
            SgFold::Add => format!("({acc} + {body})"),
            SgFold::Min => format!("min({acc}, {body})"),
            SgFold::Max => format!("max({acc}, {body})"),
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
pub const MAX_SG_PARAMS: usize = 16;
/// Лимит узлов-констант в uniform-странице (SG17a): строки сразу после
/// параметров. Константы сверх лимита инлайнятся литералами (как до SG17a)
/// и остаются структурными.
pub const MAX_SG_CONSTS: usize = 16;
/// Всего строк страницы: параметры + константы.
pub const SG_PAGE_ROWS: usize = MAX_SG_PARAMS + MAX_SG_CONSTS;
/// f32 на страницу ({SG_PAGE_ROWS} × vec4 = 512 Б — выравнивание
/// динамического offset'а uniform).
pub const SG_PARAMS_PAGE_FLOATS: usize = SG_PAGE_ROWS * 4;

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
    /// Флаг (SG22a): нода-чтение даёт bool (`.x > 0.5`).
    Bool,
    Vec2,
    Vec3,
    Color,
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
        })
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

/// Значение параметра: дефолт в .gsg или оверрайд в материале (SG9).
/// Untagged-сериализация: число — скаляр, массивы 2/3/4 — vec2/vec3/цвет
/// RGBA, строка — путь текстуры, `{int: N}` — целое, true/false — флаг.
/// Порядок вариантов важен: Scalar первым (целые литералы старых файлов
/// остаются скалярами), Int/Bool последними (ловят только свои формы).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SgParamValue {
    Scalar(f32),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Color([f32; 4]),
    Texture(String),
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
            SgParamValue::Texture(_) => SgParamValue::Texture(String::new()),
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
            SgParamType::Texture => SgParamValue::Texture(String::new()),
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
    /// Диапазон слайдера (SG22a, Unity Mode: Slider) для Scalar/Int:
    /// [min, max]; None — свободный ввод. Чисто редакторское — на кодоген
    /// и structure_key не влияет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
}

/// Константа графа (SG22e): именованная compile-time константа, запечённая
/// в WGSL шапкой модуля (`const ИМЯ: ty = литерал;`). В отличие от
/// параметра в uniform-странице не ездит — значение ЧАСТЬ СТРУКТУРЫ
/// (смена = перекомпиляция варианта). Читается узлом
/// [`SgNodeKind::NamedConst`]; в свободном графе та же константа приходит
/// из импорта исходника.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SgConst {
    pub name: String,
    /// Значение-литерал. Разрешены Scalar/Int/Bool/Vec2/Vec3/Color;
    /// Texture запрещён (ресурс, не литерал).
    pub value: SgParamValue,
}

impl SgConst {
    /// Типы, доступные в меню добавления константы (SG22e).
    pub const TYPES: [SgParamType; 6] = [
        SgParamType::Scalar,
        SgParamType::Int,
        SgParamType::Bool,
        SgParamType::Vec2,
        SgParamType::Vec3,
        SgParamType::Color,
    ];

    pub fn allowed(value: &SgParamValue) -> bool {
        !matches!(value, SgParamValue::Texture(_))
    }

    /// WGSL-тип константы: «f32», «i32», «bool», «vec2f», «vec3f», «vec4f».
    pub fn wgsl_ty(&self) -> &'static str {
        match self.value {
            SgParamValue::Scalar(_) => "f32",
            SgParamValue::Int(_) => "i32",
            SgParamValue::Bool(_) => "bool",
            SgParamValue::Vec2(_) => "vec2f",
            SgParamValue::Vec3(_) => "vec3f",
            SgParamValue::Color(_) => "vec4f",
            // Не разрешён (allowed); строка нужна только для ошибок.
            SgParamValue::Texture(_) => "f32",
        }
    }

    /// WGSL-литерал константы.
    pub fn wgsl_expr(&self) -> String {
        match &self.value {
            SgParamValue::Scalar(v) => fmt_f32(*v),
            SgParamValue::Int(v) => v.0.to_string(),
            SgParamValue::Bool(b) => b.to_string(),
            SgParamValue::Vec2(c) => format!("vec2f({}, {})", fmt_f32(c[0]), fmt_f32(c[1])),
            SgParamValue::Vec3(c) => format!(
                "vec3f({}, {}, {})",
                fmt_f32(c[0]),
                fmt_f32(c[1]),
                fmt_f32(c[2])
            ),
            SgParamValue::Color(c) => format!(
                "vec4f({}, {}, {}, {})",
                fmt_f32(c[0]),
                fmt_f32(c[1]),
                fmt_f32(c[2]),
                fmt_f32(c[3])
            ),
            SgParamValue::Texture(_) => "0.0".into(),
        }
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
/// поверхности свои значения) и материальный (общие для материала).
/// Пустой набор — соответствующая нода даёт ошибку варианта (имя не
/// резолвится).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SgCustomParams {
    pub surface: Vec<SgCustomParam>,
    pub material: Vec<SgCustomParam>,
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
        for set in [&self.surface, &self.material] {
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

/// WGSL-имя типа → порт-тип ([`SgType`]). Неизвестное — скаляр.
pub fn sg_type_of_wgsl_public(ty: &str) -> SgType {
    sg_type_of_wgsl(ty)
}
/// WGSL-имя типа → порт-тип ([`SgType`]). Неизвестное — скаляр.
pub(crate) fn sg_type_of_wgsl(ty: &str) -> SgType {
    match ty {
        "f32" | "i32" | "u32" | "abstract-float" => SgType::Scalar,
        "vec2f" | "vec2i" | "vec2u" | "vec2h" => SgType::Vec2,
        "vec3f" | "vec3i" | "vec3u" | "vec3h" => SgType::Vec3,
        "vec4f" | "vec4i" | "vec4u" | "vec4h" => SgType::Vec4,
        "bool" => SgType::Bool,
        "vec2<bool>" => SgType::BoolVec2,
        "vec3<bool>" => SgType::BoolVec3,
        "vec4<bool>" => SgType::BoolVec4,
        _ => SgType::Scalar,
    }
}

/// Нулевое WGSL-выражение типа — дефолт непоключённого пина.
/// Нулевое WGSL-выражение типа — публичная обёртка (импортёр .gsf).
pub fn zero_expr_public(t: SgType) -> String {
    zero_expr(t)
}

pub(crate) fn zero_expr(t: SgType) -> String {
    match t {
        SgType::Scalar => "0.0".into(),
        SgType::Vec2 => "vec2f(0.0)".into(),
        SgType::Vec3 => "vec3f(0.0)".into(),
        SgType::Vec4 => "vec4f(0.0)".into(),
        SgType::Bool => "false".into(),
        SgType::BoolVec2 => "vec2<bool>(false)".into(),
        SgType::BoolVec3 => "vec3<bool>(false)".into(),
        SgType::BoolVec4 => "vec4<bool>(false)".into(),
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
    fn from_static(p: &SgPort) -> Self {
        SgPortVal {
            name: p.name.to_string(),
            ty: p.ty,
            default: p.default.to_string(),
        }
    }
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
    /// Мировой тангент (in.tangent, SG18a): интерполяция вершинного тангента;
    /// только surface-графы (у glass/decal входа тангента нет).
    TangentWorld,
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

    // ── Входы vertex-стадии (SG18b) ──
    /// Позиция вершины (vs_pos): объектное пространство, после скина,
    /// до model-трансформа и деформации графа.
    VertexPosition,
    /// Нормаль вершины (vs_nrm): объектное пространство, после скина.
    VertexNormal,
    /// Тангент вершины (vs_tan): объектное пространство, после скина.
    VertexTangent,

    // ── Текстуры ──
    /// Сэмпл альбедо-слоя материала (object.info.w). Вход uv по умолчанию —
    /// UV меша; выходы rgb (vec3, линейный после sRGB-декода) и alpha.
    SampleTexture,
    /// Сэмпл с ЯВНЫМ слоем (SG19): второй вход уходит в textureSample
    /// дословно (i32-выражение) — функции .gsf с параметром-слоем
    /// (трипланар и т.п.). Дефолт — слой материала.
    SampleTextureLayer,
    /// Слой материала как скаляр (SG19): i32(object.info.w + 0.5) —
    /// аргумент функций, сэмплирующих слой самани.
    MaterialLayer,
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
    /// Нормаль из касательного пространства в мир (SG10b): cotangent-фрейм
    /// по производным мировой позиции и UV — только в surface-шаблоне
    /// (нужны in.world/in.uv; в glass/post даст ошибку валидации).
    TangentNormalToWorld,
    /// Статический переключатель (SG11b): значение статического параметра
    /// выбирает вход на этапе кодогена — мёртвая ветка не эмитится. Значение
    /// входит в structure_key варианта: смена = честная перекомпиляция.
    StaticSwitch {
        name: String,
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
    /// color (vec3). Динамическая индексация uniform-массива — как в
    /// light.wgsl; биндинг уже в bgl_frame (b1), в glass/post не объявлен.
    PointLightByIndex,
    /// Теневая аттенюация по теневому атласу (SG12c): один тап, жёсткая
    /// тень (сглаженное shadow_vis в gbuffer-фазе ещё не существует).
    ShadowAtten,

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

    // ── Циклы (SG12) ──
    /// Цикл-свёртка (аналог Unigine Loop): count итераций, аккумулятор
    /// стартует с init, каждый проход выполняет тело (подграф, подключённый
    /// к порту body — он может читать выход index) и сворачивает через fold.
    /// Единственный много-стейтментный узел кодогена: эмитится как
    /// `var acc; for …` + let'ы тела внутри (см. Codegen::loop_lines).
    Loop {
        /// Операция свёртки (по умолчанию — сумма).
        #[serde(default)]
        fold: SgFold,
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
    ParamTexture {
        name: String,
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
    SurfaceOutput,
    /// Цвет стекла (SG3): tint умножается на смесь преломления/отражения.
    GlassOutput,
    /// Цвет кадра после эффекта (SG4).
    PostOutput,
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

    // ── Свободные графы (SG20c) ──
    /// Приведение скаляра: `i32(x)`, `u32(x)`, `f32(x)` — целые значения
    /// текут через скалярные порты (точность типов проверяет naga).
    /// Биткасты (convert=None) не выражаются.
    Cast {
        /// WGSL-имя целевого скалярного типа («i32», «u32», «f32»).
        ty: String,
    },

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
    pub fn title(&self) -> Cow<'static, str> {
        // Динамические заголовки (SG19) — до статического матча.
        if let SgNodeKind::FunctionInput { name, .. } = self {
            return Cow::Owned(format!("Вход «{name}»"));
        }
        if let SgNodeKind::FunctionCall { name, .. } = self {
            return Cow::Owned(format!("ƒ {name}"));
        }
        if let SgNodeKind::FreeIn { name, .. } = self {
            return Cow::Owned(format!("Вход in.{name}"));
        }
        if let SgNodeKind::NamedConst { name, ty } = self {
            return Cow::Owned(format!("const {name}: {ty}"));
        }
        if let SgNodeKind::FreeGlobal { path, .. } = self {
            return Cow::Owned(format!("Ресурс {path}"));
        }
        if let SgNodeKind::Cast { ty } = self {
            return Cow::Owned(format!("Каст {ty}"));
        }
        if let SgNodeKind::FreeCall { name, args } = self {
            return Cow::Owned(format!("ƒ {name}×{args}"));
        }
        if let SgNodeKind::FreeAccess { path } = self {
            return Cow::Owned(format!("Доступ {path}"));
        }
        if let SgNodeKind::FreeStore { path, .. } = self {
            return Cow::Owned(format!("Запись {path}"));
        }
        Cow::Borrowed(match self {
            SgNodeKind::Uv => "UV",
            SgNodeKind::WorldPos => "Позиция (мир)",
            SgNodeKind::Normal => "Нормаль",
            SgNodeKind::TangentWorld => "Тангент (мир)",
            SgNodeKind::VertexPosition => "Позиция (объект)",
            SgNodeKind::VertexNormal => "Нормаль (объект)",
            SgNodeKind::VertexTangent => "Тангент (объект)",
            SgNodeKind::Time => "Время",
            SgNodeKind::ObjectAlbedo => "Цвет материала",
            SgNodeKind::ObjectRoughness => "Шероховатость материала",
            SgNodeKind::ObjectMetalness => "Металличность материала",
            SgNodeKind::ObjectEmissive => "Свечение материала",
            SgNodeKind::SampleTexture => "Образец текстуры",
            SgNodeKind::SampleTextureLayer => "Образец текстуры (слой)",
            SgNodeKind::MaterialLayer => "Слой материала",
            SgNodeKind::ConstantTexture { .. } => "Текстура (путь)",
            SgNodeKind::BakedTexture { .. } => "Текстура (слой)",
            SgNodeKind::SampleNormal => "Нормал-карта",
            SgNodeKind::SceneColor => "Цвет кадра",
            SgNodeKind::SceneDepth => "Глубина (линейная)",
            SgNodeKind::SampleTextureLevel => "Цвет кадра (LOD)",
            SgNodeKind::TextureLoad => "Глубина (сырая)",
            SgNodeKind::TextureDimensions => "Размер кадра",
            SgNodeKind::PixelCoord => "Пиксель (gid)",
            SgNodeKind::FovTan => "Tan FOV",
            SgNodeKind::CameraAspect => "Аспект кадра",
            SgNodeKind::LinearDepth => "Глубина (линеаризация)",
            SgNodeKind::DepthLoad => "Глубина (пиксель)",
            SgNodeKind::Gbuffer1Load => "GBuffer1 (нормаль)",
            SgNodeKind::PyramidLoad => "Пирамида глубин",
            SgNodeKind::TextureLevels => "Уровни пирамиды",
            SgNodeKind::ChainLoad => "Вход цепочки",
            SgNodeKind::ConstantScalar { .. } => "Число",
            SgNodeKind::ConstantColor { .. } => "Цвет",
            SgNodeKind::ConstantVec2 { .. } => "Vec2",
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
            SgNodeKind::Clamp => "Ограничить",
            SgNodeKind::Sqrt => "Корень",
            SgNodeKind::Exp => "Экспонента (eˣ)",
            SgNodeKind::Exp2 => "Экспонента (2ˣ)",
            SgNodeKind::Log => "Логарифм (ln)",
            SgNodeKind::Log2 => "Логарифм (2)",
            SgNodeKind::InverseSqrt => "Обратный корень",
            SgNodeKind::Sign => "Знак",
            SgNodeKind::Ceil => "Потолок",
            SgNodeKind::Round => "Округление",
            SgNodeKind::Trunc => "Целая часть",
            SgNodeKind::Mod => "Остаток (mod)",
            SgNodeKind::Distance => "Расстояние",
            SgNodeKind::Atan => "Арктангенс",
            SgNodeKind::Atan2 => "Арктангенс (y/x)",
            SgNodeKind::Asin => "Арксинус",
            SgNodeKind::Acos => "Арккосинус",
            SgNodeKind::Compare { .. } => "Сравнить",
            SgNodeKind::Select => "Выбрать (select)",
            SgNodeKind::And => "И",
            SgNodeKind::Or => "Или",
            SgNodeKind::Not => "Не",
            SgNodeKind::Any => "Any (хоть один)",
            SgNodeKind::All => "All (все)",
            SgNodeKind::Dpdx => "dpdx",
            SgNodeKind::Dpdy => "dpdy",
            SgNodeKind::Fwidth => "fwidth",
            SgNodeKind::Luminance => "Яркость (luma)",
            SgNodeKind::OneMinus => "1 − x",
            SgNodeKind::Saturate => "Saturate",
            SgNodeKind::Abs => "Модуль",
            SgNodeKind::Fract => "Дробная часть",
            SgNodeKind::Floor => "Пол",
            SgNodeKind::Sin => "Синус",
            SgNodeKind::Cos => "Косинус",
            SgNodeKind::Tan => "Тангенс",
            SgNodeKind::Normalize => "Нормализовать",
            SgNodeKind::Length => "Длина",
            SgNodeKind::Step => "Шаг",
            SgNodeKind::Dot => "Dot",
            SgNodeKind::Cross => "Cross",
            SgNodeKind::Reflect => "Отражение",
            SgNodeKind::Fresnel => "Френель (Шлик)",
            SgNodeKind::TangentNormalToWorld => "Нормаль T→мир",
            SgNodeKind::StaticSwitch { .. } => "Статический переключатель",
            SgNodeKind::SunDirection => "Направление солнца",
            SgNodeKind::SunColor => "Цвет солнца",
            SgNodeKind::AmbientSky => "Ambient (небо)",
            SgNodeKind::AmbientGround => "Ambient (земля)",
            SgNodeKind::CameraPos => "Позиция камеры",
            SgNodeKind::NumPointLights => "Число точечных огней",
            SgNodeKind::PointLightByIndex => "Точечный огонь",
            SgNodeKind::ShadowAtten => "Тень (атлас)",
            SgNodeKind::WorldFromDepth => "Мир из глубины",
            SgNodeKind::ViewFromDepth => "View из глубины",
            SgNodeKind::ProjectToUv => "Точка → UV",
            SgNodeKind::EdgeFade => "Затухание к краям",
            SgNodeKind::Hash12 => "hash12",
            SgNodeKind::SkyRadiance => "Небо (радианс)",
            SgNodeKind::OctDecode => "Окта → нормаль",
            SgNodeKind::OctNormalWorld => "Окта → нормаль (мир)",
            SgNodeKind::PointLightFalloff => "Затухание огня",
            SgNodeKind::FresnelSchlickVec => "Френель (vec3 f0)",
            SgNodeKind::AcesTonemap => "ACES тонмап",
            SgNodeKind::Grade => "Грейд (пост)",
            SgNodeKind::Vignette => "Виньетка (пост)",
            SgNodeKind::Loop { .. } => "Цикл (свёртка)",
            SgNodeKind::SplitVec2 => "Разобрать vec2",
            SgNodeKind::SplitVec3 => "Разобрать vec3",
            SgNodeKind::SplitVec4 => "Разобрать vec4",
            SgNodeKind::CombineVec3 => "Собрать vec3",
            SgNodeKind::CombineVec2 => "Собрать vec2",
            SgNodeKind::CombineVec4 => "Собрать vec4",
            SgNodeKind::Swizzle { .. } => "Свизл",
            SgNodeKind::ParamScalar { .. } => "Параметр (число)",
            SgNodeKind::ParamInt { .. } => "Параметр (целое)",
            SgNodeKind::ParamBool { .. } => "Параметр (флаг)",
            SgNodeKind::ParamVec2 { .. } => "Параметр (vec2)",
            SgNodeKind::ParamVec3 { .. } => "Параметр (vec3)",
            SgNodeKind::ParamColor { .. } => "Параметр (цвет)",
            SgNodeKind::ParamTexture { .. } => "Параметр (текстура)",
            SgNodeKind::SurfaceOutput => "Поверхность (выход)",
            SgNodeKind::SurfaceParameters { .. } => "Параметры поверхности",
            SgNodeKind::MaterialParameters { .. } => "Параметры материала",
            SgNodeKind::GlassOutput => "Стекло (выход)",
            SgNodeKind::PostOutput => "Пост (выход)",
            SgNodeKind::ComputeOutput => "Compute (выход)",
            SgNodeKind::VertexOutput => "Вершина (выход)",
            SgNodeKind::FunctionOutput { .. } => "Функция (выход)",
            // Свободные графы (SG20a/SG21d): выход и запись приходят из
            // импорта .wgsl — заголовок обязателен, падение UI на подписи
            // недопустимо (незаполненный вид — отладочный Debug).
            SgNodeKind::FreeOutput { .. } => "Свободный (выход)",
            // Незаполненный вид ноды — отладочная подпись, не падение UI.
            other => return Cow::Owned(format!("{other:?}")),
        })
    }

    /// Входные порты. У каждого есть значение по умолчанию — граф без
    /// подключений валиден и регенерирует дефолтную поверхность.
    /// Функциональные ноды (SG19) отдают owned-пины из своего вида.
    pub fn inputs(&self) -> Vec<SgPortVal> {
        match self {
            // Вызов функции: аргументы — снапшот сигнатуры .gsf.
            SgNodeKind::FunctionCall { args, .. } => args
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    let default = if p.default.is_empty() {
                        zero_expr(ty)
                    } else {
                        p.default.clone()
                    };
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default,
                    }
                })
                .collect(),
            // Выход функции: возвращаемые пины (непоключённый — ноль типа).
            SgNodeKind::FunctionOutput { outputs } => outputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        default: zero_expr(ty),
                    }
                })
                .collect(),
            // Вызов функции (SG20d): порты a0..a{args-1}.
            SgNodeKind::FreeCall { args, .. } => (0..*args)
                .map(|i| SgPortVal {
                    name: format!("a{i}"),
                    ty: SgType::Scalar,
                    default: zero_expr(SgType::Scalar),
                })
                .collect(),
            // Доступ с индексами (SG20d): порты i0..iN по дыркам пути.
            SgNodeKind::FreeAccess { path } => {
                let holes = path.matches('{').count();
                (0..holes)
                    .map(|i| SgPortVal {
                        name: format!("i{i}"),
                        ty: SgType::Scalar,
                        default: zero_expr(SgType::Scalar),
                    })
                    .collect()
            }
            // Запись (SG21d): у буфера i0..iN — дырки пути; у текстуры
            // «xy» — координата; последний порт v — значение.
            SgNodeKind::FreeStore { path, texture } => {
                let mut ports: Vec<SgPortVal> = if *texture {
                    vec![SgPortVal {
                        name: "xy".into(),
                        ty: SgType::Vec2,
                        default: zero_expr(SgType::Vec2),
                    }]
                } else {
                    (0..path.matches('{').count())
                        .map(|i| SgPortVal {
                            name: format!("i{i}"),
                            ty: SgType::Scalar,
                            default: zero_expr(SgType::Scalar),
                        })
                        .collect()
                };
                ports.push(SgPortVal {
                    name: "v".into(),
                    ty: SgType::Vec4,
                    default: zero_expr(SgType::Vec4),
                });
                ports
            }
            // Выход свободного графа: те же правила (SG20a).
            SgNodeKind::FreeOutput { outputs } => outputs
                .iter()
                .map(|p| {
                    let ty = p.sg_type();
                    SgPortVal {
                        name: p.name.clone(),
                        ty,
                        // Явный дефолт пина (SG21e: значения материала в
                        // дефолтах контракта) сильнее нуля типа.
                        default: if p.default.is_empty() {
                            zero_expr(ty)
                        } else {
                            p.default.clone()
                        },
                    }
                })
                .collect(),
            _ => Self::static_inputs(self)
                .iter()
                .map(SgPortVal::from_static)
                .collect(),
        }
    }

    /// Статическая таблица входов (без owned-пинов функций, SG19).
    fn static_inputs(&self) -> &'static [SgPort] {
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
            SgNodeKind::SampleTextureLayer => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                // Уходит в textureSample дословно (i32-выражение, SG19).
                SgPort {
                    name: "layer",
                    ty: SgType::Scalar,
                    default: "i32(object.info.w + 0.5)",
                },
            ],
            SgNodeKind::SceneColor | SgNodeKind::SceneDepth => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SampleTextureLevel => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "level",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::TextureLoad => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            // TextureDimensions — без входов (размер scene_color).
            // Compute (SG15b): пиксельные входы — f32-vec2, конверсия vec2i
            // внутри ноды; дефолт — пиксель вызова (валиден в cs_main).
            SgNodeKind::DepthLoad | SgNodeKind::Gbuffer1Load | SgNodeKind::ChainLoad => &[SgPort {
                name: "pix",
                ty: SgType::Vec2,
                default: "vec2f(gid.xy)",
            }],
            SgNodeKind::PyramidLoad => &[
                SgPort {
                    name: "pix",
                    ty: SgType::Vec2,
                    default: "vec2f(gid.xy)",
                },
                SgPort {
                    name: "level",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::LinearDepth => &[SgPort {
                name: "depth",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            SgNodeKind::Add
            | SgNodeKind::Subtract
            | SgNodeKind::Multiply
            | SgNodeKind::Divide
            | SgNodeKind::Min
            | SgNodeKind::Max => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Power => &[
                SgPort {
                    name: "base",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "exp",
                    ty: SgType::Scalar,
                    default: "2.0",
                },
            ],
            SgNodeKind::Lerp => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "t",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::SmoothStep => &[
                SgPort {
                    name: "edge0",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "edge1",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Remap => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "in_min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "in_max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "out_min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "out_max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Clamp => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "min",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "max",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Mod => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::Atan2 => &[
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Distance => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Compare { .. } => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Select => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "cond",
                    ty: SgType::Bool,
                    default: "false",
                },
            ],
            SgNodeKind::And | SgNodeKind::Or => &[
                SgPort {
                    name: "a",
                    ty: SgType::Bool,
                    default: "true",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Bool,
                    default: "true",
                },
            ],
            SgNodeKind::Not | SgNodeKind::Any | SgNodeKind::All => &[SgPort {
                name: "x",
                ty: SgType::Bool,
                default: "false",
            }],
            SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Atan
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::Normalize
            | SgNodeKind::Length => SCALAR_IN,
            SgNodeKind::Step => &[
                SgPort {
                    name: "edge",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Dot => &[
                SgPort {
                    name: "a",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::Luminance => &[SgPort {
                name: "c",
                ty: SgType::Vec3,
                default: "vec3f(0.0)",
            }],
            SgNodeKind::Cross | SgNodeKind::Reflect => &[
                SgPort {
                    name: "a",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "b",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
            ],
            SgNodeKind::Fresnel => &[
                SgPort {
                    name: "cos_theta",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "f0",
                    ty: SgType::Scalar,
                    default: "0.04",
                },
            ],
            SgNodeKind::TangentNormalToWorld => &[SgPort {
                name: "normal",
                ty: SgType::Vec3,
                default: "vec3f(0.0, 0.0, 1.0)",
            }],
            SgNodeKind::StaticSwitch { .. } => &[
                SgPort {
                    name: "true",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "false",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::PointLightByIndex => &[SgPort {
                name: "index",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            SgNodeKind::ShadowAtten => &[SgPort {
                name: "world",
                ty: SgType::Vec3,
                default: "in.world",
            }],
            SgNodeKind::WorldFromDepth | SgNodeKind::ViewFromDepth => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "depth",
                    ty: SgType::Scalar,
                    default: "0.5",
                },
            ],
            SgNodeKind::ProjectToUv => &[SgPort {
                name: "view_p",
                ty: SgType::Vec3,
                default: "vec3f(0.0)",
            }],
            SgNodeKind::EdgeFade => &[
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
                SgPort {
                    name: "k",
                    ty: SgType::Scalar,
                    default: "8.0",
                },
            ],
            SgNodeKind::Hash12 => &[SgPort {
                name: "p",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SkyRadiance => &[
                SgPort {
                    name: "dir",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 1.0, 0.0)",
                },
                SgPort {
                    name: "sun_scale",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
            ],
            SgNodeKind::OctDecode | SgNodeKind::OctNormalWorld => &[SgPort {
                name: "enc",
                ty: SgType::Vec2,
                default: "vec2f(0.5)",
            }],
            SgNodeKind::PointLightFalloff => &[
                SgPort {
                    name: "dist",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "radius",
                    ty: SgType::Scalar,
                    default: "4.0",
                },
            ],
            SgNodeKind::FresnelSchlickVec => &[
                SgPort {
                    name: "cos_theta",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "f0",
                    ty: SgType::Vec3,
                    default: "vec3f(0.04)",
                },
            ],
            SgNodeKind::AcesTonemap | SgNodeKind::Grade => &[SgPort {
                name: "color",
                ty: SgType::Vec3,
                default: "vec3f(1.0)",
            }],
            SgNodeKind::Vignette => &[
                SgPort {
                    name: "color",
                    ty: SgType::Vec3,
                    default: "vec3f(1.0)",
                },
                SgPort {
                    name: "uv",
                    ty: SgType::Vec2,
                    default: "in.uv",
                },
            ],
            SgNodeKind::Loop { .. } => &[
                SgPort {
                    name: "count",
                    ty: SgType::Scalar,
                    default: "1.0",
                },
                SgPort {
                    name: "init",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "body",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::SplitVec2 => &[SgPort {
                name: "v",
                ty: SgType::Vec2,
                default: "vec2f(0.0)",
            }],
            SgNodeKind::SplitVec3 => VEC3_IN,
            SgNodeKind::SplitVec4 => &[SgPort {
                name: "v",
                ty: SgType::Vec4,
                default: "vec4f(0.0)",
            }],
            SgNodeKind::CombineVec3 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "z",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::CombineVec2 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            SgNodeKind::CombineVec4 => &[
                SgPort {
                    name: "x",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "y",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "z",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
                SgPort {
                    name: "w",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
            ],
            // Вход свизла — vec2/3/4; объявлен vec2 (частый кейс — UV),
            // панель пускает vec3/vec4 мимо строгой таблицы.
            SgNodeKind::Swizzle { .. } => &[SgPort {
                name: "v",
                ty: SgType::Vec2,
                default: "vec2f(0.0)",
            }],
            SgNodeKind::ParamTexture { .. } => &[SgPort {
                name: "uv",
                ty: SgType::Vec2,
                default: "in.uv",
            }],
            SgNodeKind::SurfaceOutput => &[
                SgPort {
                    name: "base_color",
                    ty: SgType::Vec3,
                    default: "object.albedo.rgb",
                },
                SgPort {
                    name: "roughness",
                    ty: SgType::Scalar,
                    default: "object.params.x",
                },
                SgPort {
                    name: "metallic",
                    ty: SgType::Scalar,
                    default: "object.params.y",
                },
                // Особый случай: дефолт ссылается на уже сгенерированный
                // sg_albedo (эмитится строкой раньше) — семантика дефолтного
                // пути «albedo × интенсивность» сохраняется.
                SgPort {
                    name: "emissive",
                    ty: SgType::Vec3,
                    default: "sg_albedo * object.params.z",
                },
                // Нормал-карта (SG7b): tangent-space, (0,0,1) — геометрическая
                // нормаль (epilogue select возвращает бит-в-бит прежний путь).
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0, 0.0, 1.0)",
                },
                // Кастомное освещение (SG12): 0 — стандартный deferred-свет;
                // 1 — граф сам посчитал прямой свет в emissive (light-пасс
                // пропустит солнце/точечные/ambient); 2 — гасится и GI.
                // Пишется в канал shading model gbuffer2.b (код ×0.5).
                SgPort {
                    name: "custom_lighting",
                    ty: SgType::Scalar,
                    default: "0.0",
                },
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
            SgNodeKind::ComputeOutput => &[SgPort {
                name: "color",
                ty: SgType::Vec4,
                default: "vec4f(1.0)",
            }],
            // Vertex-стадия (SG18b): пины — СМЕЩЕНИЯ в объектном пространстве
            // (как master stack в Unity), прибавляются к вершине после скина.
            SgNodeKind::VertexOutput => &[
                SgPort {
                    name: "position",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "normal",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
                SgPort {
                    name: "tangent",
                    ty: SgType::Vec3,
                    default: "vec3f(0.0)",
                },
            ],
            // Каст свободного графа (SG20c): скаляр-источник.
            SgNodeKind::Cast { .. } => &[SgPort {
                name: "x",
                ty: SgType::Scalar,
                default: "0.0",
            }],
            _ => &[],
        }
    }

    /// Типы выходных портов по индексу.
    /// Выходные порты (типы). Функциональные ноды (SG19) отдают owned-список.
    pub fn outputs(&self) -> Vec<SgType> {
        match self {
            SgNodeKind::FunctionInput { ty, .. } => vec![sg_type_of_wgsl(ty)],
            // Свободные графы (SG20a): чтение поля входа/ресурса — один
            // выход WGSL-типа.
            SgNodeKind::FreeIn { ty, .. } | SgNodeKind::FreeGlobal { ty, .. } => {
                vec![sg_type_of_wgsl(ty)]
            }
            // Каст (SG20c): тип — целевой скаляр.
            SgNodeKind::Cast { ty } => vec![sg_type_of_wgsl(ty)],
            // Свободные вызовы/доступы (SG20d): реальные типы проверяет
            // naga — редактору достаточно скаляра-заглушки.
            SgNodeKind::FreeCall { .. } | SgNodeKind::FreeAccess { .. } => {
                vec![SgType::Scalar]
            }
            // Запись (SG21d): side-effect, выходов нет.
            SgNodeKind::FreeStore { .. } => Vec::new(),
            SgNodeKind::FunctionCall { rets, .. } => rets.iter().map(|p| p.sg_type()).collect(),
            // Кастомные параметры (42a/42b): 4 built-in + параметры снапшота —
            // всё скаляры (int-слова прозрачно конвертируются кодогеном).
            SgNodeKind::SurfaceParameters { params }
            | SgNodeKind::MaterialParameters { params } => {
                vec![SgType::Scalar; 4 + params.len()]
            }
            _ => Self::static_outputs(self).to_vec(),
        }
    }

    /// Статическая таблица выходов (без owned-пинов функций, SG19).
    fn static_outputs(&self) -> &'static [SgType] {
        match self {
            SgNodeKind::Uv => &[SgType::Vec2],
            SgNodeKind::WorldPos | SgNodeKind::Normal | SgNodeKind::ObjectAlbedo => &[SgType::Vec3],
            // Vertex-входы (SG18b) и мировой тангент — vec3.
            SgNodeKind::TangentWorld
            | SgNodeKind::VertexPosition
            | SgNodeKind::VertexNormal
            | SgNodeKind::VertexTangent => &[SgType::Vec3],
            SgNodeKind::Time
            | SgNodeKind::ObjectRoughness
            | SgNodeKind::ObjectMetalness
            | SgNodeKind::ObjectEmissive => &[SgType::Scalar],
            SgNodeKind::SampleTexture
            | SgNodeKind::ConstantTexture { .. }
            | SgNodeKind::BakedTexture { .. }
            | SgNodeKind::SampleTextureLayer => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::MaterialLayer => &[SgType::Scalar],
            SgNodeKind::SampleNormal => &[SgType::Vec3],
            SgNodeKind::SceneColor => &[SgType::Vec3],
            // Линейная глубина — скаляр (полиморфная арифметика с ней
            // доминируется правильно, без «везения» vec*scalar).
            SgNodeKind::SceneDepth => &[SgType::Scalar],
            SgNodeKind::SampleTextureLevel => &[SgType::Vec3],
            SgNodeKind::TextureLoad => &[SgType::Scalar],
            SgNodeKind::TextureDimensions => &[SgType::Vec2],
            SgNodeKind::PixelCoord => &[SgType::Vec2],
            SgNodeKind::DepthLoad => &[SgType::Scalar],
            SgNodeKind::Gbuffer1Load => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::PyramidLoad => &[SgType::Scalar],
            SgNodeKind::TextureLevels => &[SgType::Scalar],
            SgNodeKind::FovTan | SgNodeKind::CameraAspect | SgNodeKind::LinearDepth => {
                &[SgType::Scalar]
            }
            SgNodeKind::ChainLoad => &[SgType::Vec4],
            SgNodeKind::SplitVec2 => &[SgType::Scalar, SgType::Scalar],
            SgNodeKind::SplitVec3 => &[SgType::Scalar, SgType::Scalar, SgType::Scalar],
            SgNodeKind::SplitVec4 => &[
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
                SgType::Scalar,
            ],
            SgNodeKind::CombineVec3 => &[SgType::Vec3],
            SgNodeKind::CombineVec2 => &[SgType::Vec2],
            SgNodeKind::CombineVec4 => &[SgType::Vec4],
            SgNodeKind::Cross => &[SgType::Vec3],
            SgNodeKind::TangentNormalToWorld => &[SgType::Vec3],
            SgNodeKind::SunDirection
            | SgNodeKind::SunColor
            | SgNodeKind::AmbientSky
            | SgNodeKind::AmbientGround
            | SgNodeKind::CameraPos => &[SgType::Vec3],
            SgNodeKind::NumPointLights | SgNodeKind::ShadowAtten => &[SgType::Scalar],
            // Хелперы движка (SG13e): типы зафиксированы сигнатурами
            // функций common.wgsl.
            SgNodeKind::WorldFromDepth
            | SgNodeKind::ViewFromDepth
            | SgNodeKind::SkyRadiance
            | SgNodeKind::OctDecode
            | SgNodeKind::OctNormalWorld
            | SgNodeKind::FresnelSchlickVec
            | SgNodeKind::AcesTonemap
            | SgNodeKind::Grade
            | SgNodeKind::Vignette => &[SgType::Vec3],
            SgNodeKind::ProjectToUv => &[SgType::Vec2],
            SgNodeKind::EdgeFade | SgNodeKind::Hash12 | SgNodeKind::PointLightFalloff => {
                &[SgType::Scalar]
            }
            // Булевы (SG13b): плейсхолдер для панели — реальная ширина
            // выводится кодогеном из входов (Codegen::out_type).
            SgNodeKind::Compare { .. }
            | SgNodeKind::And
            | SgNodeKind::Or
            | SgNodeKind::Not
            | SgNodeKind::Any
            | SgNodeKind::All => &[SgType::Bool],
            // (out — полиморфный, реальный тип в Codegen::out_type; index).
            SgNodeKind::Loop { .. } => &[SgType::Scalar, SgType::Scalar],
            SgNodeKind::PointLightByIndex => &[SgType::Vec3, SgType::Scalar, SgType::Vec3],
            SgNodeKind::ParamScalar { .. } => &[SgType::Scalar],
            SgNodeKind::ParamInt { .. } => &[SgType::Scalar],
            SgNodeKind::ParamBool { .. } => &[SgType::Bool],
            SgNodeKind::ParamVec2 { .. } => &[SgType::Vec2],
            SgNodeKind::ParamVec3 { .. } => &[SgType::Vec3],
            SgNodeKind::ParamColor { .. } => &[SgType::Vec3],
            // Текстурный параметр — как SampleTexture: rgb + alpha.
            SgNodeKind::ParamTexture { .. } => &[SgType::Vec3, SgType::Scalar],
            SgNodeKind::ConstantScalar { .. } => &[],
            SgNodeKind::ConstantColor { .. } => &[],
            SgNodeKind::ConstantVec2 { .. } => &[],
            // Виртуальный выход как у Constant* (инлайн в позицию выражения).
            SgNodeKind::NamedConst { .. } => &[],
            SgNodeKind::SurfaceOutput => &[],
            SgNodeKind::GlassOutput => &[],
            SgNodeKind::PostOutput => &[],
            SgNodeKind::ComputeOutput => &[],
            SgNodeKind::VertexOutput => &[],
            SgNodeKind::FunctionOutput { .. } => &[],
            SgNodeKind::FreeOutput { .. } => &[],
            SgNodeKind::Cast { .. } => &[],
            // Арифметика и унарные — полиморфные, тип выводится при генерации.
            _ => &[SgType::Scalar],
        }
    }

    /// Число выходов для валидации рёбер: константы имеют один «виртуальный»
    /// выход (инлайнятся литералом, без let — потому outputs() пуст).
    pub fn output_count(&self) -> usize {
        match self {
            SgNodeKind::ConstantScalar { .. }
            | SgNodeKind::ConstantColor { .. }
            | SgNodeKind::ConstantVec2 { .. }
            | SgNodeKind::NamedConst { .. } => 1,
            _ => self.outputs().len(),
        }
    }

    /// Нода доступна только во фрагментных классах (SG15): compute-шаблон
    /// не биндит `in.*`/`object`/материальный массив/scene_color/огни и
    /// не допускает производных (textureSample, dpdx — запрещены WGSL
    /// в compute-стадии).
    pub fn fragment_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::Uv
                | SgNodeKind::WorldPos
                | SgNodeKind::Normal
                | SgNodeKind::ObjectAlbedo
                | SgNodeKind::ObjectRoughness
                | SgNodeKind::ObjectMetalness
                | SgNodeKind::ObjectEmissive
                | SgNodeKind::SampleTexture
                | SgNodeKind::SampleTextureLayer
                | SgNodeKind::MaterialLayer
                | SgNodeKind::ConstantTexture { .. }
                | SgNodeKind::BakedTexture { .. }
                | SgNodeKind::SampleNormal
                | SgNodeKind::ParamTexture { .. }
                | SgNodeKind::SceneColor
                | SgNodeKind::SampleTextureLevel
                | SgNodeKind::NumPointLights
                | SgNodeKind::PointLightByIndex
                | SgNodeKind::ShadowAtten
                | SgNodeKind::TangentNormalToWorld
                | SgNodeKind::Dpdx
                | SgNodeKind::Dpdy
                | SgNodeKind::Fwidth
                | SgNodeKind::SurfaceOutput
                | SgNodeKind::GlassOutput
                | SgNodeKind::PostOutput
                // Функции (SG19): вызов — только фрагментная стадия surface-
                // корней; вход/выход живут в .gsf, чьё тело эмитится во fs.
                | SgNodeKind::FunctionInput { .. }
                | SgNodeKind::FunctionOutput { .. }
                | SgNodeKind::FunctionCall { .. }
                // Кастомные параметры (42a/42b): читают буферы блоков по obj —
                // varying живёт только в фрагменте.
                | SgNodeKind::SurfaceParameters { .. }
                | SgNodeKind::MaterialParameters { .. }
        )
    }

    /// Нода доступна только в compute-классе (SG15): chain_out пишет
    /// compute-шаблон, фрагментным его биндинга не достаётся.
    pub fn compute_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::ComputeOutput
                | SgNodeKind::PixelCoord
                | SgNodeKind::DepthLoad
                | SgNodeKind::Gbuffer1Load
                | SgNodeKind::PyramidLoad
                | SgNodeKind::TextureLevels
                | SgNodeKind::ChainLoad
        )
    }

    /// Нода vertex-стадии (SG18b): в фрагментных цепочках запрещена —
    /// vs_pos/vs_nrm/vs_tan живут только внутри vs-функций.
    pub fn vertex_only(&self) -> bool {
        matches!(
            self,
            SgNodeKind::VertexOutput
                | SgNodeKind::VertexPosition
                | SgNodeKind::VertexNormal
                | SgNodeKind::VertexTangent
        )
    }

    /// Нода допустима в vertex-цепочке (SG18b): только то, чей WGSL валиден
    /// и осмыслен в vs-функции mesh.wgsl — `object`/`frame`/страница
    /// параметров доступны всей модуле, производные (textureSample, dpdx)
    /// в vertex запрещены WGSL, экранных ресурсов у vs нет.
    pub fn vertex_allowed(&self) -> bool {
        matches!(
            self,
            // Выход и входы стадии.
            SgNodeKind::VertexOutput
                | SgNodeKind::VertexPosition
                | SgNodeKind::VertexNormal
                | SgNodeKind::VertexTangent
                // Материал, время и UV — читаются из object/frame/in, в vs есть.
                | SgNodeKind::ObjectAlbedo
                | SgNodeKind::ObjectRoughness
                | SgNodeKind::ObjectMetalness
                | SgNodeKind::ObjectEmissive
                | SgNodeKind::Time
                | SgNodeKind::Uv
                // Константы и динамические параметры (uniform-страница SG8/17a).
                | SgNodeKind::ConstantScalar { .. }
                | SgNodeKind::ConstantColor { .. }
                | SgNodeKind::ConstantVec2 { .. }
                // Константа графа (SG22e): читает только шапку модуля.
                | SgNodeKind::NamedConst { .. }
                | SgNodeKind::ParamScalar { .. }
                | SgNodeKind::ParamInt { .. }
                | SgNodeKind::ParamBool { .. }
                | SgNodeKind::ParamVec2 { .. }
                | SgNodeKind::ParamVec3 { .. }
                | SgNodeKind::ParamColor { .. }
                // Переключатель (SG11b) — структурный, сам ресурсов не читает.
                | SgNodeKind::StaticSwitch { .. }
                // Цикл (SG12) — чистая управляющая конструкция.
                | SgNodeKind::Loop { .. }
        ) || self.pure_math()
    }

    /// Чистая математика/логика: не читает ни буферов, ни текстур — любой
    /// стадии годится (SG18b).
    fn pure_math(&self) -> bool {
        !self.fragment_only()
            && !self.compute_only()
            && !self.vertex_only()
            && !matches!(
                self,
                // Служебные и не-математические варианты, не входящие в whitelist:
                // SampleNormal и прочие текстуры уже покрыты fragment_only,
                // тут — ноды, читающие экран/свет/камеру и параметры-текстуры.
                // Uv в whitelist (in.uv есть и в vs); WorldPos/Normal —
                // фрагментные поля VsOutGBuffer, в vs их нет.
                SgNodeKind::SceneColor
                    | SgNodeKind::SceneDepth
                    | SgNodeKind::SampleTextureLevel
                    | SgNodeKind::TextureLoad
                    | SgNodeKind::TextureDimensions
                    | SgNodeKind::SunDirection
                    | SgNodeKind::SunColor
                    | SgNodeKind::AmbientSky
                    | SgNodeKind::AmbientGround
                    | SgNodeKind::CameraPos
                    | SgNodeKind::FovTan
                    | SgNodeKind::CameraAspect
                    | SgNodeKind::LinearDepth
                    | SgNodeKind::WorldFromDepth
                    | SgNodeKind::ViewFromDepth
                    | SgNodeKind::SkyRadiance
                    | SgNodeKind::ProjectToUv
                    | SgNodeKind::TangentNormalToWorld
                    | SgNodeKind::TangentWorld
                    | SgNodeKind::WorldPos
                    | SgNodeKind::Normal
            )
    }

    /// WGSL-выражение ноды с подставленными выражениями входов. `dom` —
    /// доминирующий тип входов (сплат литералов: pow требует совпадения).
    /// Категории — цепочка до первого попадания; ноды, эмитящиеся вне expr
    /// (Loop — много-стейтментно в surface_block/Codegen::loop_lines;
    /// параметры SG8 и переключатель SG11b — в Codegen::out_expr, им нужны
    /// таблица статов/params), дают пустую строку.
    /// эмиссия выражения узла: единый словарь кодогена шаблонов и свободных
    /// графов (SG20a) — universal-ветка вызывает её же, чтобы значения узлов
    /// совпадали байт-в-байт с шаблонным кодогеном.
    pub(crate) fn expr(&self, ins: &[String], out: usize, dom: SgType) -> String {
        self.expr_input(ins, out)
            .or_else(|| self.expr_compute(ins, out))
            .or_else(|| self.expr_texture(ins, out))
            .or_else(|| self.expr_constant())
            .or_else(|| self.expr_math(ins, dom))
            .or_else(|| self.expr_vector(ins, out))
            .or_else(|| self.expr_frame(ins, out))
            .or_else(|| self.expr_engine(ins))
            .unwrap_or_default()
    }

    /// Атрибуты поверхности и объекта.
    fn expr_input(&self, _ins: &[String], _out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::Uv => "in.uv".into(),
            SgNodeKind::WorldPos => "in.world".into(),
            SgNodeKind::Normal => "in.normal".into(),
            // Vertex-стадия (SG18b): локалы vs-функции (после скина,
            // до деформации и model-трансформа).
            SgNodeKind::VertexPosition => "vs_pos".into(),
            SgNodeKind::VertexNormal => "vs_nrm".into(),
            SgNodeKind::VertexTangent => "vs_tan".into(),
            // Интерполяция вершинного тангента (SG18a); только surface.
            SgNodeKind::TangentWorld => "in.tangent".into(),
            SgNodeKind::Time => "frame.params.x".into(),
            SgNodeKind::ObjectAlbedo => "object.albedo.rgb".into(),
            SgNodeKind::ObjectRoughness => "object.params.x".into(),
            SgNodeKind::ObjectMetalness => "object.params.y".into(),
            SgNodeKind::ObjectEmissive => "object.params.z".into(),
            // Аргумент функции (SG19): голый идентификатор параметра
            // эмиттированной fn. Имя валидируется на кодогене.
            SgNodeKind::FunctionInput { name, .. } => name.clone(),
            // Свободные графы (SG20a): поле входа (корень всегда «in») и
            // дословный путь ресурса.
            SgNodeKind::FreeIn { name, .. } => format!("in.{name}"),
            SgNodeKind::FreeGlobal { path, .. } => path.clone(),
            _ => return None,
        })
    }

    /// Compute-ноды (SG15b): textureLoad по фиксированным биндингам
    /// compute_graph.wgsl. textureSample здесь невозможен (нет производных).
    fn expr_compute(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::PixelCoord => "vec2f(gid.xy)".into(),
            SgNodeKind::DepthLoad => format!("textureLoad(g_depth, vec2i({}), 0)", ins[0]),
            SgNodeKind::Gbuffer1Load => {
                let load = format!("textureLoad(g_normal_rough, vec2i({}), 0)", ins[0]);
                match out {
                    0 => format!("{load}.xyz"),
                    _ => format!("{load}.w"),
                }
            }
            SgNodeKind::PyramidLoad => {
                let mip = format!("u32(max({}, 0.0))", ins[1]);
                format!("textureLoad(g_depth_pyramid, vec2i({}), {}).x", ins[0], mip)
            }
            SgNodeKind::TextureLevels => "f32(textureNumLevels(g_depth_pyramid))".into(),
            SgNodeKind::ChainLoad => format!("textureLoad(chain_in, vec2i({}), 0)", ins[0]),
            _ => return None,
        })
    }

    /// Выборки текстур и чтение кадра сцены.
    fn expr_texture(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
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
            // Слой — дословно (i32-выражение: ребро от FunctionInput i32
            // или дефолт «слой материала»; скаляр-константа даёт naga-ошибку
            // — тип честно проверяется на компиляции).
            SgNodeKind::SampleTextureLayer => {
                // Только surface-шаблон (material_tex/material_sampler);
                // слой — дословно (FunctionInput i32 или дефолт материала).
                let sample = format!(
                    "textureSample(material_tex, material_sampler, {}, {})",
                    ins[0], ins[1]
                );
                match out {
                    0 => format!("{sample}.rgb"),
                    _ => format!("{sample}.a"),
                }
            }
            SgNodeKind::MaterialLayer => "i32(object.info.w + 0.5)".to_string(),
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
            SgNodeKind::SampleTextureLevel => format!(
                "textureSampleLevel(scene_color, linear_sampler, {}, {}).rgb",
                ins[0], ins[1]
            ),
            SgNodeKind::TextureLoad => format!(
                "textureLoad(g_depth, vec2i({} * vec2f(textureDimensions(g_depth))), 0)",
                ins[0]
            ),
            SgNodeKind::SceneDepth => format!(
                "linear_depth(textureLoad(g_depth, vec2i({} * vec2f(textureDimensions(g_depth))), 0))",
                ins[0]
            ),
            _ => return None,
        })
    }

    /// Литералы-константы (инлайнятся без let).
    fn expr_constant(&self) -> Option<String> {
        Some(match self {
            SgNodeKind::ConstantScalar { value } => fmt_f32(*value),
            SgNodeKind::ConstantColor { value } => format!(
                "vec3f({}, {}, {})",
                fmt_f32(value[0]),
                fmt_f32(value[1]),
                fmt_f32(value[2])
            ),
            SgNodeKind::ConstantVec2 { value } => {
                format!("vec2f({}, {})", fmt_f32(value[0]), fmt_f32(value[1]))
            }
            // Имя константы (SG22e): объявление едет шапкой модуля
            // (ShaderGraph::consts); имя сверяется с таблицей на кодогене.
            SgNodeKind::NamedConst { name, .. } => name.clone(),
            _ => return None,
        })
    }

    /// Арифметика и математические функции (полиморфные по доминирующему
    /// типу входов).
    fn expr_math(&self, ins: &[String], dom: SgType) -> Option<String> {
        Some(match self {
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
            SgNodeKind::Cos => format!("cos({})", ins[0]),
            SgNodeKind::Tan => format!("tan({})", ins[0]),
            SgNodeKind::Normalize => format!("normalize({})", ins[0]),
            SgNodeKind::Length => format!("length({})", ins[0]),
            SgNodeKind::Step => format!("step({}, {})", ins[0], ins[1]),
            SgNodeKind::Dot => format!("dot({}, {})", ins[0], ins[1]),
            SgNodeKind::Cross => format!("cross({}, {})", ins[0], ins[1]),
            SgNodeKind::Reflect => format!("reflect({}, {})", ins[0], ins[1]),
            SgNodeKind::Fresnel => format!(
                "({} + (1.0 - {}) * pow(1.0 - saturate({}), {}))",
                ins[1],
                ins[1],
                ins[0],
                splat("5.0", SgType::Scalar, dom)
            ),
            SgNodeKind::Clamp => format!("clamp({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Sqrt => format!("sqrt({})", ins[0]),
            SgNodeKind::Exp => format!("exp({})", ins[0]),
            SgNodeKind::Exp2 => format!("exp2({})", ins[0]),
            SgNodeKind::Log => format!("log({})", ins[0]),
            SgNodeKind::Log2 => format!("log2({})", ins[0]),
            SgNodeKind::InverseSqrt => format!("inverseSqrt({})", ins[0]),
            SgNodeKind::Sign => format!("sign({})", ins[0]),
            SgNodeKind::Ceil => format!("ceil({})", ins[0]),
            SgNodeKind::Round => format!("round({})", ins[0]),
            SgNodeKind::Trunc => format!("trunc({})", ins[0]),
            SgNodeKind::Mod => {
                format!("({} - {} * floor({} / {}))", ins[0], ins[1], ins[0], ins[1])
            }
            SgNodeKind::Atan => format!("atan({})", ins[0]),
            SgNodeKind::Atan2 => format!("atan2({}, {})", ins[0], ins[1]),
            SgNodeKind::Asin => format!("asin({})", ins[0]),
            SgNodeKind::Acos => format!("acos({})", ins[0]),
            SgNodeKind::Distance => format!("distance({}, {})", ins[0], ins[1]),
            // Каст свободного графа (SG20c): дословный вызов приведения.
            SgNodeKind::Cast { ty } => format!("{ty}({})", ins[0]),
            // Вызов/доступ свободного графа (SG20d).
            SgNodeKind::FreeCall { name, .. } => {
                format!("{name}({})", ins.join(", "))
            }
            SgNodeKind::FreeAccess { path } => {
                let mut out = path.clone();
                for (i, arg) in ins.iter().enumerate() {
                    out = out.replace(&format!("{{{i}}}"), arg);
                }
                out
            }
            SgNodeKind::Dpdx => format!("dpdx({})", ins[0]),
            SgNodeKind::Dpdy => format!("dpdy({})", ins[0]),
            SgNodeKind::Fwidth => format!("fwidth({})", ins[0]),
            _ => return None,
        })
    }

    /// Сборка/разбор векторов и тангент-фрейм.
    fn expr_vector(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::TangentNormalToWorld => {
                // Cotangent-фрейм (тот же, что в SURFACE_EPILOGUE), одним
                // выражением; (0,0,1) на входе возвращает геометрическую.
                let n = &ins[0];
                format!(
                    "normalize(normalize(dpdx(in.world) * dpdy(in.uv).y - dpdy(in.world) * dpdx(in.uv).y) * {n}.x + normalize(dpdy(in.world) * dpdx(in.uv).x - dpdx(in.world) * dpdx(in.uv).y) * {n}.y + in.normal * {n}.z)"
                )
            }
            SgNodeKind::SplitVec2 => format!("{}.{}", ins[0], ["x", "y"][out]),
            SgNodeKind::SplitVec3 => format!("{}.{}", ins[0], ["x", "y", "z"][out]),
            SgNodeKind::SplitVec4 => format!("{}.{}", ins[0], ["x", "y", "z", "w"][out]),
            SgNodeKind::CombineVec2 => format!("vec2f({}, {})", ins[0], ins[1]),
            SgNodeKind::CombineVec3 => format!("vec3f({}, {}, {})", ins[0], ins[1], ins[2]),
            SgNodeKind::Luminance => {
                format!("dot({}, vec3f(0.2126, 0.7152, 0.0722))", ins[0])
            }
            SgNodeKind::CombineVec4 => {
                format!("vec4f({}, {}, {}, {})", ins[0], ins[1], ins[2], ins[3])
            }
            _ => return None,
        })
    }

    /// Освещение (SG12): значения кадра (Frame-uniform) и хелперы
    /// mesh.wgsl. PointLightByIndex — динамическая индексация
    /// uniform-массива, как в light.wgsl; отрицательный index клампим.
    fn expr_frame(&self, ins: &[String], out: usize) -> Option<String> {
        Some(match self {
            SgNodeKind::SunDirection => "frame.sun_dir.xyz".into(),
            SgNodeKind::SunColor => "(frame.sun_color.rgb * frame.sun_dir.w)".into(),
            SgNodeKind::AmbientSky => "frame.ambient_sky.rgb".into(),
            SgNodeKind::AmbientGround => "frame.ambient_ground.rgb".into(),
            SgNodeKind::CameraPos => "frame.camera_pos.xyz".into(),
            SgNodeKind::FovTan => "frame.fog.z".into(),
            SgNodeKind::CameraAspect => "frame.misc.z".into(),
            SgNodeKind::NumPointLights => "frame.params.w".into(),
            SgNodeKind::ShadowAtten => format!("sg_custom_shadow({})", ins[0]),
            SgNodeKind::PointLightByIndex => {
                let idx = format!("u32(max({}, 0.0))", ins[0]);
                match out {
                    0 => format!("point_lights[{idx}].pos_radius.xyz"),
                    1 => format!("point_lights[{idx}].pos_radius.w"),
                    _ => format!("point_lights[{idx}].color.rgb"),
                }
            }
            _ => return None,
        })
    }

    /// Хелперы движка (SG13e): вызовы готовых функций common.wgsl — ноль
    /// нового WGSL, единая семантика с рукописными пассами.
    fn expr_engine(&self, ins: &[String]) -> Option<String> {
        Some(match self {
            SgNodeKind::WorldFromDepth => format!("world_pos({}, {})", ins[0], ins[1]),
            SgNodeKind::ViewFromDepth => format!("view_pos({}, {})", ins[0], ins[1]),
            SgNodeKind::ProjectToUv => format!("project_to_uv({})", ins[0]),
            SgNodeKind::EdgeFade => format!("edge_fade({}, {})", ins[0], ins[1]),
            SgNodeKind::Hash12 => format!("hash12({})", ins[0]),
            SgNodeKind::LinearDepth => format!("linear_depth({})", ins[0]),
            SgNodeKind::SkyRadiance => format!("sky_radiance({}, {})", ins[0], ins[1]),
            SgNodeKind::OctDecode => format!("oct_decode({})", ins[0]),
            SgNodeKind::OctNormalWorld => format!("oct_normal_world({})", ins[0]),
            SgNodeKind::PointLightFalloff => {
                format!("point_light_falloff({}, {})", ins[0], ins[1])
            }
            SgNodeKind::FresnelSchlickVec => {
                format!("fresnel_schlick({}, {})", ins[0], ins[1])
            }
            SgNodeKind::AcesTonemap => format!("tonemap_aces({})", ins[0]),
            SgNodeKind::Grade => format!("apply_grade({})", ins[0]),
            SgNodeKind::Vignette => format!("apply_vignette({}, {})", ins[0], ins[1]),
            _ => return None,
        })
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
    /// Дефолты входов этой ноды (аналог «Default Value» в UE): имя порта →
    /// WGSL-выражение, используется когда ребро не подключено. Пусто —
    /// статический дефолт портовой таблицы ([`SgPort::default`]).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
}

impl SgNode {
    /// Новый узел без переопределённых дефолтов входов.
    pub fn new(id: u64, pos: [f32; 2], kind: SgNodeKind) -> Self {
        SgNode {
            id,
            pos,
            kind,
            defaults: BTreeMap::new(),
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

/// Шейдер-граф как ассет .gsg.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderGraph {
    pub version: u32,
    pub kind: SgKind,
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

impl ShaderGraph {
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
            fg.append_structure_key(&BTreeMap::new(), fns, visited, out);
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
                SgParamValue::Texture(p) => buf.extend_from_slice(p.as_bytes()),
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

    /// Нужна ли декларация sg_params (SG8): узлы-параметры или константы в
    /// uniform-странице (SG17a).
    pub fn params_use(&self) -> bool {
        self.nodes.iter().any(|n| {
            matches!(
                n.kind,
                SgNodeKind::ParamScalar { .. }
                    | SgNodeKind::ParamInt { .. }
                    | SgNodeKind::ParamBool { .. }
                    | SgNodeKind::ParamVec2 { .. }
                    | SgNodeKind::ParamVec3 { .. }
                    | SgNodeKind::ParamColor { .. }
                    | SgNodeKind::ParamTexture { .. }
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
    /// Узел тела Loop потребляется снаружи цикла (SG12): тело эмитится
    /// внутри for-блока — внешний читатель видел бы let вне скоупа.
    LoopBodyLeak { node: u64, loop_node: u64 },
    /// Выход index цикла прочитан вне тела этого цикла (SG12): индекс
    /// существует только внутри for-блока.
    LoopIndexLeak { node: u64, loop_node: u64 },
    /// Вложенный Loop в теле другого Loop (SG12, не поддерживается в v1).
    LoopNested { node: u64 },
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
            SgError::LoopNested { node } => {
                write!(f, "узел {node}: вложенный цикл в теле другого цикла")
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

/// WGSL-идентификатор функции из имени графа: не-буквоцифры → '_', плюс
/// префикс. Пустое имя → «fn».
pub(crate) fn sanitize_fn_name(name: &str) -> String {
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty() {
        s.push_str("fn");
    }
    if s.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    s
}

/// Публичная обёртка (импортёр рукописных шейдеров, SG19c).
pub fn fmt_f32_public(v: f32) -> String {
    fmt_f32(v)
}

/// Человекочитаемое имя f32 для WGSL-литерала («3» → «3.0»).
pub(crate) fn fmt_f32(v: f32) -> String {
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

/// Ссылки sg{id}_{порт} в WGSL-выражении (достижимость переопределений
/// дефолтов пинов, SG19c).
pub(crate) fn scan_sg_refs(expr: &str) -> Vec<u64> {
    let b = expr.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 1 < b.len() {
        if b[i] == b's' && b[i + 1] == b'g' && b.get(i + 2).is_some_and(|c| c.is_ascii_digit()) {
            let mut j = i + 2;
            while b.get(j).is_some_and(|c| c.is_ascii_digit()) {
                j += 1;
            }
            if b.get(j) == Some(&b'_') {
                let id_end = j;
                j += 1;
                while b.get(j).is_some_and(|c| c.is_ascii_digit()) {
                    j += 1;
                }
                if let Ok(id) = expr[i + 2..id_end].parse::<u64>() {
                    out.push(id);
                }
                i = j;
                continue;
            }
        }
        i += 1;
    }
    out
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
/// Статические параметры — по дефолтам, без кастомных параметров и функций
/// (панель/тесты; рантайм — [`fragment_source_with`]). Графы с FunctionCall
/// дают [`SgError::FnMissing`] (SG19), с нодой «Параметры поверхности» —
/// [`SgError::BadParam`] (42a): layout кадра кодогену не передан.
pub fn fragment_source(base: &str, graph: Option<&ShaderGraph>) -> Result<String, SgError> {
    match graph {
        None => Ok(base.to_string()),
        Some(g) => generate_fragment(
            base,
            g,
            &g.resolve_statics(&BTreeMap::new()),
            false,
            &NoFnSource,
            &SgCustomParams::default(),
        ),
    }
}

/// То же с конкретными значениями статических параметров (SG11b): вариант
/// пайплайна компилируется под свой набор статов. `fns` резолвит тела
/// функций (SG19), `custom` — смещения кастомных параметров (42a).
pub fn fragment_source_with(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    generate_fragment(base, graph, statics, false, fns, custom)
}

/// Код для экспорта в .wgsl (SG14c): константы-слоты SG17a инлайнятся
/// литералами — сырой шейдер получает нулевую страницу sg_params, чтения
/// страницы в нём дали бы нули. Кастомных параметров нет (SG42a: экспорт
/// графов с нодой «Параметры поверхности» даст ошибку — layout у экспорта
/// отсутствует).
pub fn fragment_source_export(
    base: &str,
    graph: &ShaderGraph,
    fns: &dyn SgFnSource,
) -> Result<String, SgError> {
    generate_fragment(
        base,
        graph,
        &graph.resolve_statics(&BTreeMap::new()),
        true,
        fns,
        &SgCustomParams::default(),
    )
}

/// План функций графа (SG19): все вызовы (включая вложенные — из тел
/// самих функций) в детерминированном порядке обнаружения, с уникальными
/// WGSL-именами `sg_fn_*`.
struct FnPlan {
    /// (uid, путь) → имя `sg_fn_*` (без префикса «sg_fn_»).
    names: HashMap<(u64, String), String>,
    /// Тела в порядке эмиссии: (имя, uid, путь).
    order: Vec<(String, u64, String)>,
}

fn plan_functions(root: &ShaderGraph, fns: &dyn SgFnSource) -> Result<FnPlan, SgError> {
    let mut names = HashMap::new();
    let mut order = Vec::new();
    let mut used: BTreeSet<String> = BTreeSet::new();
    let mut stack: Vec<String> = Vec::new(); // пути в текущей цепочке — циклы
    visit_graph(root, fns, &mut names, &mut order, &mut used, &mut stack)?;
    Ok(FnPlan { names, order })
}

/// Рекурсивный обход цепочки вызовов (планирование имён).
fn visit_graph(
    g: &ShaderGraph,
    fns: &dyn SgFnSource,
    names: &mut HashMap<(u64, String), String>,
    order: &mut Vec<(String, u64, String)>,
    used: &mut BTreeSet<String>,
    stack: &mut Vec<String>,
) -> Result<(), SgError> {
    let mut calls: Vec<&SgNode> = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
        .collect();
    calls.sort_by_key(|n| n.id);
    for n in calls {
        let SgNodeKind::FunctionCall {
            name, uid, path, ..
        } = &n.kind
        else {
            continue;
        };
        let key = (*uid, path.clone());
        // Цикл — даже если функция уже запланирована: она в текущей цепочке.
        if stack.iter().any(|p| p == path) {
            return Err(SgError::FnCycle { path: path.clone() });
        }
        if names.contains_key(&key) {
            continue;
        }
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: n.id,
                path: path.clone(),
            });
        };
        // Имя: от имени графа-функции (name ноды — фолбэк), уникальное.
        let base = sanitize_fn_name(if fg.name.is_empty() { name } else { &fg.name });
        let mut candidate = base.clone();
        let mut i = 1u32;
        while !used.insert(candidate.clone()) {
            candidate = format!("{base}_{}", i);
            i += 1;
        }
        names.insert(key.clone(), candidate.clone());
        order.push((candidate, *uid, path.clone()));
        stack.push(path.clone());
        visit_graph(fg, fns, names, order, used, stack)?;
        stack.pop();
    }
    Ok(())
}

/// Тело одной функции (SG19): `fn sg_fn_<имя>(аргументы) -> тип` либо
/// (несколько выходов) return-структура `SgFnOut_<имя>` + fn. Тело —
/// Кана-эмиссия достижимого множества .gsf-графа, финалы — пины его
/// FunctionOutput.
fn fn_def(
    fname: &str,
    _uid: u64,
    path: &str,
    g: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    _inline_consts: bool,
    _fns: &dyn SgFnSource,
    fn_names: &HashMap<(u64, String), String>,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    // Константы функции — ВСЕГДА литералы: страница sg_params принадлежит
    // графу-потребителю (у .gsf её слотов нет; параметры запрещены, SG19).
    let ctx = Codegen::new_with_fns(g, statics, true, SgStage::Fragment, fn_names, custom)?;
    let out_id = ctx.output_id;
    let SgNodeKind::FunctionOutput { outputs } = &ctx.node(out_id).kind else {
        return Err(SgError::BadFunction {
            node: out_id,
            reason: "выход .gsf — не нода «Функция (выход)»".into(),
        });
    };
    if outputs.is_empty() {
        return Err(SgError::BadFunction {
            node: out_id,
            reason: "у функции нет выходных пинов".into(),
        });
    }
    // Аргументы: все FunctionInput .gsf по возрастанию id (канонический
    // порядок = порядок параметров).
    let args: Vec<&SgNode> = g
        .nodes
        .iter()
        .filter(|n| matches!(n.kind, SgNodeKind::FunctionInput { .. }))
        .collect();
    // Валидация имён аргументов: идентификатор, не занят глобалами.
    const RESERVED: &[&str] = &[
        "fn",
        "var",
        "let",
        "const",
        "return",
        "struct",
        "if",
        "else",
        "for",
        "while",
        "loop",
        "in",
        "out",
        "frame",
        "object",
        "instance",
        "gid",
        "material_tex",
        "material_sampler",
        "sg_params",
        "scene_color",
        "linear_sampler",
        "true",
        "false",
        "self",
        "type",
        "as",
    ];
    for a in &args {
        let SgNodeKind::FunctionInput { name, .. } = &a.kind else {
            continue;
        };
        if !name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(SgError::BadFunction {
                node: a.id,
                reason: format!("имя аргумента «{name}» — не идентификатор WGSL"),
            });
        }
        if RESERVED.contains(&name.as_str()) {
            return Err(SgError::BadFunction {
                node: a.id,
                reason: format!("имя аргумента «{name}» занято"),
            });
        }
    }
    let mut text = String::new();
    // Return-структура для нескольких выходов.
    let struct_name = format!("SgFnOut_{fname}");
    if outputs.len() > 1 {
        text.push_str(&format!("struct {struct_name} {{\n"));
        for p in outputs {
            text.push_str(&format!("    {}: {},\n", p.name, p.ty));
        }
        text.push_str("}\n\n");
    }
    let sig: Vec<String> = args
        .iter()
        .map(|a| match &a.kind {
            SgNodeKind::FunctionInput { name, ty, .. } => format!("{name}: {ty}"),
            _ => unreachable!(),
        })
        .collect();
    let ret = if outputs.len() == 1 {
        outputs[0].ty.clone()
    } else {
        struct_name.clone()
    };
    text.push_str(&format!(
        "// Функция «{}» (SG19): {} → {} аргументов (сгенерировано, не правится руками).\n",
        if g.name.is_empty() { path } else { &g.name },
        path,
        args.len()
    ));
    text.push_str(&format!(
        "fn sg_fn_{fname}({}) -> {ret} {{\n",
        sig.join(", ")
    ));
    let mut lines = emit_body(
        &ctx,
        g,
        format!(
            "    // Тело функции «{}»: {} нод (сгенерировано, не правится руками).",
            g.name,
            ctx.reachable.len()
        ),
    )?;
    // Финалы: один выход — return выражения; несколько — именованный
    // структурный литерал WGSL `SgFnOut_x { p0: …, p1: … }`.
    let finals: Vec<String> = ctx
        .node(out_id)
        .kind
        .inputs()
        .iter()
        .map(|port| ctx.input_expr(out_id, port))
        .collect::<Result<_, _>>()?;
    if outputs.len() == 1 {
        lines.push(format!("    return {};", finals[0]));
    } else {
        lines.push(format!("    return {struct_name}({});", finals.join(", ")));
    }
    for l in lines {
        text.push_str(&l);
        text.push('\n');
    }
    text.push_str("}\n\n");
    Ok(text)
}

fn generate_fragment(
    base: &str,
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    fns: &dyn SgFnSource,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    if graph.kind == SgKind::Function {
        return Err(SgError::BadFunction {
            node: 0,
            reason: "граф-функция не рендерится сам — вызывай его нодой «Вызов функции»".into(),
        });
    }
    let begin = base
        .find(SG_BEGIN)
        .expect("mesh.wgsl: нет маркера %SG_BEGIN%");
    let end = base.find(SG_END).expect("mesh.wgsl: нет маркера %SG_END%");
    assert!(begin < end, "mesh.wgsl: маркеры %SG_*% перепутаны");

    // Функции (SG19): тела всех вызовов (включая вложенные) до блока.
    let plan = plan_functions(graph, fns)?;
    let mut fn_defs = String::new();
    for (fname, uid, path) in &plan.order {
        let Some(fg) = fns.resolve_fn(*uid, path) else {
            return Err(SgError::FnMissing {
                node: 0,
                path: path.clone(),
            });
        };
        fn_defs.push_str(&fn_def(
            fname,
            *uid,
            path,
            fg,
            statics,
            inline_consts,
            fns,
            &plan.names,
            custom,
        )?);
    }

    let block = surface_block(graph, statics, inline_consts, fns, &plan.names, custom)?;
    let mut out = String::with_capacity(base.len() + block.len() + fn_defs.len());
    out.push_str(&base[..begin]);
    out.push_str(&block);
    out.push_str(&base[end + SG_END.len()..]);
    // Vertex-стадия (SG18b): один и тот же блок — в ОБЕИ vs-функции
    // (vs_mesh и vs_mesh_skinned). Нет ноды VertexOutput — маркеры пусты.
    let vblock = vertex_block(graph, statics, inline_consts, custom)?;
    out = replace_all_spans(&out, SG_VS_BEGIN, SG_VS_END, &vblock);
    // Параметры (SG8) и константы в странице (SG17a): var<uniform> обязан
    // жить на уровне модуля (блок маркеров — внутри функции), поэтому
    // декларация дописывается сверху. Графы без Param*-нод и констант
    // декларации не получают (биндинг не нужен).
    if graph.params_use() {
        out.insert_str(0, &sg_params_decls(graph.kind));
    }
    // Константы графа (SG22e): объявления уровня модуля — чтения NamedConst
    // в блоке ссылаются на имена. Как sg_params: граф без констант шапки
    // не получает.
    if !graph.consts.is_empty() {
        let mut header = String::new();
        for c in &graph.consts {
            header.push_str(&c.wgsl_decl());
            header.push('\n');
        }
        out.insert_str(0, &header);
    }
    // Кастомные параметры (42a/42b): буферы блоков тоже уровня модуля —
    // графам с соответствующими нодами; остальным биндинг не объявляется.
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::SurfaceParameters { .. }))
    {
        out.insert_str(0, &surface_params_decls(custom));
    }
    if graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::MaterialParameters { .. }))
    {
        out.insert_str(0, &material_params_decls(custom));
    }
    // Тени (SG12c) + тела функций (SG19): оба фрагмента встают после
    // раскрытия #import; функции ПОСЛЕ теневых деклараций — тело функции
    // может звать sg_custom_shadow.
    let has_shadow = graph
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
        || plan.order.iter().any(|(_, uid, path)| {
            fns.resolve_fn(*uid, path).is_some_and(|fg| {
                fg.nodes
                    .iter()
                    .any(|n| matches!(n.kind, SgNodeKind::ShadowAtten))
            })
        });
    if has_shadow || !fn_defs.is_empty() {
        let at = out
            .rfind("\n#import")
            .map(|i| out[i..].find('\n').map_or(out.len(), |j| i + j + 1))
            .unwrap_or(0);
        let mut insert = String::new();
        if has_shadow {
            insert.push_str(SG_SHADOW_DECLS);
        }
        insert.push_str(&fn_defs);
        out.insert_str(at, &insert);
    }
    Ok(out)
}

/// Заменяет содержимое ВСЕХ спанов `begin…end` на `block` (сами маркеры
/// вырезаются, как и у фрагментного блока). Vertex-маркеры живут в двух
/// vs-функциях — блок вставляется в обе.
fn replace_all_spans(base: &str, begin: &str, end: &str, block: &str) -> String {
    let mut out = String::with_capacity(base.len() + 2 * block.len());
    let mut rest = base;
    while let (Some(b), Some(e)) = (rest.find(begin), rest.find(end)) {
        if b >= e {
            break;
        }
        out.push_str(&rest[..b]);
        out.push_str(block);
        rest = &rest[e + end.len()..];
    }
    out.push_str(rest);
    out
}

/// Декларация страницы параметров (SG8). Биндинг зависит от класса графа:
/// Surface — b3 свободный слот bgl_geometry_sg, Glass — b5 bgl_glass_sg,
/// Post — b4 bgl_sg_post, Compute — b5 bgl_sg_compute.
pub(crate) fn sg_params_decls(kind: SgKind) -> String {
    let binding = match kind {
        SgKind::Surface => 3,
        SgKind::Glass => 5,
        SgKind::Post => 4,
        SgKind::Compute => 5,
        // Функция своей страницы не имеет (параметры запрещены, SG19).
        SgKind::Function => 3,
        // Свободный граф (SG20a) тоже — ресурсов страниц не занимает.
        SgKind::Free => 3,
    };
    format!(
        "// Параметры и константы шейдер-графа (SG8/SG17a): страница uniform \
         кадра; строки 0..{MAX_SG_PARAMS} — параметры (позиция в таблице \
         params), {MAX_SG_PARAMS}..{SG_PAGE_ROWS} — константы (позиция по \
         возрастанию id ноды).\n\
         struct SgParams {{\n    data: array<vec4f, {SG_PAGE_ROWS}>,\n}}\n\
         @group(1) @binding({binding}) var<uniform> sg_params: SgParams;\n\n"
    )
}

/// Декларация буфера кастомных параметров поверхностей (42a) — b9.
pub(crate) fn surface_params_decls(custom: &SgCustomParams) -> String {
    custom_params_decls(
        custom.block_rows_of(true),
        9,
        "sg_surface_params",
        "поверхностей (42a)",
    )
}

/// Декларация буфера материальных параметров (42b) — b10, зеркально
/// поверхностному.
pub(crate) fn material_params_decls(custom: &SgCustomParams) -> String {
    custom_params_decls(
        custom.block_rows_of(false),
        10,
        "sg_material_params",
        "материала (42b)",
    )
}

/// Общая форма декларации (42a/42b): плоский array<vec4<u32>> (элемент
/// 16 Б — min_binding_size лейаута не зависит от layout), блоки по строкам
/// на инстанс, индекс — obj (flat-индекс из vs).
fn custom_params_decls(rows: u32, binding: u32, name: &str, what: &str) -> String {
    format!(
        "// Кастомные параметры {what}: блоки по {rows} строк vec4<u32>          на инстанс — built-in (object_id, surface_index, instance,          material_slot) + по слову u32 на параметр layout'а проекта          («Мир → Кастомные параметры»). Индекс блока — obj (flat из vs).
         @group(1) @binding({binding}) var<storage, read> {name}: array<vec4<u32>>;

"
    )
}

/// Sidecar переопределённых дефолтов пинов: (id, порт, выражение) в
/// каноническом порядке — детерминированный экспорт при любом порядке
/// нод в модели.
fn defaults_sidecar(graph: &ShaderGraph) -> Vec<(u64, String, String)> {
    let mut out: Vec<(u64, String, String)> = graph
        .nodes
        .iter()
        .flat_map(|n| {
            n.defaults
                .iter()
                .map(move |(port, expr)| (n.id, port.clone(), expr.clone()))
        })
        .collect();
    out.sort();
    out
}

/// Тело блока поверхности: под ним fs_gbuffer ждёт sg_albedo/sg_rough/
/// sg_metal/sg_emissive. Отступ — как у кода fs_gbuffer (4 пробела).
fn surface_block(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    _fns: &dyn SgFnSource,
    fn_names: &HashMap<(u64, String), String>,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    let ctx = Codegen::new_with_fns(
        graph,
        statics,
        inline_consts,
        SgStage::Fragment,
        fn_names,
        custom,
    )?;
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}»: {} нод, {} связей (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len(),
            graph.edges.len()
        ),
    )?;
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

/// Тело vertex-стадии (SG18b): смещения позиции/нормали/тангента. Вставляется
/// в ОБЕ vs-функции mesh.wgsl между %SG_VS_BEGIN%/%SG_VS_END%; финалы —
/// операторы `vs_* = vs_* + …`. Нет ноды VertexOutput — пустая строка
/// (маркеры вырезаются, геометрия бит-в-бит прежняя).
fn vertex_block(
    graph: &ShaderGraph,
    statics: &BTreeMap<String, SgParamValue>,
    inline_consts: bool,
    custom: &SgCustomParams,
) -> Result<String, SgError> {
    let Some(out_node) = graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, SgNodeKind::VertexOutput))
    else {
        return Ok(String::new());
    };
    if graph.kind != SgKind::Surface {
        return Err(SgError::NodeKindForbidden {
            node: out_node.id,
            reason: "vertex-стадия доступна только в surface-графах".into(),
        });
    }
    let out_id = out_node.id;
    let ctx = Codegen::new(graph, statics, inline_consts, SgStage::Vertex, custom)?;
    let mut lines = emit_body(
        &ctx,
        graph,
        format!(
            "    // Шейдер-граф «{}» — vertex-стадия: {} нод (сгенерировано, не правится руками).",
            graph.name,
            ctx.reachable.len()
        ),
    )?;
    // Финальные операторы: смещение прибавляется к локалу vs-функции.
    const VARS: [&str; 3] = ["vs_pos", "vs_nrm", "vs_tan"];
    for (port, var) in ctx.node(out_id).kind.inputs().iter().zip(VARS) {
        let expr = ctx.input_expr(out_id, port)?;
        lines.push(format!("    {var} = {var} + {expr};"));
    }
    let mut s = lines.join("\n");
    s.push('\n');
    Ok(s)
}

/// Общий эмиттер тела блока (фрагмент и vertex, SG18b): шапка с именем
/// графа, sidecar дефолтов пинов и Кана-эмиссия достижимого множества.
fn emit_body<'g>(
    ctx: &Codegen<'g>,
    graph: &ShaderGraph,
    header: String,
) -> Result<Vec<String>, SgError> {
    let mut lines = Vec::new();
    lines.push(header);
    // Sidecar переопределённых дефолтов пинов («Детали»): реверс-парсер
    // восстанавливает по ним точные значения, включая литералы, — в коде
    // литерал неотличим от константы-ноды, а комментарий однозначен.
    for (id, port, expr) in defaults_sidecar(graph) {
        lines.push(format!("    // graphon-default: {id} {port} = {expr}"));
    }
    // Топологический порядок — готовое множество выбирается по минимальному
    // id: генерация детерминирована при любом порядке узлов в файле.
    let mut emitted = BTreeSet::new();
    let mut ready: BTreeSet<u64> = ctx
        .reachable
        .iter()
        .copied()
        // Узлы тела цикла (SG12) эмитятся внутри for-блока своего Loop.
        .filter(|&id| !ctx.is_loop_body_node(&id) && ctx.deps_ready(id, &emitted))
        .collect();
    while let Some(&id) = ready.iter().next() {
        ready.remove(&id);
        let node = ctx.node(id);
        if matches!(node.kind, SgNodeKind::Loop { .. }) {
            // Много-стейтментная эмиссия цикла: var/for/свёртка + тело.
            lines.extend(ctx.loop_lines(id)?);
            for nid in ctx.loops[&id].region.iter() {
                emitted.insert(*nid);
            }
        } else if let SgNodeKind::FunctionCall {
            name,
            uid,
            path,
            args,
            rets,
        } = &node.kind
        {
            // Вызов функции (SG19): один вызов на ноду — `let sg{id}_c =
            // sg_fn_x(args);` + разбор полей по портам (несколько выходов),
            // единственный выход — сразу в let sg{id}_0.
            let _ = name;
            let fname =
                ctx.fn_names
                    .get(&(*uid, path.clone()))
                    .ok_or_else(|| SgError::FnMissing {
                        node: id,
                        path: path.clone(),
                    })?;
            let mut argv = Vec::with_capacity(args.len());
            for p in node.kind.inputs().iter() {
                argv.push(ctx.input_expr(id, p)?);
            }
            let call = format!("sg_fn_{fname}({})", argv.join(", "));
            if rets.len() > 1 {
                lines.push(format!("    let sg{id}_c = {call};"));
                for (i, r) in rets.iter().enumerate() {
                    lines.push(format!("    let sg{id}_{i} = sg{id}_c.{};", r.name));
                }
            } else {
                lines.push(format!("    let sg{id}_0 = {call};"));
            }
        } else {
            let node = ctx.node(id);
            for out_port in 0..node.kind.outputs().len() {
                let expr = ctx.out_expr(id, out_port)?;
                lines.push(format!("    let sg{id}_{out_port} = {expr};"));
            }
        }
        emitted.insert(id);
        for dep in ctx.dependents(id) {
            let dep = *dep;
            if ctx.reachable.contains(&dep)
                && !ctx.is_loop_body_node(&dep)
                && ctx.deps_ready(dep, &emitted)
            {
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
    Ok(lines)
}

/// Регион тела узла [`SgNodeKind::Loop`] (SG12): узлы, эмитящиеся внутри
/// for-блока цикла, и их внешние зависимости (эмитятся до цикла).
struct LoopInfo {
    /// Узлы тела (предки порта body, кроме самого цикла).
    region: BTreeSet<u64>,
    /// Источники вне региона, от которых зависит тело: цикл ждёт их в Кана.
    external: BTreeSet<u64>,
}

/// Стадия кодогенерации (SG18b): фрагментный выход класса графа или
/// vertex-стадия (смещения вершин).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SgStage {
    Fragment,
    Vertex,
}

/// Контекст кодогенерации одного графа.
struct Codegen<'g> {
    nodes: BTreeMap<u64, &'g SgNode>,
    incoming: HashMap<(u64, u32), SgEdge>,
    /// Достижимое множество от выходной ноды (обратный обход).
    reachable: BTreeSet<u64>,
    /// Обратные списки Кана: источник → зависимые узлы.
    dependents: HashMap<u64, Vec<u64>>,
    /// Регионы циклов Loop (SG12) по id цикла.
    loops: BTreeMap<u64, LoopInfo>,
    /// ДИНАМИЧЕСКИЕ параметры в порядке uniform-страницы: сортировка по
    /// имени (индекс строки sg_params). Статические в страницу не входят.
    params: Vec<(&'g str, SgParamType)>,
    /// Значения статических параметров варианта (SG11b): имя → ≠0 = true.
    statics: BTreeMap<String, f32>,
    /// Имя сэмплера текстур в шаблоне: пост-шаблон биндит свой
    /// linear_sampler (g1b2), surface/glass — общий material_sampler (g0b4).
    sampler: &'static str,
    /// Константы в uniform-странице (SG17a): id ноды → (строка, суффикс
    /// чтения). Пустая карта — инлайн-литералы (экспорт/фолбэк сверх лимита).
    consts: HashMap<u64, (usize, &'static str)>,
    /// Класс графа — Compute (SG15): часть нод эмитит по-другому
    /// (ScreenSize читает глубину, scene_color в шаблоне нет).
    compute: bool,
    /// Планировщик функций (SG19): (uid, путь) → имя `sg_fn_*`; None —
    /// граф без функций (vertex-блок), вызов там недостижим.
    fn_names: HashMap<(u64, String), String>,
    /// Поверхностный набор кастомных параметров кадра (42a): смещения слов
    /// ноды «Параметры поверхности» резолвятся по нему.
    custom: &'g SgCustomParams,
    output_id: u64,
}

impl<'g> Codegen<'g> {
    fn new(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        stage: SgStage,
        custom: &'g SgCustomParams,
    ) -> Result<Self, SgError> {
        Self::new_with_fns(
            graph,
            statics_checked,
            inline_consts,
            stage,
            &HashMap::new(),
            custom,
        )
    }

    fn new_with_fns(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
        inline_consts: bool,
        stage: SgStage,
        fn_names: &HashMap<(u64, String), String>,
        custom: &'g SgCustomParams,
    ) -> Result<Self, SgError> {
        let nodes: BTreeMap<u64, &SgNode> = graph.nodes.iter().map(|n| (n.id, n)).collect();
        let (params, statics) = Self::build_param_tables(graph, statics_checked)?;
        let output_id = Self::find_output(graph, stage)?;
        let incoming = graph.incoming();
        let reachable = Self::collect_reachable(&nodes, &incoming, output_id, &statics)?;
        let (dependents, loops) = Self::build_topo(&nodes, &incoming, &reachable)?;
        Self::check_reachable(graph, &nodes, &reachable, &params, stage)?;

        // Константы в странице (SG17a): строки сразу после параметров,
        // порядок — по возрастанию id ([`ShaderGraph::buffered_consts`]).
        let consts: HashMap<u64, (usize, &'static str)> = if inline_consts {
            HashMap::new()
        } else {
            graph
                .buffered_consts()
                .into_iter()
                .enumerate()
                .map(|(i, (id, suffix, _))| (id, (MAX_SG_PARAMS + i, suffix)))
                .collect()
        };

        // Сэмплер текстур в шаблоне: пост-шаблон биндит свой linear_sampler
        // (g1b2), surface/glass — общий material_sampler (g0b4). Compute —
        // textureSample запрещён, сэмплерных нод нет (fragment_only) — имя
        // никогда не эмитится.
        let sampler = match graph.kind {
            SgKind::Post => "linear_sampler",
            SgKind::Compute => "linear_sampler",
            _ => "material_sampler",
        };
        Ok(Codegen {
            nodes,
            incoming,
            reachable,
            dependents,
            loops,
            params,
            statics,
            sampler,
            consts,
            compute: graph.kind == SgKind::Compute,
            fn_names: fn_names.clone(),
            custom,
            output_id,
        })
    }

    /// Таблица динамических параметров (uniform-страница, сортировка по
    /// имени) и карта статических значений варианта (≠0 = true). Кодоген
    /// может получить неканонизованный граф (превью панели) — сортирует сам.
    fn build_param_tables(
        graph: &'g ShaderGraph,
        statics_checked: &BTreeMap<String, SgParamValue>,
    ) -> Result<(Vec<(&'g str, SgParamType)>, BTreeMap<String, f32>), SgError> {
        // Таблица параметров (SG8): кодоген может получить неканонизованный
        // граф (превью панели до сохранения) — сортирует сам. Статические
        // (SG11b) в страницу не входят — их индексация не нужна.
        let mut params: Vec<(&str, SgParamType)> = graph
            .params
            .iter()
            .filter(|p| !p.is_static)
            .map(|p| (p.name.as_str(), p.default.ty()))
            .collect();
        params.sort_by(|a, b| a.0.cmp(b.0));
        if params.len() > MAX_SG_PARAMS {
            return Err(SgError::BadParams {
                reason: format!("параметров {}, лимит {MAX_SG_PARAMS}", params.len()),
            });
        }
        for (i, &(name, _)) in params.iter().enumerate() {
            if i + 1 < params.len() && params[i + 1].0 == name {
                return Err(SgError::BadParams {
                    reason: format!("дубль имени «{name}»"),
                });
            }
        }
        // Значения статов варианта: оверрайд уже выбран вызывающим
        // (resolve_statics), здесь — только скалярная проекция (≠0 = true).
        let mut statics = BTreeMap::new();
        for p in &graph.params {
            if !p.is_static {
                continue;
            }
            let v = match statics_checked.get(&p.name) {
                Some(v) => v.clone(),
                None => p.default.clone(),
            };
            let x = match v {
                SgParamValue::Scalar(x) => x,
                // Проекция не-скалярных типов на условие переключателя:
                // целое/флаг честные, векторы/цвет/текстура — всегда off
                // (переключаться вектором нет смысла, но граф валиден).
                SgParamValue::Int(x) => x.0 as f32,
                SgParamValue::Bool(b) => {
                    if b {
                        1.0
                    } else {
                        0.0
                    }
                }
                SgParamValue::Vec2(_) => 0.0,
                SgParamValue::Vec3(_) => 0.0,
                SgParamValue::Color(_) => 0.0,
                SgParamValue::Texture(_) => 0.0,
            };
            if !x.is_finite() {
                return Err(SgError::BadParams {
                    reason: format!("стат «{}» — NaN/∞", p.name),
                });
            }
            statics.insert(p.name.clone(), x);
        }
        for p in &graph.params {
            let finite = match &p.default {
                SgParamValue::Scalar(v) => v.is_finite(),
                SgParamValue::Int(_) | SgParamValue::Bool(_) => true,
                SgParamValue::Vec2(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Vec3(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Color(c) => c.iter().all(|v| v.is_finite()),
                SgParamValue::Texture(_) => true,
            };
            if !finite {
                return Err(SgError::BadParams {
                    reason: format!("дефолт «{}» — NaN/∞", p.name),
                });
            }
        }
        Ok((params, statics))
    }

    /// Выходная нода корневой стадии (SG18b): фрагментная — ровно одна по
    /// классу графа; vertex-стадия — ровно одна нода VertexOutput (её
    /// наличие проверяет vertex_block до вызова), только surface-графы.
    fn find_output(graph: &ShaderGraph, stage: SgStage) -> Result<u64, SgError> {
        let out_kind = match stage {
            SgStage::Fragment => match graph.kind {
                SgKind::Surface => SgNodeKind::SurfaceOutput,
                SgKind::Glass => SgNodeKind::GlassOutput,
                SgKind::Post => SgNodeKind::PostOutput,
                SgKind::Compute => SgNodeKind::ComputeOutput,
                SgKind::Function => SgNodeKind::FunctionOutput {
                    outputs: Vec::new(),
                },
                // Свободный граф (SG20a) шаблонным кодогеном не генерится;
                // рукав — чтобы матч был полным.
                SgKind::Free => SgNodeKind::FreeOutput {
                    outputs: Vec::new(),
                },
            },
            SgStage::Vertex => SgNodeKind::VertexOutput,
        };
        let output_id = graph
            .nodes
            .iter()
            .filter(|n| std::mem::discriminant(&n.kind) == std::mem::discriminant(&out_kind))
            .map(|n| n.id)
            .collect::<Vec<_>>();
        if output_id.len() != 1 {
            return Err(SgError::OutputCount {
                found: output_id.len(),
            });
        }
        let output_id = output_id[0];
        Ok(output_id)
    }

    /// Достижимое множество от выхода (обратный DFS): мёртвая ветка
    /// StaticSwitch не обходит своих предков (SG11b).
    fn collect_reachable(
        nodes: &BTreeMap<u64, &'g SgNode>,
        incoming: &HashMap<(u64, u32), SgEdge>,
        output_id: u64,
        statics: &BTreeMap<String, f32>,
    ) -> Result<BTreeSet<u64>, SgError> {
        // Валидность рёбер + достижимость (обратный DFS от выхода).
        let mut reachable = BTreeSet::new();
        let mut stack = vec![output_id];
        while let Some(id) = stack.pop() {
            if !reachable.insert(id) {
                continue;
            }
            let kind = &nodes.get(&id).expect("reachable: узел графа").kind;
            // Мёртвая ветка StaticSwitch не достигается (SG11b).
            let dead_port = match kind {
                SgNodeKind::StaticSwitch { name } => {
                    // Карта статов уже построена в build_param_tables.
                    let on = statics.get(name).copied().unwrap_or(0.0) != 0.0;
                    Some(if on { 1 } else { 0 })
                }
                _ => None,
            };
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if dead_port == Some(port_idx) {
                    continue;
                }
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    if nodes.get(&e.from_node).is_none()
                        || (e.from_port as usize) >= nodes[&e.from_node].kind.output_count()
                    {
                        return Err(SgError::BadEdge { edge: *e });
                    }
                    stack.push(e.from_node);
                }
            }
            // Переопределения дефолтов пинов (SG19c): финалы-выражения
            // рукописных функций ссылаются на узлы sg{d}_{p} — их
            // зависимости тоже достижимы (шаблонные дефолты глобальны).
            for expr in nodes[&id].defaults.values() {
                for dep in scan_sg_refs(expr) {
                    if nodes.contains_key(&dep) {
                        stack.push(dep);
                    }
                }
            }
        }
        Ok(reachable)
    }

    /// Обратные списки Кана по достижимому множеству + регионы циклов
    /// Loop (SG12) с их валидацией.
    fn build_topo(
        nodes: &BTreeMap<u64, &'g SgNode>,
        incoming: &HashMap<(u64, u32), SgEdge>,
        reachable: &BTreeSet<u64>,
    ) -> Result<(HashMap<u64, Vec<u64>>, BTreeMap<u64, LoopInfo>), SgError> {
        // Обратные списки для Кана (только по достижимым).
        let mut dependents: HashMap<u64, Vec<u64>> = HashMap::new();
        for &id in reachable {
            let kind = &nodes[&id].kind;
            for (port_idx, _port) in kind.inputs().iter().enumerate() {
                if let Some(e) = incoming.get(&(id, port_idx as u32)) {
                    dependents.entry(e.from_node).or_default().push(id);
                }
            }
            // Дефолт-зависимости (SG19c): override-выражения ссылаются на
            // узлы — источник должен эмититься раньше потребителя.
            for dep in nodes[&id].defaults.values().flat_map(|e| scan_sg_refs(e)) {
                if reachable.contains(&dep) {
                    dependents.entry(dep).or_default().push(id);
                }
            }
        }
        // Регионы циклов (SG12). Тело Loop — предки порта body (2).
        // Валидации: вложенных Loop нет; узел тела не потребляется снаружи
        // (его let живёт только внутри for-блока); index читает только тело;
        // внешняя зависимость тела — не узел чужого региона (чужой let тоже
        // скоупится чужим for-блоком).
        let mut loops: BTreeMap<u64, LoopInfo> = BTreeMap::new();
        for &loop_id in reachable.iter() {
            if !matches!(nodes[&loop_id].kind, SgNodeKind::Loop { .. }) {
                continue;
            }
            let mut region: BTreeSet<u64> = BTreeSet::new();
            let mut external: BTreeSet<u64> = BTreeSet::new();
            if let Some(e) = incoming.get(&(loop_id, 2)) {
                let mut stack = vec![e.from_node];
                while let Some(id) = stack.pop() {
                    if id == loop_id || !reachable.contains(&id) || !region.insert(id) {
                        continue;
                    }
                    if matches!(nodes[&id].kind, SgNodeKind::Loop { .. }) {
                        return Err(SgError::LoopNested { node: id });
                    }
                    for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                        if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                            stack.push(e2.from_node);
                        }
                    }
                }
            }
            for &id in &region {
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                        // index (порт 1) приходит от самого цикла — он
                        // существует внутри for-блока, внешним не считается.
                        if e2.from_node != loop_id && !region.contains(&e2.from_node) {
                            external.insert(e2.from_node);
                        }
                    }
                }
                for &dep in dependents.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
                    if dep != loop_id && !region.contains(&dep) {
                        return Err(SgError::LoopBodyLeak {
                            node: id,
                            loop_node: loop_id,
                        });
                    }
                }
            }
            // Потребители index (from_port 1) — только узлы тела.
            for &id in reachable {
                for (port_idx, _port) in nodes[&id].kind.inputs().iter().enumerate() {
                    if let Some(e2) = incoming.get(&(id, port_idx as u32)) {
                        if e2.from_node == loop_id && e2.from_port == 1 && !region.contains(&id) {
                            return Err(SgError::LoopIndexLeak {
                                node: id,
                                loop_node: loop_id,
                            });
                        }
                    }
                }
            }
            loops.insert(loop_id, LoopInfo { region, external });
        }
        // Внешняя зависимость тела не может быть узлом другого региона:
        // тот let тоже живёт внутри чужого for-блока.
        for (&loop_id, info) in &loops {
            for &ext in &info.external {
                for (&other, other_info) in &loops {
                    if other != loop_id && other_info.region.contains(&ext) {
                        return Err(SgError::LoopBodyLeak {
                            node: ext,
                            loop_node: other,
                        });
                    }
                }
            }
        }
        Ok((dependents, loops))
    }

    /// Константы не проходят через out_expr (без let) — конечность
    /// проверяем сканом достижимого множества. Узлы-параметры (SG8)
    /// сверяются с таблицей: имя объявлено, тип совпадает.
    fn check_reachable(
        graph: &ShaderGraph,
        nodes: &BTreeMap<u64, &'g SgNode>,
        reachable: &BTreeSet<u64>,
        params: &[(&str, SgParamType)],
        stage: SgStage,
    ) -> Result<(), SgError> {
        // Константы не проходят через out_expr (без let) — конечность
        // проверяем сканом достижимого множества. Узлы-параметры (SG8)
        // сверяются с таблицей: имя объявлено, тип совпадает.
        for &id in reachable {
            let kind = &nodes[&id].kind;
            // Стадия/класс ноды против стадии кодогенерации (SG15/SG18b):
            // ошибка здесь, а не невнятный текст naga на ровно том же месте.
            let reason = if stage == SgStage::Vertex {
                // Vertex-цепочка: строгий whitelist — производные (textureSample,
                // dpdx) в vertex запрещены WGSL, экранных ресурсов у vs нет.
                if kind.vertex_allowed() {
                    None
                } else {
                    Some("нода недоступна в vertex-стадии (текстуры, освещение, экран — только фрагмент)".to_string())
                }
            } else if graph.kind == SgKind::Compute && kind.fragment_only() {
                Some("нода недоступна в compute-графе".to_string())
            } else if graph.kind != SgKind::Compute && kind.compute_only() {
                Some("нода доступна только в compute-графе".to_string())
            } else if kind.vertex_only() {
                Some("нода vertex-стадии — подключай её к «Вершина (выход)»".to_string())
            } else if matches!(kind, SgNodeKind::TangentWorld) && graph.kind != SgKind::Surface {
                Some("тангент (мир) есть только у surface-графов".to_string())
            } else if matches!(kind, SgNodeKind::SurfaceParameters { .. })
                && graph.kind != SgKind::Surface
            {
                // 42a: буфер блоков биндит только geometry-группа surface-
                // пайплайнов; glass/post/compute классов в v1 нет.
                Some("параметры поверхности доступны только surface-графам".to_string())
            } else if matches!(kind, SgNodeKind::MaterialParameters { .. })
                && graph.kind != SgKind::Surface
            {
                // 42b: тот же буфер geometry-группы; стекло/пост — позже.
                Some("параметры материала доступны только surface-графам".to_string())
            } else {
                None
            };
            if let Some(reason) = reason {
                return Err(SgError::NodeKindForbidden { node: id, reason });
            }
            match kind {
                SgNodeKind::ConstantScalar { value } if !value.is_finite() => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantColor { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::ConstantVec2 { value } if value.iter().any(|v| !v.is_finite()) => {
                    return Err(SgError::BadConstant { node: id });
                }
                SgNodeKind::NamedConst { name, ty } => {
                    // Константа графа (SG22e): имя обязано быть в таблице;
                    // в графах-функциях констант нет (своя таблица не
                    // редактируется, константы родителя не видны).
                    if graph.kind == SgKind::Function {
                        return Err(SgError::UnknownConst {
                            node: id,
                            name: name.clone(),
                        });
                    }
                    let ok = graph.consts.iter().any(|c| {
                        &c.name == name && SgConst::allowed(&c.value) && c.value.ty() == *ty
                    });
                    if !ok {
                        return Err(SgError::UnknownConst {
                            node: id,
                            name: name.clone(),
                        });
                    }
                }
                SgNodeKind::ParamScalar { name } => {
                    Self::check_param(params, id, name, SgParamType::Scalar)?;
                }
                SgNodeKind::ParamInt { name } => {
                    Self::check_param(params, id, name, SgParamType::Int)?;
                }
                SgNodeKind::ParamBool { name } => {
                    Self::check_param(params, id, name, SgParamType::Bool)?;
                }
                SgNodeKind::ParamVec2 { name } => {
                    Self::check_param(params, id, name, SgParamType::Vec2)?;
                }
                SgNodeKind::ParamVec3 { name } => {
                    Self::check_param(params, id, name, SgParamType::Vec3)?;
                }
                SgNodeKind::ParamColor { name } => {
                    Self::check_param(params, id, name, SgParamType::Color)?;
                }
                SgNodeKind::ParamTexture { name } => {
                    Self::check_param(params, id, name, SgParamType::Texture)?;
                }
                SgNodeKind::StaticSwitch { name } => {
                    // Переключатель смотрит на СТАТИЧЕСКИЙ параметр.
                    if !graph.params.iter().any(|p| p.is_static && &p.name == name) {
                        return Err(SgError::BadParam {
                            node: id,
                            name: name.clone(),
                            reason: "нет статического параметра с таким именем".into(),
                        });
                    }
                }
                SgNodeKind::FunctionCall { path, .. } => {
                    // Вызов функции (SG19): surface-корни и тела других
                    // функций (.gsf); путь обязателен. Параметры/статика
                    // самой функции запрещены (страница sg_params —
                    // принадлежность потребителя).
                    if !matches!(graph.kind, SgKind::Surface | SgKind::Function) {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: "вызов функции доступен только surface-графам".into(),
                        });
                    }
                    if path.is_empty() {
                        return Err(SgError::BadFunction {
                            node: id,
                            reason: "у вызова функции не указан путь к .gsf".into(),
                        });
                    }
                }
                _ => {}
            }
        }
        // Тело функции (.gsf, SG19): параметров быть не должно — страница
        // uniform принадлежит графу-потребителю.
        if graph.kind == SgKind::Function && !graph.params.is_empty() {
            return Err(SgError::BadParams {
                reason: "параметры в графах-функциях (.gsf) не поддерживаются — \
                         заводи аргументы нодой «Вход функции»"
                    .into(),
            });
        }
        Ok(())
    }
    /// Параметр объявлен и его тип совпадает с ожиданием узла.
    fn check_param(
        params: &[(&str, SgParamType)],
        node: u64,
        name: &str,
        want: SgParamType,
    ) -> Result<(), SgError> {
        match params.iter().find(|(n, _)| *n == name) {
            None => Err(SgError::BadParam {
                node,
                name: name.to_string(),
                reason: "не объявлен в таблице params".into(),
            }),
            Some(&(_, got)) if got != want => Err(SgError::BadParam {
                node,
                name: name.to_string(),
                reason: format!("в таблице {got}, узел ждёт {want}"),
            }),
            Some(_) => Ok(()),
        }
    }

    fn node(&self, id: u64) -> &'g SgNode {
        *self.nodes.get(&id).expect("node: узел графа")
    }

    /// Узел принадлежит телу какого-нибудь Loop (эмитится внутри for-блока,
    /// в общий топ-порядок не попадает).
    fn is_loop_body_node(&self, id: &u64) -> bool {
        self.loops.values().any(|info| info.region.contains(id))
    }

    /// Зависимости узла (источники подключённых рёбер) в достижимом множестве.
    /// У StaticSwitch (SG11b) мёртвая ветка не требуется — её подграф не
    /// эмитится вовсе. У Loop (SG12) тело не считается: оно эмитится вместе
    /// с циклом; ждём только count/init и внешние зависимости тела.
    fn deps_ready(&self, id: u64, done: &BTreeSet<u64>) -> bool {
        let kind = &self.nodes[&id].kind;
        if let SgNodeKind::Loop { .. } = kind {
            let info = &self.loops[&id];
            for port_idx in [0usize, 1] {
                if let Some(e) = self.incoming.get(&(id, port_idx as u32)) {
                    if !done.contains(&e.from_node) {
                        return false;
                    }
                }
            }
            return info.external.iter().all(|d| done.contains(d));
        }
        let dead_port = match kind {
            SgNodeKind::StaticSwitch { name } => {
                let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
                Some(if on { 1 } else { 0 })
            }
            _ => None,
        };
        let edges_ok = kind.inputs().iter().enumerate().all(|(port_idx, _)| {
            if dead_port == Some(port_idx) {
                return true;
            }
            match self.incoming.get(&(id, port_idx as u32)) {
                Some(e) => done.contains(&e.from_node),
                None => true,
            }
        });
        // Переопределения дефолтов (SG19c): выражения ссылаются на узлы
        // sg{d}_{p} — они тоже зависимости порядка эмиссии.
        let defaults_ok = self.nodes[&id]
            .defaults
            .values()
            .flat_map(|e| scan_sg_refs(e))
            .all(|dep| done.contains(&dep));
        edges_ok && defaults_ok
    }

    fn dependents(&self, id: u64) -> &[u64] {
        self.dependents
            .get(&id)
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    /// Тип выхода (узел, порт) с учётом полиморфных нод.
    fn out_type(&self, id: u64, port: u32) -> SgType {
        let node = self.node(id);
        match &node.kind {
            // Константы: тип из вида (инлайнятся без let).
            SgNodeKind::ConstantScalar { .. } => SgType::Scalar,
            SgNodeKind::ConstantColor { .. } => SgType::Vec3,
            SgNodeKind::ConstantVec2 { .. } => SgType::Vec2,
            // Константа графа (SG22e): тип из узла (таблица может смениться
            // независимо — кодоген сверяет отдельно).
            SgNodeKind::NamedConst { ty, .. } => match ty {
                SgParamType::Scalar | SgParamType::Int => SgType::Scalar,
                SgParamType::Bool => SgType::Bool,
                SgParamType::Vec2 => SgType::Vec2,
                SgParamType::Vec3 => SgType::Vec3,
                // Цвет — vec4f (не как ParamColor: имя уже типизировано).
                SgParamType::Color => SgType::Vec4,
                SgParamType::Texture => SgType::Scalar,
            },
            // Кастомные параметры (42a/42b): все выходы — скаляры.
            SgNodeKind::SurfaceParameters { .. } | SgNodeKind::MaterialParameters { .. } => {
                SgType::Scalar
            }
            // Полиморфная арифметика/функции: доминирующий тип входов.
            // SG11b: тип переключателя — тип ВЫБРАННОЙ ветки (мёртвая не
            // считается).
            SgNodeKind::StaticSwitch { name } => {
                let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
                let port = if on { 0 } else { 1 };
                let p = node.kind.inputs()[port].clone();
                self.input_type(id, port as u32, &p)
            }
            // SG10a: Dot/Length — вход доминирует, выход всегда скаляр.
            // SG13a: Distance — то же (расстояние между точками любой ширины).
            SgNodeKind::Dot | SgNodeKind::Length | SgNodeKind::Distance => SgType::Scalar,
            // SG13b: логика — ширина булевого результата = доминирующая
            // ширина входов; Select возвращает float ширины a/b.
            SgNodeKind::Compare { .. } | SgNodeKind::And | SgNodeKind::Or => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate() {
                    w = w.max(self.input_type(id, i as u32, p).width());
                }
                SgType::bool_of(w)
            }
            SgNodeKind::Select => {
                let mut w = 1;
                for (i, p) in node.kind.inputs().iter().enumerate().take(2) {
                    w = w.max(self.input_type(id, i as u32, p).width());
                }
                SgType::from_width(w)
            }
            SgNodeKind::Not => self.input_type(id, 0, &node.kind.inputs()[0]),
            SgNodeKind::Any | SgNodeKind::All => SgType::Bool,
            // Свизл (SG13c): ширина выхода = длина маски (валидность маски —
            // в out_expr; здесь только ширина, битые маски дают Scalar).
            SgNodeKind::Swizzle { mask } => SgType::from_width(
                mask.chars()
                    .filter(|c| c.is_ascii_alphabetic())
                    .count()
                    .max(1),
            ),
            // SG12: у Loop out = доминирующий тип init/body (index — скаляр).
            SgNodeKind::Loop { .. } => {
                if port == 0 {
                    let mut w = 1;
                    for p in [1usize, 2] {
                        w = w.max(
                            self.input_type(id, p as u32, &node.kind.inputs()[p])
                                .width(),
                        );
                    }
                    SgType::from_width(w)
                } else {
                    SgType::Scalar
                }
            }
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
            | SgNodeKind::Clamp
            | SgNodeKind::Sqrt
            | SgNodeKind::Exp
            | SgNodeKind::Exp2
            | SgNodeKind::Log
            | SgNodeKind::Log2
            | SgNodeKind::InverseSqrt
            | SgNodeKind::Sign
            | SgNodeKind::Ceil
            | SgNodeKind::Round
            | SgNodeKind::Trunc
            | SgNodeKind::Mod
            | SgNodeKind::Atan
            | SgNodeKind::Atan2
            | SgNodeKind::Asin
            | SgNodeKind::Acos
            | SgNodeKind::Dpdx
            | SgNodeKind::Dpdy
            | SgNodeKind::Fwidth
            | SgNodeKind::OneMinus
            | SgNodeKind::Saturate
            | SgNodeKind::Abs
            | SgNodeKind::Fract
            | SgNodeKind::Floor
            | SgNodeKind::Sin
            | SgNodeKind::Cos
            | SgNodeKind::Tan
            | SgNodeKind::Normalize
            | SgNodeKind::Step
            | SgNodeKind::Reflect
            | SgNodeKind::Fresnel => {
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
    fn input_type(&self, id: u64, port: u32, decl: &SgPortVal) -> SgType {
        match self.incoming.get(&(id, port)) {
            Some(e) => self.out_type(e.from_node, e.from_port),
            None => decl.ty,
        }
    }

    /// Выражение источника ребра: константы — чтение uniform-страницы
    /// (SG17a) либо литерал (инлайн-фолбэк/экспорт), остальные — ссылка
    /// на let sg{id}_{порт}. Чтение index цикла (SG12) — переменная
    /// for-блока: f32(sg{id}_i), валидно только в теле (скоуп проверяет
    /// Codegen::new, LoopIndexLeak).
    fn src_expr(&self, e: SgEdge) -> String {
        match &self.node(e.from_node).kind {
            kind @ (SgNodeKind::ConstantScalar { .. }
            | SgNodeKind::ConstantColor { .. }
            | SgNodeKind::ConstantVec2 { .. }) => {
                // Литерал здесь заморозил бы значение при живом structure_key:
                // смена константы меняет страницу, а не код.
                self.const_read(e.from_node)
                    .unwrap_or_else(|| kind.expr_constant().expect("константная нода"))
            }
            // Константа графа (SG22e): голое имя (объявление — шапка модуля).
            SgNodeKind::NamedConst { name, .. } => name.clone(),
            SgNodeKind::Loop { .. } if e.from_port == 1 => {
                let n = e.from_node;
                format!("f32(sg{n}_i)")
            }
            _ => format!("sg{}_{}", e.from_node, e.from_port),
        }
    }

    /// Выражение входа: константа-литерал / ссылка на let источника либо
    /// дефолт порта. Для типизированных нод скаляр-источник сплатится до
    /// типа порта; вектор несовместимого типа — ошибка. Полиморфные ноды
    /// сплатятся позже, до доминирующего типа (см. [`Codegen::out_expr`]).
    fn input_expr(&self, id: u64, port: &SgPortVal) -> Result<String, SgError> {
        let port_idx = self
            .node(id)
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == port.name)
            .expect("input_expr: порт есть в таблице") as u32;
        match self.incoming.get(&(id, port_idx)) {
            Some(e) => {
                let src = self.src_expr(*e);
                // Полиморфные ноды принимают любой тип (доминирующий
                // выводится в out_expr); типизированные проверяют строго.
                // У Loop (SG12) init/body — любой тип (сплат до доминирующего
                // в loop_lines), count остаётся строгим скаляром.
                if self.is_polymorphic(&self.node(id).kind)
                    || matches!(
                        &self.node(id).kind,
                        SgNodeKind::Loop { .. } if port.name != "count"
                    )
                {
                    return Ok(src);
                }
                let got = self.out_type(e.from_node, e.from_port);
                if got == port.ty {
                    return Ok(src);
                }
                if got == SgType::Scalar && port.ty != SgType::Scalar {
                    return Ok(splat(&src, got, port.ty));
                }
                Err(SgError::TypeMismatch {
                    node: id,
                    port: port.name.clone(),
                    want: port.ty,
                    got,
                })
            }
            None => Ok(self.input_default(id, port)),
        }
    }

    /// Дефолт входа без ребра: переопределение ноды (`defaults`, панель
    /// «Детали») или статический дефолт портовой таблицы.
    fn input_default(&self, id: u64, port: &SgPortVal) -> String {
        match self.node(id).defaults.get(port.name.as_str()) {
            Some(expr) => expr.clone(),
            None => port.default.clone(),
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
                | SgNodeKind::Clamp
                | SgNodeKind::Sqrt
                | SgNodeKind::Exp
                | SgNodeKind::Exp2
                | SgNodeKind::Log
                | SgNodeKind::Log2
                | SgNodeKind::InverseSqrt
                | SgNodeKind::Sign
                | SgNodeKind::Ceil
                | SgNodeKind::Round
                | SgNodeKind::Trunc
                | SgNodeKind::Mod
                | SgNodeKind::Atan
                | SgNodeKind::Atan2
                | SgNodeKind::Asin
                | SgNodeKind::Acos
                | SgNodeKind::Dpdx
                | SgNodeKind::Dpdy
                | SgNodeKind::Fwidth
                | SgNodeKind::Distance
                | SgNodeKind::OneMinus
                | SgNodeKind::Saturate
                | SgNodeKind::Abs
                | SgNodeKind::Fract
                | SgNodeKind::Floor
                | SgNodeKind::Sin
                | SgNodeKind::Cos
                | SgNodeKind::Tan
                | SgNodeKind::Normalize
                | SgNodeKind::Length
                | SgNodeKind::Step
                | SgNodeKind::Dot
                | SgNodeKind::Reflect
                | SgNodeKind::Fresnel
        )
    }

    /// Чтение кастомного параметра (42a поверхностного набора, 42b
    /// материального). Слова 0..4 — built-in идентификаторы снапшота,
    /// дальше — параметры набора layout'а кадра (смещение по имени; нет
    /// имени — ошибка варианта). u32/i32-слова конвертируются в скаляр
    /// биткастом — система типов графа float-only.
    fn custom_param_expr(&self, id: u64, port: u32, surface: bool) -> Result<String, SgError> {
        const BUILTINS: [&str; 4] = ["object_id", "surface_index", "instance", "material_slot"];
        let buffer = if surface {
            "sg_surface_params"
        } else {
            "sg_material_params"
        };
        let rows = self.custom.block_rows_of(surface);
        let read_word = move |word: u32| {
            let comp = ["x", "y", "z", "w"][(word % 4) as usize];
            format!("{buffer}[in.obj * {rows} + {}].{comp}", word / 4)
        };
        if let Some(builtin) = BUILTINS.get(port as usize) {
            let word = BUILTINS.iter().position(|b| b == builtin).unwrap() as u32;
            return Ok(format!("f32({})", read_word(word)));
        }
        let (SgNodeKind::SurfaceParameters { params } | SgNodeKind::MaterialParameters { params }) =
            &self.node(id).kind
        else {
            return Ok(String::new());
        };
        let pin = params
            .get(port as usize - BUILTINS.len())
            .ok_or_else(|| SgError::BadParam {
                node: id,
                name: format!("выход {port}"),
                reason: "порт вне снапшота параметров ноды".into(),
            })?;
        let (word, kind) =
            self.custom
                .word_of(&pin.name, surface)
                .ok_or_else(|| SgError::BadParam {
                    node: id,
                    name: pin.name.clone(),
                    reason: "нет в layout кастомных параметров проекта («Мир») — пересоздай ноду"
                        .into(),
                })?;
        let raw = read_word(word);
        Ok(match kind {
            SgCustomKind::F32 => format!("bitcast<f32>({raw})"),
            SgCustomKind::I32 => format!("f32(bitcast<i32>({raw}))"),
            SgCustomKind::U32 => format!("f32({raw})"),
        })
    }

    /// Выражение выхода (узел, порт) с проверкой типов входов.
    fn out_expr(&self, id: u64, out_port: usize) -> Result<String, SgError> {
        let node = self.node(id);
        // Узлы-параметры (SG8): чтение из uniform-страницы кадра. Индекс
        // строки — позиция имени в отсортированной таблице.
        match &node.kind {
            SgNodeKind::SurfaceParameters { .. } => {
                return self.custom_param_expr(id, out_port as u32, true);
            }
            SgNodeKind::MaterialParameters { .. } => {
                return self.custom_param_expr(id, out_port as u32, false);
            }
            SgNodeKind::ParamScalar { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].x"));
            }
            // Целое (SG22a) — читается как f32 (страница хранит в .x,
            // значения < 2²⁴ точны); «целость» живёт только в редакторе.
            SgNodeKind::ParamInt { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].x"));
            }
            // Флаг (SG22a): выход bool — годится в And/Or/Select/StaticSwitch.
            SgNodeKind::ParamBool { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].x > 0.5"));
            }
            SgNodeKind::ParamVec2 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].xy"));
            }
            SgNodeKind::ParamVec3 { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].xyz"));
            }
            SgNodeKind::ParamColor { name } => {
                let i = self.param_slot(name, id)?;
                return Ok(format!("sg_params.data[{i}].rgb"));
            }
            SgNodeKind::ParamTexture { name } => {
                let i = self.param_slot(name, id)?;
                let uv = self.input_expr(id, &node.kind.inputs()[0])?;
                let sample = format!(
                    "textureSample(material_tex, {}, {uv}, i32(sg_params.data[{i}].x + 0.5))",
                    self.sampler
                );
                return Ok(match out_port {
                    0 => format!("{sample}.rgb"),
                    _ => format!("{sample}.a"),
                });
            }
            _ => {}
        }
        // StaticSwitch (SG11b): мёртвая ветка не эмитится — значение
        // стата выбирает вход прямо в кодогене. Loop (SG12) эмитится
        // много-стейтментно в surface_block — сюда не доходит.
        if let SgNodeKind::StaticSwitch { name } = &node.kind {
            let on = self.statics.get(name).copied().unwrap_or(0.0) != 0.0;
            let port = if on { 0 } else { 1 };
            return Ok(self.input_expr(id, &node.kind.inputs()[port])?);
        }
        if matches!(&node.kind, SgNodeKind::Loop { .. }) {
            return Ok(String::new());
        }
        // Размер кадра (SG13d) — классозависим (SG15): compute-шаблон
        // не биндит scene_color, размер берём с текстуры глубины.
        if matches!(&node.kind, SgNodeKind::TextureDimensions) {
            return Ok(if self.compute {
                "vec2f(textureDimensions(g_depth))".to_string()
            } else {
                "vec2f(textureDimensions(scene_color))".to_string()
            });
        }
        // Логика (SG13b): булевы входы нельзя сплатить к float, а float-входы
        // сравнений/select — нужно; поэтому эмиссия вручную, вне общего
        // полиморфного пути (тот сплатит всё до доминирующего типа подряд).
        match &node.kind {
            SgNodeKind::Compare { op } => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if a_t.is_bool() || b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "a".to_string()
                        } else {
                            "b".to_string()
                        },
                        want: SgType::Scalar,
                        got: if a_t.is_bool() { a_t } else { b_t },
                    });
                }
                let dom = SgType::from_width(a_t.width().max(b_t.width()));
                let a = splat(&self.raw_input(id, 0)?, a_t, dom);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom);
                return Ok(format!("({a} {} {b})", op.op()));
            }
            SgNodeKind::Select => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if a_t.is_bool() || b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "a".to_string()
                        } else {
                            "b".to_string()
                        },
                        want: SgType::Scalar,
                        got: if a_t.is_bool() { a_t } else { b_t },
                    });
                }
                let dom = SgType::from_width(a_t.width().max(b_t.width()));
                let c_t = self.input_type(id, 2, &ins[2]);
                // cond — скалярный bool или bool-вектор ширины выхода.
                if !c_t.is_bool() || (c_t.width() != 1 && c_t.width() != dom.width()) {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "cond".into(),
                        want: SgType::bool_of(dom.width()),
                        got: c_t,
                    });
                }
                let a = splat(&self.raw_input(id, 0)?, a_t, dom);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom);
                return Ok(format!("select({a}, {b}, {})", self.raw_input(id, 2)?));
            }
            SgNodeKind::And | SgNodeKind::Or => {
                let ins = node.kind.inputs();
                let a_t = self.input_type(id, 0, &ins[0]);
                let b_t = self.input_type(id, 1, &ins[1]);
                if !a_t.is_bool() || !b_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: if a_t.is_bool() {
                            "b".to_string()
                        } else {
                            "a".to_string()
                        },
                        want: SgType::Bool,
                        got: if a_t.is_bool() { b_t } else { a_t },
                    });
                }
                let dom_b = SgType::bool_of(a_t.width().max(b_t.width()));
                let a = splat(&self.raw_input(id, 0)?, a_t, dom_b);
                let b = splat(&self.raw_input(id, 1)?, b_t, dom_b);
                let op = if matches!(&node.kind, SgNodeKind::And) {
                    "&&"
                } else {
                    "||"
                };
                return Ok(format!("({a} {op} {b})"));
            }
            SgNodeKind::Not => {
                let x_t = self.input_type(id, 0, &node.kind.inputs()[0]);
                if !x_t.is_bool() {
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "x".into(),
                        want: SgType::Bool,
                        got: x_t,
                    });
                }
                return Ok(format!("(!{})", self.raw_input(id, 0)?));
            }
            SgNodeKind::Any | SgNodeKind::All => {
                // Без ребра — константный false (any/all на скаляре в WGSL
                // не существует, дефолт порта не годится).
                if self.incoming.get(&(id, 0)).is_none() {
                    return Ok("false".to_string());
                }
                let x_t = self.input_type(id, 0, &node.kind.inputs()[0]);
                if !x_t.is_bool() || x_t.width() == 1 {
                    // want — BoolVec2 как представитель «вектор bool»:
                    // точная ширина = ширина входа сравнения.
                    return Err(SgError::TypeMismatch {
                        node: id,
                        port: "x".into(),
                        want: SgType::BoolVec2,
                        got: x_t,
                    });
                }
                let x = self.raw_input(id, 0)?;
                return Ok(if matches!(&node.kind, SgNodeKind::Any) {
                    format!("any({x})")
                } else {
                    format!("all({x})")
                });
            }
            SgNodeKind::Swizzle { mask } => {
                validate_swizzle(id, mask, self.input_type(id, 0, &node.kind.inputs()[0]))?;
                return Ok(format!("{}.{}", self.raw_input(id, 0)?, mask));
            }
            _ => {}
        }
        let poly = self.is_polymorphic(&node.kind);
        // Цель сплата входов — максимальная ширина входов; для Dot/Length
        // выход скалярный, сплат к нему сломал бы dot(vec3, vec3).
        let dominant = if poly {
            let mut w = 1;
            for (i, p) in node.kind.inputs().iter().enumerate() {
                w = w.max(self.input_type(id, i as u32, p).width());
            }
            SgType::from_width(w)
        } else {
            self.out_type(id, 0)
        };
        let mut ins = Vec::with_capacity(node.kind.inputs().len());
        for p in node.kind.inputs() {
            let expr = self.input_expr(id, &p)?;
            // Полиморфные ноды: скаляры сплатятся до доминирующего типа
            // (для + и − WGSL требует совпадения типов; для * и / — безвредно).
            let t = self.input_type(id, self.port_index(id, &p.name) as u32, &p);
            ins.push(if poly {
                splat(&expr, t, dominant)
            } else {
                expr
            });
        }
        Ok(node.kind.expr(&ins, out_port, dominant))
    }

    fn port_index(&self, id: u64, name: &str) -> usize {
        self.node(id)
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == name)
            .expect("port_index: порт есть в таблице")
    }

    /// Сырое выражение входа (литерал константы / ссылка на let / дефолт
    /// порта) без проверки типов: логика SG13b сплатит сама по своим
    /// правилам — общий строгий путь input_expr ей не подходит.
    fn raw_input(&self, id: u64, port_idx: usize) -> Result<String, SgError> {
        match self.incoming.get(&(id, port_idx as u32)) {
            Some(e) => Ok(self.src_expr(*e)),
            None => {
                let port = self.node(id).kind.inputs()[port_idx].clone();
                Ok(self.input_default(id, &port))
            }
        }
    }

    /// Индекс строки uniform-страницы параметра (позиция в сортированной
    /// таблице; имя и тип уже проверены в [`Codegen::new`]).
    fn param_slot(&self, name: &str, id: u64) -> Result<usize, SgError> {
        self.params
            .iter()
            .position(|(n, _)| *n == name)
            .ok_or_else(|| SgError::BadParam {
                node: id,
                name: name.to_string(),
                reason: "не объявлен в таблице params".into(),
            })
    }

    /// Чтение константы из uniform-страницы (SG17a): None — нода не в
    /// странице (инлайн-фолбэк сверх лимита или экспорт).
    fn const_read(&self, id: u64) -> Option<String> {
        let (row, suffix) = self.consts.get(&id)?;
        Some(format!("sg_params.data[{row}].{suffix}"))
    }

    /// Эмиссия узла Loop (SG12): var-аккумулятор + for-блок, внутри — let'ы
    /// тела (локальный Кана по региону), свёртка fold'ом. Внешние
    /// зависимости тела гарантированно эмитятся до цикла (deps_ready цикла
    /// их ждёт), поэтому в теле доступны по имени.
    fn loop_lines(&self, id: u64) -> Result<Vec<String>, SgError> {
        let info = &self.loops[&id];
        let node = self.node(id);
        let SgNodeKind::Loop { fold } = &node.kind else {
            unreachable!("loop_lines: узел не цикл")
        };
        // Доминирующий тип аккумулятора — самый широкий из init/body.
        let mut w = 1;
        for p in [1usize, 2] {
            w = w.max(
                self.input_type(id, p as u32, &node.kind.inputs()[p])
                    .width(),
            );
        }
        let dom = SgType::from_width(w);
        // count — строгий скаляр (ошибка типа вместо мусорного WGSL).
        let count_decl = &node.kind.inputs()[0];
        let count_expr = self.input_expr(id, count_decl)?;
        let count_ty = self.input_type(id, 0, count_decl);
        if count_ty != SgType::Scalar {
            return Err(SgError::TypeMismatch {
                node: id,
                port: "count".into(),
                want: SgType::Scalar,
                got: count_ty,
            });
        }
        let init_t = self.input_type(id, 1, &node.kind.inputs()[1]);
        let init_expr = splat(&self.input_expr(id, &node.kind.inputs()[1])?, init_t, dom);
        let body_t = self.input_type(id, 2, &node.kind.inputs()[2]);
        let body_expr = splat(&self.input_expr(id, &node.kind.inputs()[2])?, body_t, dom);

        // Локальный Кана по региону: источник считается готовым, если он
        // вне региона (эмитится до цикла) или уже эмитен внутри.
        let region_ready = |nid: u64, done: &BTreeSet<u64>| -> bool {
            node_inputs_all_ready(self, nid, info, done)
        };
        let mut order: Vec<u64> = Vec::with_capacity(info.region.len());
        let mut done: BTreeSet<u64> = BTreeSet::new();
        let mut ready: BTreeSet<u64> = info
            .region
            .iter()
            .copied()
            .filter(|&nid| region_ready(nid, &done))
            .collect();
        while let Some(&nid) = ready.iter().next() {
            ready.remove(&nid);
            order.push(nid);
            done.insert(nid);
            for &d in info.region.iter() {
                if !done.contains(&d) && region_ready(d, &done) {
                    ready.insert(d);
                }
            }
        }

        let mut lines = Vec::with_capacity(order.len() + 5);
        lines.push(format!("    var sg{id}_acc = {init_expr};"));
        lines.push(format!(
            "    for (var sg{id}_i = 0u; sg{id}_i < u32(max({count_expr}, 0.0)); sg{id}_i++) {{"
        ));
        for nid in &order {
            let rn = self.node(*nid);
            for out_port in 0..rn.kind.outputs().len() {
                let expr = self.out_expr(*nid, out_port)?;
                lines.push(format!("        let sg{nid}_{out_port} = {expr};"));
            }
        }
        lines.push(format!(
            "        sg{id}_acc = {};",
            fold.expr(&format!("sg{id}_acc"), &body_expr)
        ));
        lines.push("    }".to_string());
        lines.push(format!("    let sg{id}_0 = sg{id}_acc;"));
        Ok(lines)
    }
}

/// Готовность узла региона цикла: все источники либо вне региона (эмитятся
/// до цикла), либо уже внутри. Свободная функция — замыкание с borrow self
/// и info одновременно.
fn node_inputs_all_ready(
    ctx: &Codegen<'_>,
    nid: u64,
    info: &LoopInfo,
    done: &BTreeSet<u64>,
) -> bool {
    for (port_idx, _port) in ctx.node(nid).kind.inputs().iter().enumerate() {
        if let Some(e) = ctx.incoming.get(&(nid, port_idx as u32)) {
            if info.region.contains(&e.from_node) && !done.contains(&e.from_node) {
                return false;
            }
        }
    }
    true
}

/// Валидация маски свизла (SG13c): 1–4 символа xyzw, каждый индекс внутри
/// ширины входа; вход — float-вектор (свизл bool в словарь не включён).
fn validate_swizzle(node: u64, mask: &str, input: SgType) -> Result<(), SgError> {
    let bad = |reason: &str| {
        Err(SgError::BadSwizzle {
            node,
            mask: mask.to_string(),
            reason: reason.to_string(),
        })
    };
    if input.is_bool() {
        return bad("вход — булев, свизл определён для float-векторов");
    }
    if input.width() == 1 {
        return bad("вход — скаляр, свизлить нечего");
    }
    if mask.is_empty() || mask.len() > 4 {
        return bad("маска — от 1 до 4 символов");
    }
    for c in mask.chars() {
        let idx = match c {
            'x' => 0,
            'y' => 1,
            'z' => 2,
            'w' => 3,
            _ => return bad("символы маски — только x/y/z/w"),
        };
        if idx >= input.width() {
            return Err(SgError::BadSwizzle {
                node,
                mask: mask.to_string(),
                reason: format!("компонента '{}' за шириной входа {}", c, input.wgsl_name()),
            });
        }
    }
    Ok(())
}

// ─── Валидация сгенерированного WGSL (naga) ──────────────────────────────

/// Синтаксис + типы сгенерированного модуля. `#import` раскрывается здесь же
/// (как в shader() в resources.rs) — нaga не знает директиву движка.
/// Ступень общая с рукописными шейдерами (SG16) — shader_code::parse_and_validate.
pub fn validate_wgsl(src: &str) -> Result<(), String> {
    crate::shader_code::parse_and_validate(src).map(|_| ())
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

/// Страница параметров кадра (SG8): значения дефолтов (оверрайды `overrides`
/// поверх, SG9) по сортированной таблице — раскладка та же, что в кодогене.
/// Константы графа (SG17a) — строки после параметров, значения берутся из
/// самих нод ([`ShaderGraph::buffered_consts`]). Текстурные пути резолвятся
/// в слои (`resolve`; нет в библиотеке — белый слой 0, warn звонит
/// вызывающий по списку ненайденных). Возвращает (страница, ненайденные
/// пути, ключ значений): ключ группирует дро-слоты — графы с одинаковыми
/// значениями → один draw.
pub fn params_page(
    graph: &ShaderGraph,
    resolve: &mut dyn FnMut(&str) -> Option<u32>,
    overrides: &BTreeMap<String, SgParamValue>,
) -> ([f32; SG_PARAMS_PAGE_FLOATS], Vec<String>, u64) {
    let mut g = graph.clone();
    g.canonicalize();
    let mut page = [0.0f32; SG_PARAMS_PAGE_FLOATS];
    let mut missing = Vec::new();
    for (i, p) in g.params.iter().take(MAX_SG_PARAMS).enumerate() {
        let v = overrides.get(&p.name).unwrap_or(&p.default);
        let row = &mut page[i * 4..i * 4 + 4];
        match v {
            SgParamValue::Scalar(x) => row[0] = *x,
            // Целое/флаг едут в .x как f32 (чтение ParamInt — тот же слот).
            SgParamValue::Int(x) => row[0] = x.0 as f32,
            SgParamValue::Bool(b) => row[0] = if *b { 1.0 } else { 0.0 },
            SgParamValue::Vec2(c) => {
                row[0] = c[0];
                row[1] = c[1];
            }
            SgParamValue::Vec3(c) => {
                row[0] = c[0];
                row[1] = c[1];
                row[2] = c[2];
            }
            SgParamValue::Color(c) => row.copy_from_slice(c),
            SgParamValue::Texture(path) => match resolve(path) {
                Some(layer) => row[0] = layer as f32,
                None => {
                    missing.push(path.clone());
                    row[0] = 0.0;
                }
            },
        }
    }
    for (i, (_, _, values)) in graph.buffered_consts().into_iter().enumerate() {
        let row = (MAX_SG_PARAMS + i) * 4;
        page[row..row + 4].copy_from_slice(&values);
    }
    let mut bytes = Vec::with_capacity(page.len() * 4);
    for f in &page {
        bytes.extend_from_slice(&f.to_bits().to_le_bytes());
    }
    (page, missing, crate::hash::fnv1a(&bytes))
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    const MESH_WGSL: &str = include_str!("../../../shaders/mesh.wgsl");

    fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
        SgNode::new(id, [x, y], kind)
    }

    fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
        SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        }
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
            params: Vec::new(),
            consts: Vec::new(),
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
                e(3, 0, 8, 0), // base_color
                e(7, 0, 8, 1), // roughness
                e(9, 0, 10, 0),
                e(10, 0, 11, 0),
                e(11, 0, 8, 3), // emissive
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        // textureSample попадает в блок, полосы — в roughness, константа —
        // чтение uniform-страницы (SG17a).
        assert!(src.contains("textureSample(material_tex, material_sampler, in.uv,"));
        assert!(src.contains("let sg_rough = sg7_0;"));
        assert!(src.contains("let sg5_0 = (sg13_0 * sg_params.data[16].x);"));
        assert!(src.contains("let sg7_0 = fract(sg5_0);"));
    }

    /// Ромб (две ноды читают один источник) — let источника один, ссылки оба.
    #[test]
    fn diamond_shares_source_let() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ромб".into(),
            params: Vec::new(),
            consts: Vec::new(),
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
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert_eq!(src.matches("let sg3_0 = ").count(), 1);
        assert!(src.contains("let sg4_0 = (1.0 - sg3_0);"));
        // Константа в странице (SG17a) читается uniform в точке
        // использования, без собственного let.
        assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[16].x));"));
        assert!(!src.contains("let sg2_0"));
    }

    /// Скаляр сплатится до vec3 при слиянии с вектором (WGSL сам не плюёт).
    #[test]
    fn scalar_is_splatted_to_dominant_vector() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "сплат".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[16].x));"));
    }

    /// vec3 в скалярный вход roughness — ошибка типов, а не мусорный WGSL.
    #[test]
    fn vector_into_scalar_is_type_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ошибка".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert_eq!(
            err,
            SgError::TypeMismatch {
                node: 2,
                port: "roughness".into(),
                want: SgType::Scalar,
                got: SgType::Vec3
            }
        );
    }

    /// Цикл детектится, а не вешает генератор.
    #[test]
    fn cycle_is_detected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "цикл".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Multiply),
                n(2, 0.0, 0.0, SgNodeKind::Multiply),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0), e(2, 0, 1, 1), e(1, 0, 3, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert_eq!(err, SgError::Cycle { node: 1 });
    }

    /// SG13a: арифметическое ядро — clamp/sqrt/mod/distance/atan2 эмитятся
    /// встроенными функциями; полиморфные унары наследуют ширину входа
    /// (sqrt(vec3) → vec3), Distance даёт скаляр из vec2-входов.
    #[test]
    fn sg13a_math_nodes_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg13a".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::Sqrt),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(4, 0.0, 0.0, SgNodeKind::Uv),
                n(5, 0.0, 0.0, SgNodeKind::SplitVec2),
                n(6, 0.0, 0.0, SgNodeKind::Distance),
                n(7, 0.0, 0.0, SgNodeKind::Time),
                n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
                n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.8 }),
                n(10, 0.0, 0.0, SgNodeKind::Clamp),
                n(11, 0.0, 0.0, SgNodeKind::Atan2),
                n(12, 0.0, 0.0, SgNodeKind::Mod),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 0), // base_color = sqrt(albedo)
                e(4, 0, 5, 0),
                e(5, 0, 6, 0), // a = uv.x
                e(5, 1, 6, 1), // b = uv.y
                e(6, 0, 3, 1), // roughness = distance(uv.x, uv.y)
                e(7, 0, 10, 0),
                e(8, 0, 10, 1),
                e(9, 0, 10, 2),
                e(10, 0, 3, 2), // metallic = clamp(time, 0, 0.8)
                e(7, 0, 11, 0),
                e(10, 0, 11, 1),
                e(11, 0, 12, 0),
                e(9, 0, 12, 1),
                e(12, 0, 3, 5), // custom_lighting = mod(atan2(t, c), 0.8)
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = sqrt(sg1_0);"));
        assert!(src.contains("let sg6_0 = distance(sg5_0, sg5_1);"));
        assert!(
            src.contains("let sg10_0 = clamp(sg7_0, sg_params.data[16].x, sg_params.data[17].x);")
        );
        assert!(src.contains("let sg11_0 = atan2(sg7_0, sg10_0);"));
        assert!(src.contains(
            "let sg12_0 = (sg11_0 - sg_params.data[17].x * floor(sg11_0 / sg_params.data[17].x));"
        ));
    }

    /// SG13b: логика — векторное сравнение → any → select (NaN-guard
    /// `any(p != p)`), скалярное сравнение → ИЛИ → select; булевы значения
    /// не сплатятся к float.
    #[test]
    fn sg13b_logic_nodes_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg13b".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::Compare {
                        op: SgCmp::NotEqual,
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::Any),
                n(4, 0.0, 0.0, SgNodeKind::Select),
                n(5, 0.0, 0.0, SgNodeKind::ConstantColor { value: [0.05; 3] }),
                n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(7, 0.0, 0.0, SgNodeKind::Time),
                n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(9, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
                n(10, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Greater }),
                n(11, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.2 }),
                n(12, 0.0, 0.0, SgNodeKind::Or),
                n(13, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.0 }),
                n(14, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(15, 0.0, 0.0, SgNodeKind::Select),
            ],
            edges: vec![
                e(1, 0, 2, 0), // a = albedo
                e(1, 0, 2, 1), // b = albedo (ромб — NaN-guard x != x)
                e(2, 0, 3, 0), // any(vec3<bool>)
                e(1, 0, 4, 0), // a = albedo
                e(5, 0, 4, 1), // b = константа
                e(3, 0, 4, 2), // cond
                e(4, 0, 6, 0), // base_color
                e(7, 0, 9, 0),
                e(8, 0, 9, 1), // time < 0.5
                e(7, 0, 10, 0),
                e(11, 0, 10, 1), // time > 0.2
                e(9, 0, 12, 0),
                e(10, 0, 12, 1), // (a || b)
                e(13, 0, 15, 0),
                e(14, 0, 15, 1),
                e(12, 0, 15, 2),
                e(15, 0, 6, 1), // roughness
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = (sg1_0 != sg1_0);"));
        assert!(src.contains("let sg3_0 = any(sg2_0);"));
        assert!(src.contains("let sg4_0 = select(sg1_0, sg_params.data[16].rgb, sg3_0);"));
        assert!(src.contains("let sg9_0 = (sg7_0 < sg_params.data[17].x);"));
        assert!(src.contains("let sg12_0 = (sg9_0 || sg10_0);"));
        assert!(src
            .contains("let sg15_0 = select(sg_params.data[19].x, sg_params.data[20].x, sg12_0);"));
    }

    /// SG13b: any/all на скалярном bool невозможен (WGSL требует вектор) —
    /// ошибка типов, а не мусорный WGSL.
    #[test]
    fn sg13b_any_on_scalar_bool_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "any-scalar".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Time),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(3, 0.0, 0.0, SgNodeKind::Compare { op: SgCmp::Less }),
                n(4, 0.0, 0.0, SgNodeKind::Any),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(3, 0, 4, 0), // any(scalar bool)
                e(4, 0, 5, 1),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g)),
            Err(SgError::TypeMismatch { node: 4, port, .. }) if port == "x"
        ));
    }

    /// SG13c: векторы — свизл с повторной маской (hash12-стиль), vec2/vec4
    /// константы инлайнятся, Combine/Split четвёртой ширины работают.
    #[test]
    fn sg13c_vector_nodes_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg13c".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::Swizzle { mask: "zyx".into() }),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(4, 0.0, 0.0, SgNodeKind::ConstantVec2 { value: [0.5, 2.0] }),
                n(5, 0.0, 0.0, SgNodeKind::SplitVec2),
                n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(8, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
                n(9, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
                n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
                n(11, 0.0, 0.0, SgNodeKind::SplitVec4),
                n(12, 0.0, 0.0, SgNodeKind::Time),
                n(13, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 8.0 }),
                n(14, 0.0, 0.0, SgNodeKind::CombineVec2),
                n(15, 0.0, 0.0, SgNodeKind::SplitVec2),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 0), // base_color = albedo.zyx
                e(4, 0, 5, 0),
                e(5, 1, 3, 1), // roughness = vec2(0.5, 2.0).y
                e(6, 0, 10, 0),
                e(7, 0, 10, 1),
                e(8, 0, 10, 2),
                e(9, 0, 10, 3),
                e(10, 0, 11, 0),
                e(11, 3, 3, 2), // metallic = vec4(1,2,3,4).w
                e(12, 0, 14, 0),
                e(13, 0, 14, 1),
                e(14, 0, 15, 0),
                e(15, 1, 3, 5), // custom_lighting = vec2(t, 8).y
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = sg1_0.zyx;"));
        // Константы в странице (SG17a) — чтения без let в точке
        // использования.
        assert!(src.contains("sg_params.data[16].xy.y"));
        assert!(src.contains(
            "let sg10_0 = vec4f(sg_params.data[17].x, sg_params.data[18].x, \
             sg_params.data[19].x, sg_params.data[20].x);"
        ));
        assert!(src.contains("let sg14_0 = vec2f(sg12_0, sg_params.data[21].x);"));
    }

    /// SG13c: битая маска свизла — BadSwizzle (не мусорный WGSL):
    /// неизвестный символ и компонента за шириной входа.
    #[test]
    fn sg13c_bad_swizzle_is_error() {
        let mk = |mask: &str| ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "swizzle".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Uv),
                n(2, 0.0, 0.0, SgNodeKind::Swizzle { mask: mask.into() }),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 3), // emissive vec3… ширина маски проверит кодоген
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&mk("zza"))),
            Err(SgError::BadSwizzle { mask, .. }) if mask == "zza"
        ));
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&mk("z"))),
            Err(SgError::BadSwizzle { mask, .. }) if mask == "z"
        ));
    }

    /// SG13d: текстуры кадра в пост-графе — LOD-сэмпл scene_color, сырая
    /// глубина (textureLoad без линейзации), размер кадра. Шаблон пост-графа
    /// биндит scene_color/g_depth — только в нём эти ноды валидны.
    #[test]
    fn sg13d_frame_texture_nodes_codegen_validates() {
        let post = template_for(SgKind::Post).0;
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "sg13d".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Uv),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(3, 0.0, 0.0, SgNodeKind::SampleTextureLevel),
                n(4, 0.0, 0.0, SgNodeKind::TextureLoad),
                n(5, 0.0, 0.0, SgNodeKind::ConstantColor { value: [1.0; 3] }),
                n(6, 0.0, 0.0, SgNodeKind::Lerp),
                n(7, 0.0, 0.0, SgNodeKind::TextureDimensions),
                n(8, 0.0, 0.0, SgNodeKind::SplitVec2),
                n(9, 0.0, 0.0, SgNodeKind::Multiply),
                n(10, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(11, 0.0, 0.0, SgNodeKind::PostOutput),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1), // сэмпл уровня 1
                e(1, 0, 4, 0),
                e(3, 0, 6, 0), // a = lod-сэмпл
                e(4, 0, 6, 1), // b = сырая глубина (сплат до vec3)
                e(10, 0, 9, 0),
                e(7, 0, 8, 0),
                e(8, 0, 9, 1),
                e(9, 0, 6, 2), // t = 0.5 * dims.x
                e(6, 0, 11, 0),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(post, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(
            src.contains(
                "let sg3_0 = textureSampleLevel(scene_color, linear_sampler, sg1_0, sg_params.data[16].x).rgb;"
            ),
            "сгенерированный блок:\n{src}"
        );
        // Сырая глубина — textureLoad БЕЗ linear_depth.
        assert!(src.contains(
            "let sg4_0 = textureLoad(g_depth, vec2i(sg1_0 * vec2f(textureDimensions(g_depth))), 0);"
        ));
        assert!(!src.contains("linear_depth"));
        assert!(src.contains("let sg7_0 = vec2f(textureDimensions(scene_color));"));
    }

    /// SG13e: хелперы движка — surface зовёт hash12/френель-Шлика, пост —
    /// цепочку ACES → грейд → виньетка (те же функции, что у композита).
    #[test]
    fn sg13e_engine_helper_nodes_codegen_validates() {
        let surface = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg13e-surface".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Uv),
                n(2, 0.0, 0.0, SgNodeKind::Hash12),
                n(3, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(5, 0.0, 0.0, SgNodeKind::FresnelSchlickVec),
                n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(7, 0.0, 0.0, SgNodeKind::WorldFromDepth),
                n(8, 0.0, 0.0, SgNodeKind::Length),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 6, 1), // roughness = hash12(uv)
                e(3, 0, 5, 1), // f0 = albedo
                e(4, 0, 5, 0), // cosθ = 0.5
                e(5, 0, 6, 0), // base_color = fresnel_schlick(0.5, albedo)
                e(7, 0, 8, 0),
                e(8, 0, 6, 2), // metallic = length(world_pos(uv, 0.5))
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&surface)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = hash12(sg1_0);"));
        assert!(src.contains("let sg5_0 = fresnel_schlick(sg_params.data[16].x, sg3_0);"));
        assert!(src.contains("let sg7_0 = world_pos(in.uv, 0.5);"));

        let post_tpl = template_for(SgKind::Post).0;
        let post = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "sg13e-post".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SceneColor),
                n(2, 0.0, 0.0, SgNodeKind::AcesTonemap),
                n(3, 0.0, 0.0, SgNodeKind::Grade),
                n(4, 0.0, 0.0, SgNodeKind::Vignette),
                n(5, 0.0, 0.0, SgNodeKind::PostOutput),
            ],
            edges: vec![e(1, 0, 2, 0), e(2, 0, 3, 0), e(3, 0, 4, 0), e(4, 0, 5, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let psrc = fragment_source(post_tpl, Some(&post)).unwrap();
        validate_wgsl(&psrc).unwrap();
        assert!(psrc.contains("let sg2_0 = tonemap_aces(sg1_0);"));
        assert!(psrc.contains("let sg3_0 = apply_grade(sg2_0);"));
        assert!(psrc.contains("let sg4_0 = apply_vignette(sg3_0, in.uv);"));
    }

    /// SG13f: производные и яркость — dpdx/fwidth полиморфны, luma —
    /// dot по Rec.709.
    #[test]
    fn sg13f_derivative_and_luminance_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "sg13f".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::Dpdx),
                n(3, 0.0, 0.0, SgNodeKind::Luminance),
                n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(5, 0.0, 0.0, SgNodeKind::Uv),
                n(6, 0.0, 0.0, SgNodeKind::Fwidth),
                n(7, 0.0, 0.0, SgNodeKind::Abs),
                n(8, 0.0, 0.0, SgNodeKind::SplitVec2),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 0),
                e(3, 0, 4, 1), // roughness = luma(dpdx(albedo))
                e(5, 0, 8, 0),
                e(8, 0, 6, 0),
                e(6, 0, 7, 0),
                e(7, 0, 4, 2), // metallic = abs(fwidth(uv.x))
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = dpdx(sg1_0);"));
        assert!(src.contains("let sg3_0 = dot(sg2_0, vec3f(0.2126, 0.7152, 0.0722));"));
        assert!(src.contains("let sg6_0 = fwidth(sg8_0);"));
    }

    /// Две выходных ноды — ошибка конфигурации.
    #[test]
    fn multiple_outputs_rejected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "двойной".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::OutputCount { found: 2 }
        );
    }

    // ── Vertex-стадия (SG18b) ──

    /// Волна по вершинам: блок генерируется в ОБЕ vs-функции (vs_pos/
    /// vs_nrm/vs_tan), фрагментная часть не трогается, WGSL валиден.
    #[test]
    fn vertex_stage_wave_deforms_both_functions() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "волна".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
                n(2, 0.0, 0.0, SgNodeKind::Time),
                n(3, 0.0, 0.0, SgNodeKind::Add),
                n(4, 0.0, 0.0, SgNodeKind::Sin),
                n(5, 0.0, 0.0, SgNodeKind::VertexOutput),
                n(6, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0), e(4, 0, 5, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        // Оператор применения — в обеих vs-функциях, фрагмент чист.
        assert_eq!(src.matches("vs_pos = vs_pos + sg4_0;").count(), 2);
        assert!(src.contains("vs_nrm = vs_nrm + vec3f(0.0);"));
        assert!(src.contains("vs_tan = vs_tan + vec3f(0.0);"));
        assert!(src.contains("vertex-стадия"));
        // Фрагментные финалы на месте.
        assert!(src.contains("let sg_albedo = "));
    }

    /// Граф без ноды VertexOutput: вершинные маркеры вырезаны, операторов
    /// смещения нет — геометрия бит-в-бит прежняя.
    #[test]
    fn no_vertex_output_leaves_markers_empty() {
        let g = ShaderGraph::new_surface("legacy");
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(!src.contains(SG_VS_BEGIN) && !src.contains(SG_VS_END));
        assert!(!src.contains("vs_pos = vs_pos +"));
        assert!(src.contains("var vs_pos = in.pos;"));
    }

    /// Текстурная нода в vertex-цепочке — NodeKindForbidden (textureSample
    /// в vertex запрещён WGSL).
    #[test]
    fn texture_in_vertex_chain_rejected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "текстура в вершине".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SampleTexture),
                n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::NodeKindForbidden { node: 1, .. }
        ));
    }

    /// Нода vertex-стадии во фрагментной цепочке — запрещена: vs_pos живёт
    /// только в vs-функциях.
    #[test]
    fn vertex_node_in_fragment_chain_rejected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "вершина в фрагменте".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::VertexPosition),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::NodeKindForbidden { node: 1, .. }
        ));
    }

    /// Две ноды VertexOutput — OutputCount; VertexOutput в post-графе —
    /// NodeKindForbidden.
    #[test]
    fn vertex_output_count_and_kind_rules() {
        let double = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "две вершины".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::VertexOutput),
                n(2, 0.0, 0.0, SgNodeKind::VertexOutput),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&double)).unwrap_err(),
            SgError::OutputCount { found: 2 }
        );
        let in_post = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Post,
            name: "вершина в посте".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::VertexOutput),
                n(2, 0.0, 0.0, SgNodeKind::PostOutput),
            ],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(POST_WGSL, Some(&in_post)).unwrap_err(),
            SgError::NodeKindForbidden { node: 1, .. }
        ));
    }

    /// Тангент (мир) — только surface-графы; vertex-выход сериализуется
    /// и меняет ключ структуры варианта.
    #[test]
    fn tangent_world_surface_only_and_serialization() {
        let glass = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Glass,
            name: "тангент в стекле".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::TangentWorld),
                n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(GLASS_WGSL, Some(&glass)).unwrap_err(),
            SgError::NodeKindForbidden { node: 1, .. }
        ));

        let mut g = ShaderGraph::new_surface("сериал");
        g.nodes.push(n(9, 40.0, 40.0, SgNodeKind::VertexOutput));
        let s = g.to_gsg_string().unwrap();
        assert!(s.contains("kind: vertex-output"), "{s}");
        let back = ShaderGraph::from_gsg_str(&s).unwrap();
        assert!(back
            .nodes
            .iter()
            .any(|x| matches!(x.kind, SgNodeKind::VertexOutput)));
        // Ключ структуры чувствителен к vertex-части (варианты перекомпилируются).
        let without = ShaderGraph::new_surface("сериал");
        assert_ne!(g.structure_key(), without.structure_key());
    }

    /// Ребро в несуществующий узел/порт — BadEdge, не паника.
    #[test]
    fn dangling_edge_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "висячий".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
            edges: vec![e(99, 0, 1, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: f32::NAN }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    7,
                    12.5,
                    -3.0,
                    SgNodeKind::ConstantColor {
                        value: [1.0, 0.5, 0.25],
                    },
                ),
                n(2, 0.0, 0.0, SgNodeKind::CombineVec3),
                n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(2, 0, 1, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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

    /// Golden (R6a): полный WGSL-текст кодогена для минимальных surface-
    /// и glass-графов — идентичен эталонам построчно. Поверх
    /// сгенерированного текста живут structure_key/хеши вариантов и
    /// naga-валидация: любой рефакторинг кодогена обязан сохранить вывод.
    /// Сравнение с нормализацией CRLF/LF — шаблоны *.wgsl в репо под
    /// eol=lf, рабочая копия может быть CRLF (content не меняется).
    #[test]
    fn codegen_wgsl_golden() {
        fn norm(s: &str) -> String {
            s.replace(
                "
", "
",
            )
            .replace('\u{0d}', "\n")
        }
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "golden".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::Time),
                n(3, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            norm(&fragment_source(MESH_WGSL, Some(&g)).unwrap()),
            norm(include_str!("../tests/golden/surface_min.wgsl"))
        );
        let gg = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Glass,
            name: "golden-glass".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            norm(&fragment_source(GLASS_WGSL, Some(&gg)).unwrap()),
            norm(include_str!("../tests/golden/glass_min.wgsl"))
        );
        let gc = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: "golden-compute".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            norm(&fragment_source(COMPUTE_WGSL, Some(&gc)).unwrap()),
            norm(include_str!("../tests/golden/compute_min.wgsl"))
        );
    }

    /// SG15a: пустой compute-граф валиден на шаблоне compute_graph.wgsl,
    /// дефолт — vec4f(1.0); textureStore читает sg_color после блока.
    #[test]
    fn compute_graph_codegen_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: "compute".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_color = vec4f(1.0);"));
        assert!(src.contains("textureStore(chain_out, vec2i(gid.xy), sg_color);"));
    }

    /// SG15a: фрагментные ноды в compute-графе — NodeKindForbidden
    /// (не невнятная ошибка naga про отсутствующий in.uv).
    #[test]
    fn fragment_node_in_compute_is_forbidden() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: "перепутал".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SampleTexture),
                n(2, 0.0, 0.0, SgNodeKind::ComputeOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(COMPUTE_WGSL, Some(&g)).unwrap_err(),
            SgError::NodeKindForbidden {
                node: 1,
                reason: "нода недоступна в compute-графе".into(),
            }
        );
    }

    /// SG15b: compute-ноды эмитят textureLoad по фиксированным биндингам;
    /// полный модуль валиден (naga). Одна общая нода PixelCoord кормит все
    /// загрузки — pix-входы совпадают байт-в-байт.
    #[test]
    fn compute_nodes_codegen_and_validate() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: "compute-ноды".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::PixelCoord),
                n(2, 0.0, 0.0, SgNodeKind::DepthLoad),
                n(3, 0.0, 0.0, SgNodeKind::Gbuffer1Load),
                n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(5, 0.0, 0.0, SgNodeKind::PyramidLoad),
                n(6, 0.0, 0.0, SgNodeKind::TextureLevels),
                n(7, 0.0, 0.0, SgNodeKind::ChainLoad),
                n(8, 0.0, 0.0, SgNodeKind::SplitVec3),
                n(9, 0.0, 0.0, SgNodeKind::SplitVec4),
                n(10, 0.0, 0.0, SgNodeKind::CombineVec4),
                n(12, 0.0, 0.0, SgNodeKind::Multiply),
                n(13, 0.0, 0.0, SgNodeKind::Multiply),
                n(11, 0.0, 0.0, SgNodeKind::ComputeOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(1, 0, 3, 0),
                e(1, 0, 5, 0),
                e(4, 0, 5, 1), // level
                e(1, 0, 7, 0),
                e(3, 0, 8, 0),
                e(8, 0, 10, 0), // normal.x
                e(8, 1, 10, 1), // normal.y
                e(2, 0, 12, 0), // depth × пирамида × уровни — все в достижимые
                e(5, 0, 12, 1),
                e(12, 0, 13, 0),
                e(6, 0, 13, 1),
                e(13, 0, 10, 2),
                e(9, 3, 10, 3), // chain.w
                e(7, 0, 9, 0),
                e(10, 0, 11, 0),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(COMPUTE_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg1_0 = vec2f(gid.xy);"));
        assert!(src.contains("let sg2_0 = textureLoad(g_depth, vec2i(sg1_0), 0);"));
        assert!(src.contains("let sg3_0 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).xyz;"));
        assert!(src.contains("let sg3_1 = textureLoad(g_normal_rough, vec2i(sg1_0), 0).w;"));
        assert!(src.contains(
            "let sg5_0 = textureLoad(g_depth_pyramid, vec2i(sg1_0), u32(max(sg_params.data[16].x, 0.0))).x;"
        ));
        assert!(src.contains("let sg6_0 = f32(textureNumLevels(g_depth_pyramid));"));
        assert!(src.contains("let sg7_0 = textureLoad(chain_in, vec2i(sg1_0), 0);"));
        // ScreenSize в compute читает глубину, а не scene_color (SG15b).
        let mut g2 = g.clone();
        g2.nodes
            .push(n(14, 0.0, 0.0, SgNodeKind::TextureDimensions));
        g2.nodes.push(n(15, 0.0, 0.0, SgNodeKind::Multiply));
        g2.nodes.push(n(16, 0.0, 0.0, SgNodeKind::SplitVec2));
        g2.edges.push(e(14, 0, 15, 0));
        g2.edges.push(e(2, 0, 15, 1));
        g2.edges.push(e(15, 0, 16, 0));
        g2.edges.push(e(16, 0, 10, 0));
        g2.edges.remove(e_idx(&g2, 8, 0, 10, 0));
        let src2 = fragment_source(COMPUTE_WGSL, Some(&g2)).unwrap();
        validate_wgsl(&src2).unwrap();
        assert!(
            src2.contains("let sg14_0 = vec2f(textureDimensions(g_depth));"),
            "ScreenSize в compute должен читать g_depth"
        );
    }

    /// Индекс ребра в тестовом графе (для правки набора рёбер на месте).
    fn e_idx(g: &ShaderGraph, from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> usize {
        g.edges
            .iter()
            .position(|ed| {
                ed.from_node == from_node
                    && ed.from_port == from_port
                    && ed.to_node == to_node
                    && ed.to_port == to_port
            })
            .unwrap()
    }

    /// SG15a: выход compute-графа во фрагментном классе не находится —
    /// та же конфигурационная ошибка, что Surface-выход в post.
    #[test]
    fn compute_output_in_surface_is_output_count_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "перепутал".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::ComputeOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::OutputCount { found: 0 }
        );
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::PostOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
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
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantTexture {
                        path: "assets/textures/grid.png".into(),
                    },
                ),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let missing = bake_textures(&mut g, &mut |p| {
            (p == "assets/textures/grid.png").then_some(3)
        });
        assert!(missing.is_empty());
        assert!(matches!(
            g.nodes[0].kind,
            SgNodeKind::BakedTexture { layer: 3 }
        ));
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
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantTexture {
                        path: "assets/textures/нет.png".into(),
                    },
                ),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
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
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "рельеф".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SampleNormal),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 4)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("pow(textureSample(material_tex, material_sampler, in.uv, i32(object.info.w + 0.5)).rgb"));
        assert!(src.contains("let sg_normal = sg1_0;"));
        assert!(src.contains("select(in.normal, sg_n_world"));
        // Незапечённый ConstantTexture (панель до extract) валиден: белый слой.
        let mut g2 = g.clone();
        g2.nodes[0].kind = SgNodeKind::ConstantTexture {
            path: "x.png".into(),
        };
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

    /// SG8: узлы-параметры читают uniform-страницу; декларация дописана
    /// на уровень модуля; без параметров декларации нет.
    #[test]
    fn param_nodes_codegen_reads_uniform_page() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "параметры".into(),
            params: vec![
                SgParam {
                    name: "tint".into(),
                    default: SgParamValue::Color([1.0, 0.5, 0.5, 1.0]),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "scale".into(),
                    default: SgParamValue::Scalar(4.0),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "tex".into(),
                    default: SgParamValue::Texture("assets/textures/grid.png".into()),
                    is_static: false,
                    range: None,
                },
            ],
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::ParamColor {
                        name: "tint".into(),
                    },
                ),
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::ParamScalar {
                        name: "scale".into(),
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::ParamTexture { name: "tex".into() }),
                n(4, 0.0, 0.0, SgNodeKind::Multiply),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 4, 0), e(3, 0, 4, 1), e(4, 0, 5, 0), e(2, 0, 5, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        // Сортировка по имени: scale=0, tex=1, tint=2 — независимо от
        // порядка в файле.
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("struct SgParams"));
        assert!(src.contains("@group(1) @binding(3) var<uniform> sg_params: SgParams;"));
        assert!(src.contains("sg_params.data[2].rgb"));
        assert!(src.contains("sg_params.data[0].x"));
        assert!(src.contains("i32(sg_params.data[1].x + 0.5)"));
        // Пост — свой свободный биндинг (b4) и своя выходная нода.
        let mut gp = g.clone();
        gp.kind = SgKind::Post;
        gp.nodes.retain(|nd| nd.id != 5);
        gp.nodes.push(n(5, 0.0, 0.0, SgNodeKind::PostOutput));
        gp.edges.retain(|ed| ed.to_node != 5);
        gp.edges.push(e(4, 0, 5, 0));
        let post = fragment_source(POST_WGSL, Some(&gp)).unwrap();
        validate_wgsl(&post).unwrap();
        assert!(post.contains("@group(1) @binding(4) var<uniform> sg_params: SgParams;"));
        // Граф без параметров декларацию не получает.
        let plain = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
        assert!(!plain.contains("SgParams"));
    }

    /// SG22e: значение константы графа — СТРУКТУРНО (запечено в WGSL,
    /// смена = перекомпиляция варианта), в отличие от дефолта параметра.
    #[test]
    fn sg22e_const_value_is_structural() {
        let mk = |boost: f32| ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ключ-конст".into(),
            params: vec![SgParam {
                name: "dyn".into(),
                default: SgParamValue::Scalar(1.0),
                is_static: false,
                range: None,
            }],
            consts: vec![SgConst {
                name: "BOOST".into(),
                value: SgParamValue::Scalar(boost),
            }],
            nodes: vec![],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let a = mk(1.0);
        let b = mk(2.0);
        assert_ne!(
            a.structure_key(),
            b.structure_key(),
            "значение константы структурно"
        );
        let mut c = mk(1.0);
        c.params[0].default = SgParamValue::Scalar(9.0);
        assert_eq!(
            a.structure_key(),
            c.structure_key(),
            "дефолт динамики — не структура (контраст)"
        );
    }

    /// SG8: значения не структурны — смена дефолта и оверрайда держит
    /// structure_key; переименование и смена нод — меняют.
    #[test]
    fn structure_key_ignores_param_values() {
        let mk = |tint: [f32; 4], name: &str| ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "ключ".into(),
            params: vec![SgParam {
                name: name.into(),
                default: SgParamValue::Color(tint),
                is_static: false,
                range: None,
            }],
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ParamColor { name: name.into() }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            consts: Vec::new(),
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let a = mk([1.0, 0.0, 0.0, 1.0], "tint");
        let b = mk([0.0, 1.0, 0.0, 0.5], "tint");
        assert_eq!(
            a.structure_key(),
            b.structure_key(),
            "смена дефолта — не структура"
        );
        let c = mk([1.0, 0.0, 0.0, 1.0], "оттенок");
        assert_ne!(
            a.structure_key(),
            c.structure_key(),
            "переименование — структура"
        );
        // Запечённый слой остаётся структурным (инлайнится в код WGSL).
        let mut d = ShaderGraph::new_surface("слой");
        d.nodes
            .push(n(3, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 3 }));
        let mut e5 = d.clone();
        e5.nodes.pop();
        e5.nodes
            .push(n(3, 0.0, 0.0, SgNodeKind::BakedTexture { layer: 5 }));
        assert_ne!(d.structure_key(), e5.structure_key());
    }

    /// SG17a: константные ноды получают слоты после параметров (по
    /// возрастанию id, лимит MAX_SG_CONSTS), кодоген читает uniform,
    /// правка значения не меняет structure_key.
    #[test]
    fn buffered_consts_slots_codegen_and_structure_key() {
        let mk = |power: f32| ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "консты".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(2, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::Power),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: power }),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(3, 0, 4, 0),
                e(6, 0, 4, 1),
                e(4, 0, 5, 0),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        // Слоты по возрастанию id: n2 → 16, n6 → 17.
        let g = mk(8.0);
        assert_eq!(
            g.buffered_consts()
                .iter()
                .map(|(id, ..)| *id)
                .collect::<Vec<_>>(),
            vec![2, 6]
        );
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg3_0 = (sg1_0 * vec3f(sg_params.data[16].x));"));
        assert!(src.contains("pow(sg3_0, vec3f(sg_params.data[17].x))"));
        // Правка значения буферизованной константы — не структура.
        assert_eq!(g.structure_key(), mk(3.0).structure_key());
        // А страница и её ключ меняются.
        let mut no = |p: &str| Some(0u32);
        let (_, _, key8) = params_page(&g, &mut no, &BTreeMap::new());
        let (_, _, key3) = params_page(&mk(3.0), &mut no, &BTreeMap::new());
        assert_ne!(key8, key3, "смена константы — новая страница");
        let (page, _, _) = params_page(&g, &mut no, &BTreeMap::new());
        assert_eq!(page[MAX_SG_PARAMS * 4], 2.0);
        assert_eq!(page[(MAX_SG_PARAMS + 1) * 4], 8.0);
    }

    /// SG17a: констант сверх лимита — первые 16 по id в страницу, остальные
    /// инлайн-фолбэком и остаются структурными.
    #[test]
    fn consts_over_limit_fall_back_to_inline() {
        let mut nodes = vec![
            n(100, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(200, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ];
        let mut edges = vec![e(100, 0, 200, 0)];
        // 17 констант с id 1..=17; питает roughness первая и последняя.
        for i in 1..=17u64 {
            nodes.push(n(
                i,
                0.0,
                0.0,
                SgNodeKind::ConstantScalar { value: i as f32 },
            ));
        }
        edges.push(e(1, 0, 200, 1));
        edges.push(e(17, 0, 200, 2));
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "перелимит".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes,
            edges,
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(g.buffered_consts().len(), MAX_SG_CONSTS);
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        // n1 в странице (слот 16), n17 — последняя, за лимитом → литерал.
        assert!(src.contains("sg_params.data[16].x"));
        assert!(src.contains("17"));
        assert!(!src.contains("sg_params.data[32]"));
        // Смена за-лимитной константы остаётся структурной.
        let mut g2 = g.clone();
        for n in &mut g2.nodes {
            if n.id == 17 {
                n.kind = SgNodeKind::ConstantScalar { value: 9.0 };
            }
        }
        assert_ne!(g.structure_key(), g2.structure_key());
    }

    /// SG17a: граф только с константами (без params) получает декларацию
    /// sg_params; экспорт в .wgsl инлайнит литералы.
    #[test]
    fn const_only_graph_decl_and_export_inlines() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "только консты".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantColor {
                        value: [0.2, 0.4, 0.6],
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 3, 0), e(2, 0, 3, 1), e(3, 0, 4, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(g.params_use(), "константы требуют декларации sg_params");
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("var<uniform> sg_params"));
        assert!(src.contains("sg_params.data[16].rgb"));
        let exported = fragment_source_export(MESH_WGSL, &g, &NoFnSource).unwrap();
        validate_wgsl(&exported).unwrap();
        assert!(
            exported.contains("vec3f(0.2, 0.4, 0.6)"),
            "экспорт инлайнит литерал: {exported}"
        );
        assert!(!exported.contains("sg_params.data[16]"));
    }

    /// SG8: узел-параметр без объявления в таблице и несовместимый тип —
    /// ошибки валидации.
    #[test]
    fn param_validation_errors() {
        let mut g = ShaderGraph::new_surface("мимо");
        g.nodes.push(n(
            9,
            0.0,
            0.0,
            SgNodeKind::ParamScalar {
                name: "нет".into()
            },
        ));
        g.edges.push(e(9, 0, 1, 1));
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::BadParam { .. }
        ));
        // Объявлен цветом, узел ждёт скаляр.
        let mut g2 = ShaderGraph::new_surface("не тот тип");
        g2.params.push(SgParam {
            name: "x".into(),
            default: SgParamValue::Color([0.0; 4]),
            is_static: false,
            range: None,
        });
        g2.nodes
            .push(n(9, 0.0, 0.0, SgNodeKind::ParamScalar { name: "x".into() }));
        g2.edges.push(e(9, 0, 1, 1));
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g2)).unwrap_err(),
            SgError::BadParam { .. }
        ));
        // Лимит страницы.
        let mut g3 = ShaderGraph::new_surface("много");
        for i in 0..MAX_SG_PARAMS + 1 {
            g3.params.push(SgParam {
                name: format!("p{i}"),
                default: SgParamValue::Scalar(0.0),
                is_static: false,
                range: None,
            });
        }
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g3)).unwrap_err(),
            SgError::BadParams { .. }
        ));
    }

    /// SG8: страница параметров — сортировка по имени, оверрайды поверх
    /// дефолтов, резолв текстур в слои, ключ различает значения.
    #[test]
    fn params_page_layout_and_overrides() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "страница".into(),
            params: vec![
                SgParam {
                    name: "zeta".into(),
                    default: SgParamValue::Scalar(1.0),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "alpha".into(),
                    default: SgParamValue::Texture("assets/t.png".into()),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "mid".into(),
                    default: SgParamValue::Color([0.1, 0.2, 0.3, 0.4]),
                    is_static: false,
                    range: None,
                },
            ],
            consts: Vec::new(),
            nodes: vec![n(1, 0.0, 0.0, SgNodeKind::SurfaceOutput)],
            edges: vec![],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let mut resolve = |p: &str| (p == "assets/t.png").then_some(7);
        let (page, missing, key) = params_page(&g, &mut resolve, &BTreeMap::new());
        assert!(missing.is_empty());
        // alpha (текстура) → строка 0, mid → 1, zeta → 2.
        assert_eq!(page[0], 7.0);
        assert_eq!(&page[4..8], &[0.1, 0.2, 0.3, 0.4]);
        assert_eq!(page[8], 1.0);
        // Оверрайд перекрывает дефолт и меняет ключ; частичный оверрайд
        // ключ тоже меняет.
        let mut over = BTreeMap::new();
        over.insert("zeta".to_string(), SgParamValue::Scalar(5.0));
        let (_, _, key_over) = params_page(&g, &mut resolve, &over);
        assert_ne!(key, key_over);
        let (_, _, key_same) = params_page(&g, &mut resolve, &BTreeMap::new());
        assert_eq!(key, key_same);
        // Нет пути в библиотеке — слой 0 и путь в отчёте.
        let (page2, missing2, _) = params_page(&g, &mut |_| None, &BTreeMap::new());
        assert_eq!(missing2, vec!["assets/t.png".to_string()]);
        assert_eq!(page2[0], 0.0);
    }

    /// SG22a: все типы параметров ездят через serde; legacy-формы старых
    /// файлов читаются как раньше (целый литерал — Scalar, не Int!), а
    /// Int ездит только в тегированной форме `{int: N}`.
    #[test]
    fn sg22_serde_all_param_types_and_legacy() {
        let yaml = "\
- name: a
  default: 1
- name: b
  default: 0.5
- name: c
  default: [0.25, 0.5]
- name: d
  default: [0.1, 0.2, 0.3]
- name: e
  default: [1.0, 0.0, 0.0, 1.0]
- name: f
  default: assets/t.png
- name: g
  default:
    int: 5
- name: h
  default: true
- name: i
  default: 2.0
  range: [0.0, 4.0]
";
        let ps: Vec<SgParam> = serde_yaml_ng::from_str(yaml).unwrap();
        let ty = |i: usize| ps[i].default.ty();
        assert_eq!(
            ty(0),
            SgParamType::Scalar,
            "целый литерал — Scalar (legacy)"
        );
        assert_eq!(ps[0].default, SgParamValue::Scalar(1.0));
        assert_eq!(ty(1), SgParamType::Scalar);
        assert_eq!(ty(2), SgParamType::Vec2);
        assert_eq!(ty(3), SgParamType::Vec3);
        assert_eq!(ty(4), SgParamType::Color);
        assert_eq!(ty(5), SgParamType::Texture);
        assert_eq!(ty(6), SgParamType::Int);
        assert_eq!(ps[6].default, SgParamValue::Int(SgInt(5)));
        assert_eq!(ty(7), SgParamType::Bool);
        assert_eq!(ps[8].range, Some([0.0, 4.0]));
        // Round-trip: каждый тип сохраняется и читается бит-в-бит.
        let text = serde_yaml_ng::to_string(&ps).unwrap();
        assert!(text.contains("int: 5"), "Int — тегированная форма");
        let back: Vec<SgParam> = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(ps, back);
        // None-диапазон не пишется (формат старых файлов не растёт).
        let one: Vec<SgParam> = serde_yaml_ng::from_str("- name: x\n  default: 0.5\n").unwrap();
        assert!(!serde_yaml_ng::to_string(&one).unwrap().contains("range"));
    }

    /// SG22a: диапазон слайдера — чисто редакторское: в structure_key не
    /// входит (смена не перекомпилирует вариант), в структуру нод не лезет.
    #[test]
    fn sg22_range_is_not_structural() {
        let mk = |range: Option<[f32; 2]>| {
            // new_surface уже несёт SurfaceOutput (id 1) — roughness-порт 1.
            let mut g = ShaderGraph::new_surface("диапазон");
            g.params.push(SgParam {
                name: "amt".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range,
            });
            g.nodes.push(n(
                2,
                0.0,
                0.0,
                SgNodeKind::ParamScalar { name: "amt".into() },
            ));
            g.edges.push(e(2, 0, 1, 1));
            g
        };
        assert_eq!(
            mk(None).structure_key(),
            mk(Some([0.0, 1.0])).structure_key(),
            "range не входит в ключ варианта"
        );
        // Смена дефолта при заданном range тоже не структурна.
        let mut g = mk(Some([0.0, 1.0]));
        g.params[0].default = SgParamValue::Scalar(0.9);
        assert_eq!(g.structure_key(), mk(Some([0.0, 1.0])).structure_key());
    }

    /// SG22a: ноды новых типов читают свою строку страницы (Int — как f32,
    /// Bool — bool через `> 0.5`, vec2/vec3 — свизлы); модуль валиден naga.
    #[test]
    fn sg22_new_param_node_kinds_codegen() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "типы".into(),
            params: vec![
                SgParam {
                    name: "count".into(),
                    default: SgParamValue::Int(SgInt(3)),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "flag".into(),
                    default: SgParamValue::Bool(true),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "uv_scale".into(),
                    default: SgParamValue::Vec2([1.0, 2.0]),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "alb".into(),
                    default: SgParamValue::Vec3([0.2, 0.3, 0.4]),
                    is_static: false,
                    range: None,
                },
                SgParam {
                    name: "nrm".into(),
                    default: SgParamValue::Vec3([0.0, 1.0, 0.0]),
                    is_static: false,
                    range: None,
                },
            ],
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::ParamInt {
                        name: "count".into(),
                    },
                ),
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::ParamBool {
                        name: "flag".into(),
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::Select),
                n(
                    4,
                    0.0,
                    0.0,
                    SgNodeKind::ParamVec2 {
                        name: "uv_scale".into(),
                    },
                ),
                n(5, 0.0, 0.0, SgNodeKind::Dot),
                n(6, 0.0, 0.0, SgNodeKind::ParamVec3 { name: "alb".into() }),
                n(7, 0.0, 0.0, SgNodeKind::ParamVec3 { name: "nrm".into() }),
                n(8, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            // Select(1.0, 0.0, flag) → metallic; Dot(uv_scale) → custom_lighting.
            edges: vec![
                e(1, 0, 8, 1),
                e(2, 0, 3, 2),
                e(3, 0, 8, 2),
                e(4, 0, 5, 0),
                e(5, 0, 8, 5),
                e(6, 0, 8, 0),
                e(7, 0, 8, 4),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        // Слоты по имени: alb=0, count=1, flag=2, nrm=3, uv_scale=4.
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(
            src.contains("let sg1_0 = sg_params.data[1].x;"),
            "Int — f32-чтение"
        );
        assert!(
            src.contains("sg_params.data[2].x > 0.5"),
            "Bool — bool-выход"
        );
        assert!(src.contains("sg_params.data[4].xy"), "vec2 — свизл xy");
        assert!(src.contains("sg_params.data[0].xyz"), "vec3 — свизл xyz");
        assert!(src.contains("select("), "Bool в cond селекта");
    }

    /// SG22a: страница упаковывает новые типы (Int/Bool в .x как f32,
    /// vec2/vec3 в начало строки), оверрайды перекрывают дефолты.
    #[test]
    fn sg22_params_page_packs_new_types() {
        let mut g = ShaderGraph::new_surface("упаковка");
        g.params = vec![
            SgParam {
                name: "b".into(),
                default: SgParamValue::Bool(false),
                is_static: false,
                range: None,
            },
            SgParam {
                name: "i".into(),
                default: SgParamValue::Int(SgInt(7)),
                is_static: false,
                range: None,
            },
            SgParam {
                name: "v2".into(),
                default: SgParamValue::Vec2([3.0, 4.0]),
                is_static: false,
                range: None,
            },
            SgParam {
                name: "v3".into(),
                default: SgParamValue::Vec3([5.0, 6.0, 7.0]),
                is_static: false,
                range: None,
            },
        ];
        let (page, missing, _) = params_page(&g, &mut |_| None, &BTreeMap::new());
        assert!(missing.is_empty());
        // Слоты: b=0, i=1, v2=2, v3=3.
        assert_eq!(page[0], 0.0);
        assert_eq!(page[4], 7.0);
        assert_eq!(&page[8..12], &[3.0, 4.0, 0.0, 0.0]);
        assert_eq!(&page[12..16], &[5.0, 6.0, 7.0, 0.0]);
        // Оверрайд флага переворачивает .x.
        let mut over = BTreeMap::new();
        over.insert("b".to_string(), SgParamValue::Bool(true));
        let (page2, ..) = params_page(&g, &mut |_| None, &over);
        assert_eq!(page2[0], 1.0);
    }

    /// SG22a: статические Int/Bool рулят StaticSwitch (≠0 / true — ветка
    /// «true»), мёртвая ветка и её подграф не эмитятся.
    #[test]
    fn sg22_static_int_bool_switch() {
        let mk = |mode: i32, on: bool| {
            // new_surface уже несёт SurfaceOutput (id 1): roughness-порт 1,
            // metallic-порт 2.
            let mut g = ShaderGraph::new_surface("статы-типы");
            g.params = vec![
                SgParam {
                    name: "mode".into(),
                    default: SgParamValue::Int(SgInt(mode)),
                    is_static: true,
                    range: None,
                },
                SgParam {
                    name: "on".into(),
                    default: SgParamValue::Bool(on),
                    is_static: true,
                    range: None,
                },
            ];
            g.nodes.extend([
                n(
                    2,
                    0.0,
                    0.0,
                    SgNodeKind::StaticSwitch {
                        name: "mode".into(),
                    },
                ),
                n(3, 0.0, 0.0, SgNodeKind::StaticSwitch { name: "on".into() }),
                n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 9.0 }),
                n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 7.0 }),
                n(6, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 5.0 }),
                n(7, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 3.0 }),
            ]);
            g.edges = vec![
                e(4, 0, 2, 0),
                e(5, 0, 2, 1),
                e(6, 0, 3, 0),
                e(7, 0, 3, 1),
                e(2, 0, 1, 1),
                e(3, 0, 1, 2),
            ];
            g
        };
        // mode=1 (≠0) → ветка true (константа 9.0); on=false → ветка false
        // (3.0). Константы едут в страницу SG17a: слоты по id — 4→16,
        // 5→17, 6→18, 7→19; мёртвая ветка своего слота не читает.
        let src = fragment_source(MESH_WGSL, Some(&mk(1, false))).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(
            src.contains("let sg2_0 = sg_params.data[16].x;"),
            "Int: ≠0 → true-ветка"
        );
        assert!(
            !src.contains("sg_params.data[17]"),
            "мёртвая false-ветка Int не эмитится"
        );
        assert!(
            src.contains("let sg3_0 = sg_params.data[19].x;"),
            "Bool: false → false-ветка"
        );
        assert!(
            !src.contains("sg_params.data[18]"),
            "мёртвая true-ветка Bool не эмитится"
        );
        // Инверсии.
        let src2 = fragment_source(MESH_WGSL, Some(&mk(0, true))).unwrap();
        assert!(src2.contains("let sg2_0 = sg_params.data[17].x;"));
        assert!(src2.contains("let sg3_0 = sg_params.data[18].x;"));
    }

    /// SG22a: нода ждёт свой тип параметра — несовпадение даёт BadParam.
    #[test]
    fn sg22_param_kind_type_mismatch() {
        let mut g = ShaderGraph::new_surface("мисматч");
        g.params.push(SgParam {
            name: "x".into(),
            default: SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
        });
        g.nodes
            .push(n(2, 0.0, 0.0, SgNodeKind::ParamInt { name: "x".into() }));
        g.edges.push(e(2, 0, 1, 1));
        let err = fragment_source(MESH_WGSL, Some(&g)).unwrap_err();
        assert!(
            matches!(err, SgError::BadParam { ref reason, .. } if reason.contains("целое")),
            "ожидалась ошибка типа, got: {err:?}"
        );
    }

    /// SG10a: математика — Dot даёт скаляр, Fresnel — формула Шлика,
    /// Normalize полиморфен, Cross строго vec3.
    #[test]
    fn math_nodes_codegen() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "математика".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Normal),
                n(2, 0.0, 0.0, SgNodeKind::Dot),
                n(3, 0.0, 0.0, SgNodeKind::Fresnel),
                n(4, 0.0, 0.0, SgNodeKind::Multiply),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(6, 0.0, 0.0, SgNodeKind::Cross),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(1, 0, 2, 1), // dot(n, n)
                e(1, 0, 3, 0), // cosθ = n·v ≈ n (демо)
                e(2, 0, 4, 1),
                e(3, 0, 4, 0),
                e(4, 0, 5, 0),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg2_0 = dot(sg1_0, sg1_0);"));
        let fresnel_line = src
            .lines()
            .find(|l| l.contains("let sg3_0"))
            .expect("строка френеля")
            .to_string();
        assert!(
            fresnel_line.contains("pow(1.0 - saturate(sg1_0)") && fresnel_line.contains("5.0"),
            "френель: {fresnel_line}"
        );
        // Dot-выход скалярный: сплат до vec3 в multiply с vec3.
        assert!(src.contains("vec3f(sg2_0)"));
        // Cross со скаляром — ошибка типов (строгий vec3).
        let mut bad = ShaderGraph::new_surface("кросс");
        bad.nodes.push(n(9, 0.0, 0.0, SgNodeKind::Cross));
        bad.edges.push(e(9, 0, 1, 1));
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&bad)).unwrap_err(),
            SgError::TypeMismatch { .. }
        ));
    }

    /// SG10b: TBN-нода — cotangent-фрейм в теле графа (surface-шаблон).
    #[test]
    fn tangent_normal_to_world_node() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "тбн".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::TangentNormalToWorld),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 4)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("dpdx(in.world) * dpdy(in.uv).y"));
        assert!(src.contains("let sg_normal = sg1_0;"));
    }

    /// SG11b: статический переключатель — мёртвая ветка не эмитится,
    /// значение входит в structure_key (смена = перекомпиляция варианта),
    /// подграф мёртвой ветки может быть даже невалидным.
    #[test]
    fn static_switch_dead_branch_not_emitted() {
        let mk = |strength: f32| ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "переключатель".into(),
            params: vec![SgParam {
                name: "detail".into(),
                default: SgParamValue::Scalar(strength),
                is_static: true,
                range: None,
            }],
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::Time),
                n(2, 0.0, 0.0, SgNodeKind::Sin),
                n(
                    3,
                    0.0,
                    0.0,
                    SgNodeKind::StaticSwitch {
                        name: "detail".into(),
                    },
                ),
                n(4, 0.0, 0.0, SgNodeKind::ObjectRoughness),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            consts: Vec::new(),
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 0, 3, 0), // true-ветка: пульс
                e(4, 0, 3, 1), // false-ветка: константа материала
                e(3, 0, 5, 1), // roughness
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        // Стат false (0.0): live-ветка — roughness материала; sin не эмитится.
        let off = mk(0.0);
        let src = fragment_source(MESH_WGSL, Some(&off)).unwrap();
        validate_wgsl(&src).unwrap();
        let line = src.lines().find(|l| l.contains("let sg3_0")).unwrap();
        assert!(
            line.contains("sg4_0"),
            "выбрана false-ветка (источник roughness), факт: {line}"
        );
        assert!(src.contains("let sg4_0 = object.params.x;"));
        assert!(!src.contains("sg2_0"), "мёртвая ветка (sin) не эмитится");
        // Стат true: live-ветка — пульс; структура изменилась.
        let on = mk(1.0);
        let src_on = fragment_source(MESH_WGSL, Some(&on)).unwrap();
        validate_wgsl(&src_on).unwrap();
        let line_on = src_on.lines().find(|l| l.contains("let sg3_0")).unwrap();
        assert!(
            line_on.contains("sg2_0"),
            "выбрана true-ветка, факт: {line_on}"
        );
        assert!(
            !src_on.contains("object.params.x"),
            "мёртвая ветка не читает материал"
        );
        // Значение стата — структура: ключи различаются, дефолтная динамика — нет.
        assert_ne!(on.structure_key(), off.structure_key());
        // Оверрайд стата через fragment_source_with: тот же граф, другой код.
        let mut over = std::collections::BTreeMap::new();
        over.insert("detail".to_string(), SgParamValue::Scalar(1.0));
        let src_over = fragment_source_with(
            MESH_WGSL,
            &off,
            &over,
            &NoFnSource,
            &SgCustomParams::default(),
        )
        .unwrap();
        assert!(
            src_over.contains("let sg3_0 = sg2_0;"),
            "оверрайд стата сработал"
        );
    }

    /// SG12a: порт custom_lighting — дефолт 0.0 (бит-в-бит стандартный
    /// свет), константа 2.0 доезжает в let sg_shading_model.
    #[test]
    fn custom_lighting_port_and_shading_model() {
        let src = fragment_source(MESH_WGSL, Some(&ShaderGraph::new_surface("пустой"))).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_shading_model = 0.0;"));
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "unlit".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 0, 2, 5)], // custom_lighting
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_shading_model = sg_params.data[16].x;"));
    }

    /// SG12a: ноды света читают Frame-uniform (те же значения, что
    /// deferred-пасс).
    #[test]
    fn light_nodes_read_frame_uniform() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "свет".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::SunDirection),
                n(2, 0.0, 0.0, SgNodeKind::SunColor),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::AmbientSky),
                n(5, 0.0, 0.0, SgNodeKind::Add),
                n(6, 0.0, 0.0, SgNodeKind::CameraPos),
                n(7, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(8, 0.0, 0.0, SgNodeKind::NumPointLights),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(3, 0, 5, 0),
                e(4, 0, 5, 1),
                e(5, 0, 7, 3), // emissive
                e(6, 0, 7, 0), // base_color (демо-проводка)
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg1_0 = frame.sun_dir.xyz;"));
        assert!(src.contains("let sg2_0 = (frame.sun_color.rgb * frame.sun_dir.w);"));
        assert!(src.contains("let sg4_0 = frame.ambient_sky.rgb;"));
        assert!(src.contains("let sg6_0 = frame.camera_pos.xyz;"));
        // NumPointLights недостижим от выхода (не подключён) — не эмитится.
        assert!(!src.contains("frame.params.w"));
    }

    /// SG12b: цикл-свёртка — аккумулирует цвет точечных огней; тело
    /// (PointLightByIndex) эмитится внутри for-блока, index подставляется
    /// переменной цикла.
    #[test]
    fn loop_node_folds_point_lights() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "цикл огней".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
                n(2, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Add }),
                n(
                    3,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantColor {
                        value: [0.0, 0.0, 0.0],
                    },
                ),
                n(4, 0.0, 0.0, SgNodeKind::PointLightByIndex),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // count
                e(3, 0, 2, 1), // init = чёрный
                e(2, 1, 4, 0), // index → огонь
                e(4, 2, 2, 2), // color → body
                e(2, 0, 5, 3), // сумма → emissive
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("var sg2_acc = sg_params.data[16].rgb;"));
        assert!(src.contains("for (var sg2_i = 0u; sg2_i < u32(max(sg1_0, 0.0)); sg2_i++) {"));
        // Тело — внутри цикла: PointLightByIndex читает point_lights по
        // переменной цикла (u32(max(f32(sg2_i), 0.0)) — кламп отрицательных).
        assert!(src.contains("let sg4_2 = point_lights[u32(max(f32(sg2_i), 0.0))].color.rgb;"));
        assert!(src.contains("sg2_acc = (sg2_acc + sg4_2);"));
        assert!(src.contains("let sg2_0 = sg2_acc;"));
        assert!(src.contains("let sg_emissive = sg2_0;"));
    }

    /// SG12b: fold Min и скалярный аккумулятор; скаляр-выход сплатится на
    /// векторном порту выхода.
    #[test]
    fn loop_min_fold_and_splat() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "минимум".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 4.0 }),
                n(2, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Min }),
                n(3, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
                n(4, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 0.5 }),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // count = 4
                e(3, 0, 2, 1), // init = 1.0
                e(4, 0, 2, 2), // body = 0.5 (константа, регион пуст)
                e(2, 0, 5, 1), // → roughness (скаляр)
                e(2, 0, 5, 3), // → emissive (вектор: сплат)
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("var sg2_acc = sg_params.data[17].x;"));
        assert!(src.contains(
            "for (var sg2_i = 0u; sg2_i < u32(max(sg_params.data[16].x, 0.0)); sg2_i++) {"
        ));
        assert!(src.contains("sg2_acc = min(sg2_acc, sg_params.data[18].x);"));
        assert!(src.contains("let sg_rough = sg2_0;"));
        assert!(src.contains("let sg_emissive = vec3f(sg2_0);"));
    }

    /// SG12b: узел тела, потребляемый снаружи цикла, — ошибка (его let
    /// скоупится for-блоком).
    #[test]
    fn loop_body_leak_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "утечка тела".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
                n(2, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Add }),
                n(4, 0.0, 0.0, SgNodeKind::PointLightByIndex),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(2, 1, 4, 0), // index → огонь
                e(4, 2, 2, 2), // color → body
                e(2, 0, 5, 3), // сумма → emissive
                e(4, 0, 5, 0), // УТЕЧКА: pos → base_color снаружи
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::LoopBodyLeak {
                node: 4,
                loop_node: 2
            }
        );
    }

    /// SG12b: чтение index вне тела — ошибка (переменная живёт только в for).
    #[test]
    fn loop_index_leak_is_error() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "утечка index".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::NumPointLights),
                n(2, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Add }),
                n(3, 0.0, 0.0, SgNodeKind::PointLightByIndex),
                n(
                    4,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantColor {
                        value: [0.0, 0.0, 0.0],
                    },
                ),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(4, 0, 2, 1),
                e(2, 1, 3, 0), // index → огонь
                e(3, 2, 2, 2), // color → body
                e(2, 0, 5, 3),
                e(2, 1, 5, 1), // УТЕЧКА: index → roughness (вне тела)
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::LoopIndexLeak {
                node: 5,
                loop_node: 2
            }
        );
    }

    /// SG12b: вложенный Loop в теле — отклоняется (v1).
    #[test]
    fn nested_loop_rejected() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "вложенный".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 2.0 }),
                n(2, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Add }),
                n(3, 0.0, 0.0, SgNodeKind::Loop { fold: SgFold::Add }),
                n(
                    4,
                    0.0,
                    0.0,
                    SgNodeKind::ConstantColor {
                        value: [0.0, 0.0, 0.0],
                    },
                ),
                n(5, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0),
                e(4, 0, 2, 1),
                e(1, 0, 3, 0), // внутренний: count
                e(4, 0, 3, 1), // init
                e(4, 0, 3, 2), // body
                e(3, 0, 2, 2), // внутренний цикл — ТЕЛО внешнего
                e(2, 0, 5, 3),
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert!(matches!(
            fragment_source(MESH_WGSL, Some(&g)).unwrap_err(),
            SgError::LoopNested { .. }
        ));
    }

    /// SG12c: ShadowAtten зовёт хелпер атласа; полный модуль валиден
    /// (биндинги b6/b7 объявлены в mesh.wgsl).
    #[test]
    fn shadow_atten_node_validates() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "тень".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, SgNodeKind::ShadowAtten),
                n(2, 0.0, 0.0, SgNodeKind::SunColor),
                n(3, 0.0, 0.0, SgNodeKind::Multiply),
                n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
                n(5, 0.0, 0.0, SgNodeKind::ConstantScalar { value: 1.0 }),
            ],
            edges: vec![
                e(1, 0, 3, 0),
                e(2, 0, 3, 1),
                e(3, 0, 4, 3), // emissive = солнце × тень
                e(5, 0, 4, 5), // custom_lighting = 1
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg1_0 = sg_custom_shadow(in.world);"));
        assert!(src.contains("let sg_shading_model = sg_params.data[16].x;"));
    }

    /// Резолвер функций из библиотеки репозитория (SG19): все
    /// assets/shader_graphs/functions/*.gsf под (0, rel).
    fn repo_fn_map() -> FnMap {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join("assets/shader_graphs/functions");
        let mut map = HashMap::new();
        if let Ok(read) = std::fs::read_dir(&root) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("gsf") {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(g) = ShaderGraph::from_gsg_str(&text) else {
                    continue;
                };
                let rel = path
                    .strip_prefix(
                        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                            .ancestors()
                            .nth(2)
                            .unwrap()
                            .join("assets/"),
                    )
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                map.insert((0u64, rel), g.clone());
                // Плейсхолдеры реимпорта («fn:имя») — тот же граф.
                map.insert((0u64, format!("fn:{}", g.name)), g);
            }
        }
        FnMap(map)
    }

    /// Демо-ассеты в репо каноничны и генерируют валидные модули (все .gsg
    /// дерева assets/shader_graphs).
    /// Layout из снапшотов «Параметров поверхности» самого графа
    /// (repo-тесты: каноничность не зависит от layout'а «Мира»).
    fn repo_custom_of(g: &ShaderGraph) -> SgCustomParams {
        let convert = |pins: &[SgFnPin]| {
            pins.iter()
                .map(|p| SgCustomParam {
                    name: p.name.clone(),
                    kind: match p.ty.as_str() {
                        "i32" => SgCustomKind::I32,
                        "u32" => SgCustomKind::U32,
                        _ => SgCustomKind::F32,
                    },
                })
                .collect::<Vec<SgCustomParam>>()
        };
        let mut custom = SgCustomParams::default();
        for n in &g.nodes {
            match &n.kind {
                SgNodeKind::SurfaceParameters { params } => {
                    custom.surface.extend(convert(params));
                }
                SgNodeKind::MaterialParameters { params } => {
                    custom.material.extend(convert(params));
                }
                _ => {}
            }
        }
        custom
    }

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
            // 42a: layout — снапшоты самих repo-графов (каноничность не
            // зависит от layout'а «Мира»).
            let src = fragment_source_with(
                template,
                &g,
                &BTreeMap::new(),
                &repo_fn_map(),
                &repo_custom_of(&g),
            )
            .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            validate_wgsl(&src).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            checked += 1;
        }
        assert!(checked >= 3, "демо-ассеты .gsg пропали ({checked})");
    }

    /// Дефолты входов ноды: переопределение используется, когда ребра нет;
    /// соседний порт без override берёт статический дефолт таблицы.
    #[test]
    fn node_input_default_override() {
        let mut g = ShaderGraph::new_surface("дефолты");
        let mut out = g.nodes.remove(0);
        out.defaults.insert("roughness".into(), "0.75".into());
        g.nodes.push(out);

        let src = fragment_source(MESH_WGSL, Some(&g)).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(src.contains("let sg_rough = 0.75;"));
        // metallic без override — статический дефолт порта.
        assert!(src.contains("object.params.y"));
    }

    /// Карта дефолтов: пустая не пишется в .gsg (старые файлы читаются
    /// как прежде), непустая переживает round-trip байт-в-байт.
    #[test]
    fn node_defaults_roundtrip() {
        let plain = ShaderGraph::new_surface("без дефолтов");
        let text = plain.to_gsg_string().unwrap();
        assert!(!text.contains("defaults"), "пустая карта не пишется");
        assert!(ShaderGraph::from_gsg_str(&text).unwrap().nodes[0]
            .defaults
            .is_empty());

        let mut with = ShaderGraph::new_surface("с дефолтами");
        let mut out = with.nodes.remove(0);
        out.defaults
            .insert("base_color".into(), "vec3f(1.0, 0.0, 0.0)".into());
        out.defaults.insert("custom_lighting".into(), "1.0".into());
        with.nodes.push(out);
        let text = with.to_gsg_string().unwrap();
        assert!(text.contains("defaults:"));
        let back = ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(back.to_gsg_string().unwrap(), text);
        assert_eq!(back.nodes[0].defaults.len(), 2);
    }

    /// Переопределённый дефолт — часть структуры варианта: ключ меняется
    /// (компилтайм-выражение), в отличие от значений динамических параметров.
    #[test]
    fn node_defaults_are_structural() {
        let mut a = ShaderGraph::new_surface("структура");
        let mut out = a.nodes.remove(0);
        out.defaults.insert("roughness".into(), "0.5".into());
        a.nodes.push(out);
        let b = ShaderGraph::new_surface("структура");
        assert_ne!(a.structure_key(), b.structure_key());
    }

    // ── SG19: функции (.gsf) ─────────────────────────────────────────────

    /// .gsf: вход wp (vec3f), умножение на константу, один выход col.
    fn triplanar_like_fn(scale: f32) -> ShaderGraph {
        let mut g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Function,
            name: "tint".into(),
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
        };
        g.nodes.push(SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "c".into(),
                ty: "vec3f".into(),
                default: "vec3f(1.0)".into(),
            },
        ));
        g.nodes.push(SgNode::new(
            2,
            [240.0, 40.0],
            SgNodeKind::ConstantScalar { value: scale },
        ));
        g.nodes
            .push(SgNode::new(3, [440.0, 40.0], SgNodeKind::Multiply));
        g.nodes.push(SgNode::new(
            4,
            [640.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        g.edges.push(SgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        });
        g.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        });
        g.edges.push(SgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        g
    }

    /// Surface-граф: альбедо = вызов tint(WorldPos).
    fn caller_graph() -> ShaderGraph {
        let mut g = ShaderGraph::new_surface("потребитель");
        g.nodes
            .push(SgNode::new(10, [40.0, 240.0], SgNodeKind::WorldPos));
        g.nodes.push(SgNode::new(
            11,
            [240.0, 240.0],
            SgNodeKind::FunctionCall {
                name: "tint".into(),
                uid: 77,
                path: "shader_graphs/functions/tint.gsf".into(),
                args: vec![SgFnPin {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: "vec3f(1.0)".into(),
                }],
                rets: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        let out_id = g.nodes[0].id;
        g.edges.push(SgEdge {
            from_node: 10,
            from_port: 0,
            to_node: 11,
            to_port: 0,
        });
        g.edges.push(SgEdge {
            from_node: 11,
            from_port: 0,
            to_node: out_id,
            to_port: 0,
        });
        g
    }

    fn fn_map(pairs: Vec<(&str, u64, ShaderGraph)>) -> FnMap {
        let mut m = HashMap::new();
        for (path, uid, g) in pairs {
            m.insert((uid, path.to_string()), g);
        }
        FnMap(m)
    }

    #[test]
    fn sg19_function_emission_and_validation() {
        let fn_g = triplanar_like_fn(2.0);
        let g = caller_graph();
        let src = fragment_source_with(
            MESH_WGSL,
            &g,
            &BTreeMap::new(),
            &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
            &SgCustomParams::default(),
        )
        .unwrap();
        assert!(
            src.contains("fn sg_fn_tint(c: vec3f) -> vec3f {"),
            "сигнатура fn: {src}"
        );
        assert!(src.contains("return sg3_0;"), "return тела функции");
        assert!(src.contains("sg_fn_tint(sg10_0)"), "точка вызова");
        assert!(
            src.contains("let sg11_0 = sg_fn_tint(sg10_0);"),
            "let вызова"
        );
        validate_wgsl(&src).unwrap();
    }

    #[test]
    fn sg19_function_missing_is_error_variant() {
        let g = caller_graph();
        let err = fragment_source_with(
            MESH_WGSL,
            &g,
            &BTreeMap::new(),
            &NoFnSource,
            &SgCustomParams::default(),
        )
        .unwrap_err();
        assert!(matches!(err, SgError::FnMissing { .. }), "{err}");
    }

    #[test]
    fn sg19_function_cycle_detected() {
        // tint вызывает саму себя: FunctionCall на себя же.
        let mut fn_g = triplanar_like_fn(2.0);
        fn_g.nodes.push(SgNode::new(
            5,
            [240.0, 240.0],
            SgNodeKind::FunctionCall {
                name: "tint".into(),
                uid: 77,
                path: "shader_graphs/functions/tint.gsf".into(),
                args: vec![SgFnPin {
                    name: "c".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
                rets: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        fn_g.edges.push(SgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        });
        let g = caller_graph();
        let err = fragment_source_with(
            MESH_WGSL,
            &g,
            &BTreeMap::new(),
            &fn_map(vec![("shader_graphs/functions/tint.gsf", 77, fn_g)]),
            &SgCustomParams::default(),
        )
        .unwrap_err();
        assert!(matches!(err, SgError::FnCycle { .. }), "{err}");
    }

    #[test]
    fn sg19_structure_key_tracks_fn_body() {
        let g = caller_graph();
        let a = triplanar_like_fn(2.0);
        let b = triplanar_like_fn(3.0);
        let src = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, a)]);
        let other = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, b)]);
        let missing = FnMap(HashMap::new());
        let k1 = g.structure_key_with(&BTreeMap::new(), &src);
        let k2 = g.structure_key_with(&BTreeMap::new(), &other);
        let k3 = g.structure_key_with(&BTreeMap::new(), &missing);
        // Тело функции структурно: смена scale (константа вне страницы у
        // .gsf без слота — структурна) меняет ключ; отсутствие функции — тоже.
        assert_ne!(k1, k2, "тело функции — часть ключа");
        assert_ne!(k1, k3, "отсутствие функции — другой ключ");
        let a2 = triplanar_like_fn(2.0);
        let same = fn_map(vec![("shader_graphs/functions/tint.gsf", 77, a2)]);
        assert_eq!(k1, g.structure_key_with(&BTreeMap::new(), &same));
    }

    #[test]
    fn sg19_function_call_in_glass_is_forbidden() {
        let mut g = ShaderGraph::new_surface("стекло");
        g.kind = SgKind::Glass;
        g.nodes[0].kind = SgNodeKind::GlassOutput;
        g.nodes.push(SgNode::new(
            10,
            [40.0, 240.0],
            SgNodeKind::FunctionCall {
                name: "tint".into(),
                uid: 77,
                path: "shader_graphs/functions/tint.gsf".into(),
                args: Vec::new(),
                rets: vec![SgFnPin {
                    name: "col".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                }],
            },
        ));
        g.edges.push(SgEdge {
            from_node: 10,
            from_port: 0,
            to_node: g.nodes[0].id,
            to_port: 0,
        });
        let err = fragment_source_with(
            GLASS_WGSL,
            &g,
            &BTreeMap::new(),
            &fn_map(vec![(
                "shader_graphs/functions/tint.gsf",
                77,
                triplanar_like_fn(2.0),
            )]),
            &SgCustomParams::default(),
        )
        .unwrap_err();
        assert!(matches!(err, SgError::BadFunction { .. }), "{err}");
    }

    #[test]
    fn sg19_gsg_roundtrip_preserves_function_call() {
        // Сериализация: FunctionCall и owned-пины едут через YAML без потерь.
        let g = caller_graph();
        let text = g.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&text).unwrap();
        assert_eq!(back.nodes.len(), g.nodes.len());
        let call = back
            .nodes
            .iter()
            .find(|n| matches!(n.kind, SgNodeKind::FunctionCall { .. }))
            .unwrap();
        match &call.kind {
            SgNodeKind::FunctionCall {
                name,
                uid,
                path,
                args,
                rets,
            } => {
                assert_eq!(name, "tint");
                assert_eq!(*uid, 77);
                assert_eq!(path, "shader_graphs/functions/tint.gsf");
                assert_eq!(args.len(), 1);
                assert_eq!(args[0].name, "c");
                assert_eq!(args[0].ty, "vec3f");
                assert_eq!(rets[0].name, "col");
            }
            _ => unreachable!(),
        }
        // Пины вызова видны портовой таблице (owned-пины).
        assert_eq!(call.kind.inputs().len(), 1);
        assert_eq!(call.kind.inputs()[0].name, "c");
        assert_eq!(call.kind.inputs()[0].default, "vec3f(1.0)");
        assert_eq!(call.kind.outputs().len(), 1);
    }

    #[test]
    fn sg19_multi_output_function_uses_struct() {
        // .gsf с двумя выходами: split vec3 по константной маске.
        let mut fn_g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Function,
            name: "splitter".into(),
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
        };
        fn_g.nodes.push(SgNode::new(
            1,
            [40.0, 40.0],
            SgNodeKind::FunctionInput {
                name: "v".into(),
                ty: "vec3f".into(),
                default: "vec3f(0.0)".into(),
            },
        ));
        fn_g.nodes
            .push(SgNode::new(2, [240.0, 40.0], SgNodeKind::SplitVec3));
        fn_g.nodes.push(SgNode::new(
            3,
            [440.0, 40.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![
                    SgFnPin {
                        name: "x".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "yz_avg".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
            },
        ));
        fn_g.edges.push(SgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        });
        fn_g.edges.push(SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        });
        fn_g.edges.push(SgEdge {
            from_node: 2,
            from_port: 1,
            to_node: 3,
            to_port: 1,
        });
        // Потребитель: скалярный выход 1 → roughness.
        let mut g = ShaderGraph::new_surface("мульти");
        g.nodes
            .push(SgNode::new(10, [40.0, 240.0], SgNodeKind::WorldPos));
        g.nodes.push(SgNode::new(
            11,
            [240.0, 240.0],
            SgNodeKind::FunctionCall {
                name: "splitter".into(),
                uid: 78,
                path: "shader_graphs/functions/splitter.gsf".into(),
                args: vec![SgFnPin {
                    name: "v".into(),
                    ty: "vec3f".into(),
                    default: "vec3f(0.0)".into(),
                }],
                rets: vec![
                    SgFnPin {
                        name: "x".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                    SgFnPin {
                        name: "yz_avg".into(),
                        ty: "f32".into(),
                        default: String::new(),
                    },
                ],
            },
        ));
        let out_id = g.nodes[0].id;
        g.edges.push(SgEdge {
            from_node: 10,
            from_port: 0,
            to_node: 11,
            to_port: 0,
        });
        g.edges.push(SgEdge {
            from_node: 11,
            from_port: 1,
            to_node: out_id,
            to_port: 1,
        });
        let src = fragment_source_with(
            MESH_WGSL,
            &g,
            &BTreeMap::new(),
            &fn_map(vec![("shader_graphs/functions/splitter.gsf", 78, fn_g)]),
            &SgCustomParams::default(),
        )
        .unwrap();
        assert!(
            src.contains("struct SgFnOut_splitter {"),
            "структура: {src}"
        );
        assert!(src.contains("x: f32,"));
        assert!(src.contains("return SgFnOut_splitter(sg2_0, sg2_1);"));
        assert!(
            src.contains("let sg11_c = sg_fn_splitter(sg10_0);"),
            "один вызов в temp"
        );
        assert!(
            src.contains("let sg11_1 = sg11_c.yz_avg;"),
            "поля по портам"
        );
        validate_wgsl(&src).unwrap();
    }

    // ── Кастомные параметры поверхностей (42a) ────────────────────────────

    /// Снапшот пинов ноды «Параметры поверхности» под тестовый layout.
    fn params_node(_id: u64) -> SgNodeKind {
        SgNodeKind::SurfaceParameters {
            params: vec![
                SgFnPin {
                    name: "wipe".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "count".into(),
                    ty: "i32".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "mask".into(),
                    ty: "u32".into(),
                    default: String::new(),
                },
            ],
        }
    }

    /// Layout кадра: wipe f32, count i32, mask u32.
    fn custom_layout(names: &[(&str, SgCustomKind)]) -> SgCustomParams {
        SgCustomParams {
            surface: names
                .iter()
                .map(|(n, k)| SgCustomParam {
                    name: n.to_string(),
                    kind: *k,
                })
                .collect(),
            material: Vec::new(),
        }
    }

    /// 42a: нода читает built-in слова и параметры layout'а — смещения по
    /// имени, биткасты по типу слова; декларация буфера — b9, строки
    /// block_rows. Скаляры на векторных входах сплатятся.
    #[test]
    fn surface_parameters_emits_block_reads() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "параметры".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, params_node(1)),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // object_id → base_color (сплат)
                e(1, 4, 2, 1), // wipe f32 → roughness
                e(1, 5, 2, 2), // count i32 → metalness
                e(1, 6, 2, 3), // mask u32 → emissive
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let custom = custom_layout(&[
            ("wipe", SgCustomKind::F32),
            ("count", SgCustomKind::I32),
            ("mask", SgCustomKind::U32),
        ]);
        let src =
            fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
        validate_wgsl(&src).unwrap();
        // Built-in vec4: слова 0..4 строки 0 из блока на 2 строки (7 слов).
        assert!(
            src.contains("f32(sg_surface_params[in.obj * 2 + 0].x)"),
            "object_id: {src}"
        );
        // Параметры: слова 4.. — строка 1, биткаст по типу слова.
        assert!(src.contains("bitcast<f32>(sg_surface_params[in.obj * 2 + 1].x)"));
        assert!(src.contains("f32(bitcast<i32>(sg_surface_params[in.obj * 2 + 1].y))"));
        assert!(src.contains("f32(sg_surface_params[in.obj * 2 + 1].z)"));
        // Декларация: плоский array<vec4<u32>> (элемент 16 Б — min_binding_size
        // лейаута не зависит от layout), биндинг 9.
        assert!(
            src.contains(
                "@group(1) @binding(9) var<storage, read> sg_surface_params: array<vec4<u32>>;"
            ),
            "декларация буфера: {src}"
        );
    }

    /// 42a: без layout'а кадра (панель/экспорт) имя не резолвится —
    /// внятная ошибка варианта, а не нули.
    #[test]
    fn surface_parameters_without_layout_errors() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "без layout".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, params_node(1)),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 4, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let err = fragment_source(MESH_WGSL, Some(&g))
            .unwrap_err()
            .to_string();
        assert!(err.contains("wipe"), "имя параметра в ошибке: {err}");
    }

    /// 42a: устаревший снапшот (параметр удалён из layout'а) — ошибка
    /// варианта, не чтение чужого слова.
    #[test]
    fn surface_parameters_unknown_name_errors() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "устаревший".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, params_node(1)),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 4, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let custom = custom_layout(&[("другое", SgCustomKind::F32)]);
        let err = fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom)
            .unwrap_err()
            .to_string();
        assert!(err.contains("нет в layout"), "{err}");
    }

    /// 42a: буфер блоков биндит только surface-класс — glass даёт
    /// NodeKindForbidden.
    #[test]
    fn surface_parameters_surface_only() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Glass,
            name: "стекло".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, params_node(1)),
                n(2, 0.0, 0.0, SgNodeKind::GlassOutput),
            ],
            edges: vec![e(1, 0, 2, 0)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let err = fragment_source(GLASS_WGSL, Some(&g))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("параметры поверхности доступны только surface-графам"),
            "{err}"
        );
    }

    /// 42a: снапшот пинов едет через YAML (ассет .gsg) без потерь;
    /// смена снапшота — другая структура варианта.
    #[test]
    fn surface_parameters_round_trip_and_key() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "снапшот".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(1, 0.0, 0.0, params_node(1)),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 4, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            g.nodes[0].kind.outputs().len(),
            7,
            "4 built-in + 3 параметра"
        );
        let text = g.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&text).unwrap();
        let SgNodeKind::SurfaceParameters { params } = &back.nodes[0].kind else {
            panic!("нода потерялась при round-trip");
        };
        assert_eq!(params.len(), 3);
        assert_eq!(params[1].name, "count");
        assert_eq!(params[1].ty, "i32");
        // Снапшот — структура: другой набор пинов — другой ключ варианта.
        let mut other = g.clone();
        other.nodes[0].kind = SgNodeKind::SurfaceParameters {
            params: vec![SgFnPin {
                name: "wipe".into(),
                ty: "f32".into(),
                default: String::new(),
            }],
        };
        assert_ne!(g.structure_key(), other.structure_key());
    }

    /// 42b: «Параметры материала» — слова из материального набора layout'а,
    /// буфер b10 sg_material_params; декларация зеркальна поверхностной.
    #[test]
    fn material_parameters_emits_block_reads() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "материал".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::MaterialParameters {
                        params: vec![
                            SgFnPin {
                                name: "gain".into(),
                                ty: "f32".into(),
                                default: String::new(),
                            },
                            SgFnPin {
                                name: "seed".into(),
                                ty: "i32".into(),
                                default: String::new(),
                            },
                        ],
                    },
                ),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![
                e(1, 0, 2, 0), // object_id → base_color (сплат)
                e(1, 4, 2, 1), // gain f32 → roughness
                e(1, 5, 2, 2), // seed i32 → metalness
            ],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        let custom = SgCustomParams {
            surface: vec![SgCustomParam {
                name: "чужое".into(),
                kind: SgCustomKind::F32,
            }],
            material: vec![
                SgCustomParam {
                    name: "gain".into(),
                    kind: SgCustomKind::F32,
                },
                SgCustomParam {
                    name: "seed".into(),
                    kind: SgCustomKind::I32,
                },
            ],
        };
        let src =
            fragment_source_with(MESH_WGSL, &g, &BTreeMap::new(), &NoFnSource, &custom).unwrap();
        validate_wgsl(&src).unwrap();
        assert!(
            src.contains("f32(sg_material_params[in.obj * 2 + 0].x)"),
            "object_id из материального буфера: {src}"
        );
        assert!(src.contains("bitcast<f32>(sg_material_params[in.obj * 2 + 1].x)"));
        assert!(src.contains("f32(bitcast<i32>(sg_material_params[in.obj * 2 + 1].y))"));
        // Декларация b10; поверхностный буфер граф не использует.
        assert!(
            src.contains(
                "@group(1) @binding(10) var<storage, read> sg_material_params: array<vec4<u32>>;"
            ),
            "декларация b10: {src}"
        );
        assert!(!src.contains("@binding(9)"), "лишний b9: {src}");
    }

    /// 42b: материальный набор едет через YAML и меняет структуру варианта.
    #[test]
    fn material_parameters_round_trip_and_key() {
        let g = ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Surface,
            name: "материал-снапшот".into(),
            params: Vec::new(),
            consts: Vec::new(),
            nodes: vec![
                n(
                    1,
                    0.0,
                    0.0,
                    SgNodeKind::MaterialParameters {
                        params: vec![SgFnPin {
                            name: "mat_g".into(),
                            ty: "f32".into(),
                            default: String::new(),
                        }],
                    },
                ),
                n(2, 0.0, 0.0, SgNodeKind::SurfaceOutput),
            ],
            edges: vec![e(1, 4, 2, 1)],
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
        };
        assert_eq!(
            g.nodes[0].kind.outputs().len(),
            5,
            "4 built-in + 1 параметр"
        );
        let text = g.to_gsg_string().unwrap();
        let back = ShaderGraph::from_gsg_str(&text).unwrap();
        let SgNodeKind::MaterialParameters { params } = &back.nodes[0].kind else {
            panic!("нода потерялась при round-trip");
        };
        assert_eq!(params[0].name, "mat_g");
        let mut other = g.clone();
        other.nodes[0].kind = SgNodeKind::MaterialParameters { params: Vec::new() };
        assert_ne!(g.structure_key(), other.structure_key());
    }

    /// Страж падения браузера (регресс SG21e): открытие
    /// examples/example_depth_fade_compute.gsg вешало движок — заголовок
    /// ноды FreeStore попадал в `unreachable!()` статики title() (динамические
    /// ранние возвраты покрывали не все свободные виды). Заголовок, порты и
    /// выходы обязаны вычисляться для КАЖДОЙ ноды любого ассета examples.
    #[test]
    fn titles_and_ports_render_for_examples() {
        const COMPUTE: &str =
            include_str!("../../../assets/shader_graphs/examples/example_depth_fade_compute.gsg");
        let g = ShaderGraph::from_gsg_str(COMPUTE).expect("пример читается");
        assert!(g
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::FreeStore { .. })));
        for n in &g.nodes {
            let t = n.kind.title();
            assert!(!t.is_empty(), "пустой заголовок: {:?}", n.kind);
            assert!(
                !t.starts_with("Free"),
                "отладочный заголовок вместо человеческого: {t}"
            );
            let _ = n.kind.inputs().len();
            for p in 0..n.kind.outputs().len() as u32 {
                let _ = n.kind.outputs()[p as usize];
            }
        }
    }
}

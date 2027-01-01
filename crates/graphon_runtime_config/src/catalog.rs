//! Single source for the runtime inventory, defaults and Settings UI.

use super::{Apply, Category, Kind, Spec, SwitchSyntax, TextSyntax, Value};
use std::borrow::Cow;

macro_rules! catalog {
    ($($key:ident => ($env:literal, $category:ident, $apply:ident, $kind:expr, $default:expr, $label:literal, $explanation:literal)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Hash)]
        #[repr(u8)]
        pub enum Key { $($key,)* }

        impl Key {
            pub const ALL: &'static [Self] = &[$(Self::$key,)*];

            pub const fn spec(self) -> &'static Spec {
                &SPECS[self as usize]
            }
        }

        static SPECS: &[Spec] = &[
            $(Spec {
                env: $env, category: Category::$category, apply: Apply::$apply,
                kind: $kind, default: $default, label: $label, explanation: $explanation,
            },)*
        ];
    };
}

const SWITCH: Kind = Kind::Switch(SwitchSyntax::Numeric);
const LEGACY_SWITCH: Kind = Kind::Switch(SwitchSyntax::Words);
const fn integer(min: u32, max: u32) -> Kind {
    Kind::Integer { min, max }
}
const fn float(min: f32, max: f32) -> Kind {
    Kind::Float { min, max }
}
const fn choices(options: &'static [&'static str]) -> Kind {
    Kind::Choice(options)
}
const fn text(value: &'static str) -> Value {
    Value::Text(Cow::Borrowed(value))
}

catalog! {
    PipelineCompileThreads => ("GRAPHON_PIPELINE_COMPILE_THREADS", Cpu, Restart, integer(1, 4), Value::Integer(4), "Потоки компиляции шейдеров", "Число потоков для подготовки независимых пайплайнов и вариантов Shader Graph. По умолчанию до 4 потоков, не больше доступных CPU. 1 = последовательная компиляция."),
    ShaderPipelineCache => ("GRAPHON_SHADER_PIPELINE_CACHE", Device, Restart, SWITCH, Value::Bool(true), "Кэш графических пайплайнов", "Сохраняет локальный кэш драйвера для пайплайнов Shader Graph между запусками; не отключает проверку шейдеров."),
    EncodeThreads => ("GRAPHON_ENCODE_THREADS", Cpu, Hot, integer(1, 8), Value::Integer(1), "Диапазоны кодирования GPU", "Число последовательных диапазонов GPU-команд, от 1 до 8. С параллельной записью это верхняя граница числа воркеров."),
    ParallelEncode => ("GRAPHON_PARALLEL_ENCODE", Cpu, Hot, SWITCH, Value::Bool(false), "Параллельное кодирование команд", "Записывает независимые диапазоны на CPU; при одном диапазоне остаётся последовательная запись. Порядок отправки команд сохраняется."),
    EguiRayon => ("GRAPHON_EGUI_RAYON", Cpu, Hot, SWITCH, Value::Bool(false), "Тесселяция egui через Rayon", "Готовая геометрия больших кадров интерфейса строится пакетами на 2–4 потоках. Малые кадры остаются однопоточными. Раскладка и ввод всегда на основном потоке."),
    ExtractThreads => ("GRAPHON_EXTRACT_THREADS", Cpu, Hot, integer(1, 4), Value::Integer(1), "Потоки подготовки сцены", "Число потоков для независимых частей extract."),
    PhysicsThreads => ("GRAPHON_PHYS_THREADS", Cpu, NextUse, integer(1, 4), Value::Integer(1), "Потоки физики", "Используется при следующем запуске Play; уже работающий физический мир не меняется."),
    BehaviorForce => ("GRAPHON_BEHAVIOR_FORCE_PARALLEL", Cpu, Restart, LEGACY_SWITCH, Value::Bool(false), "Принудительный Behavior-параллелизм", "Обходит порог стоимости пакетирования, но не проверки безопасности доступа и не ограничение числа воркеров."),
    BehaviorMt => ("GRAPHON_BEHAVIOR_MT", Cpu, Existing, LEGACY_SWITCH, Value::Bool(true), "Многопоточное исполнение Behavior", "Настройки → Behavior Runtime → Многопоточное исполнение."),
    BehaviorThreads => ("GRAPHON_BEHAVIOR_THREADS", Cpu, Existing, integer(1, 32), Value::Auto, "Потоки Behavior", "Настройки → Behavior Runtime → Worker threads. Auto выбирает до 8 воркеров с учётом потоков навигации."),
    ThreadPriority => ("GRAPHON_THREAD_PRIO", Cpu, Restart, choices(&["0", "1", "2"]), text("1"), "Приоритет потока рендера (Windows)", "0 — обычный, 1 — выше обычного, 2 — высокий. Не меняет приоритет Windows других приложений."),
    ThreadAffinity => ("GRAPHON_THREAD_AFFINITY", Cpu, Restart, Kind::Text(TextSyntax::Affinity), text(""), "Ядра потока рендера (Windows)", "Пусто — Windows выбирает сама. Пример списка: 0-3,8. Поддерживаются индексы 0–63 одной группы; ОС может отклонить маску."),
    Audio => ("GRAPHON_AUDIO", Device, Restart, Kind::Switch(SwitchSyntax::Audio), Value::Bool(true), "Аудиоустройство OpenAL", "Выключение не открывает аудиоустройство. Конкретный выход выбирается в Настройки → Аудио."),
    AsyncCompute => ("GRAPHON_ASYNC_COMPUTE", Device, Restart, SWITCH, Value::Bool(false), "Выделенная очередь Vulkan Compute", "Работает только если адаптер предоставляет выделенную compute-очередь; иначе используется graphics."),
    HardwareRt => ("GRAPHON_HARDWARE_RT", Device, Restart, SWITCH, Value::Bool(false), "Запрос возможностей аппаратного RT", "Запрашивает возможности wgpu, если они доступны. Не переключает WebRay/SSRTGI на неподдерживаемый аппаратный рендерер."),
    NativePoolSlots => ("GRAPHON_NATIVE_POOL_SLOTS", Device, Restart, integer(4, u32::MAX), Value::Integer(24), "Бюджет слотов нативных текстур", "Запрошенная ёмкость пулов; ограничения адаптера могут снизить эффективное количество привязок."),
    ValidateIndirect => ("WGPU_VALIDATION_INDIRECT_CALL", Device, Restart, Kind::Switch(SwitchSyntax::NonZero), Value::Bool(false), "Проверка indirect-команд wgpu", "Добавляет диагностическую GPU-проверку и staging на этапе finish. Может снизить FPS и доступные лимиты буферов."),
    UploadBelt => ("GRAPHON_UPLOAD_BELT", Device, Restart, choices(&["1", "large", "0"]), text("1"), "Промежуточные upload-буферы", "1 — все записи; large — только крупные; 0 — прежний Queue::write_buffer."),
    RtCache => ("GRAPHON_RT_CACHE", Ray, Restart, SWITCH, Value::Bool(true), "Кэш компиляции RT", "Использует поддерживаемый GPU-кэш пайплайнов; хранится в стандартном системном каталоге кэша Graphon."),
    RtAsync => ("GRAPHON_RT_ASYNC", Ray, Restart, SWITCH, Value::Bool(true), "Фоновый прогрев RT-пайплайнов", "Во время работы подготавливает нужные варианты Software Triangles заранее на CPU."),
    RtPrewarm => ("GRAPHON_RT_PREWARM", Ray, Restart, choices(&["off", "proxy", "triangles", "all"]), text("off"), "Стартовый прогрев RT", "Какие варианты компилировать при запуске. Может увеличивать время старта и потребление памяти."),
    RtWidth => ("GRAPHON_RT_BVH_WIDTH", Ray, Restart, choices(&["2", "4", "8"]), text("2"), "Ширина дерева Software Triangles", "2 — штатное BVH; 4 и 8 — широкие деревья для совместимых путей."),
    RtSegmentMasks => ("GRAPHON_RT_SEGMENT_MASKS", Ray, Restart, SWITCH, Value::Bool(false), "Маски кандидатов RT-сегмента", "Экспериментальная специализация шейдеров Software Triangles."),
    RtTess => ("GRAPHON_RT_TESS", Ray, Restart, SWITCH, Value::Bool(false), "Тесселяция RT-геометрии", "Принудительно учитывает RT-тесселяцию там, где построение треугольников её поддерживает."),
    TerrainSdf => ("GRAPHON_TERRAIN_SDF", Ray, Hot, SWITCH, Value::Bool(false), "SDF рельефа для GI (экспериментально)", "Точные попадания по рельефу вместо OBB. Может увеличить время GPU и вызвать паузу при первом включении. До успешной загрузки или при ошибке используются исходные прокси."),
    SsrtgiHybrid => ("GRAPHON_SSRTGI_HYBRID", Ray, Hot, SWITCH, Value::Bool(false), "SSRTGI: Hybrid Trace для промахов", "Для RGB и YCoCg: экранные попадания не меняются, промахи трассируются по реальному рельефу и остальным прокси. До готовности работает прежний режим. При включённом Ambient Cube тот же Hybrid обновляет пробы и проверяет их видимость; до готовности проб остаётся SSRTGI. Старый World Cascade при Hybrid не используется. GPU SDF Clipmap отдельно включает ускорение; без него используется точная геометрия."),
    SdfClipmap => ("GRAPHON_SDF_CLIPMAP", Ray, Hot, SWITCH, Value::Bool(false), "GPU SDF Clipmap рельефа", "Обновляет три GPU-каскада расстояний в мировых координатах. Используется для SSRTGI только с Hybrid Trace. Без резидентных страниц применяется точное пересечение; отражения и обычный Proxy BVH не меняются. Плотные поля занимают 12 МиБ, источник и таблицы учитываются отдельно."),
    SdfSparseBricks => ("GRAPHON_SDF_SPARSE_BRICKS", Ray, Hot, SWITCH, Value::Bool(false), "GPU SDF Clipmap: sparse bricks", "Экспериментальный narrow-band атлас вместо плотных полей. Консервативные границы ускоряют пропуск пустых областей; при отсутствии достоверных данных используется точный обход. Требует GPU SDF Clipmap."),
    SsrtgiMissQueue => ("GRAPHON_SSRTGI_MISS_QUEUE", Ray, Hot, SWITCH, Value::Bool(false), "SSRTGI: GPU-очередь промахов", "Экспериментальная компактификация экранных промахов и DispatchIndirect для Hybrid RGB/YCoCg. Если не хватает памяти или возможностей устройства, используется обычная трассировка промахов."),
    GpuBvh => ("GRAPHON_GPU_BVH", Ray, Restart, SWITCH, Value::Bool(false), "Построение BVH на GPU", "Запрашивает GPU-построение дерева Software Triangles, если возможно."),
    GpuHlbvh => ("GRAPHON_GPU_HLBVH", Ray, Restart, SWITCH, Value::Bool(false), "Построитель HLBVH", "Вариант построения GPU BVH. Не действует без соответствующего GPU-пути."),
    SharedDeform => ("GRAPHON_SHARED_DEFORM", Ray, Restart, SWITCH, Value::Bool(false), "Общие буферы деформации", "Экспериментальный общий путь растеризации и RT для динамической геометрии."),
    DeformRebuild => ("GRAPHON_DEFORM_REBUILD_FRAME", Ray, Restart, SWITCH, Value::Bool(false), "Перестроение деформируемого RT", "Принудительное обновление применимых динамических данных треугольников."),
    RtWavefront => ("GRAPHON_RT_WAVEFRONT", Ray, Restart, SWITCH, Value::Bool(false), "Wavefront-трассировщик", "Выбирает экспериментальный раздельный RT-путь для поддерживаемых режимов."),
    RtRaySort => ("GRAPHON_RT_RAY_SORT", Ray, Restart, SWITCH, Value::Bool(true), "Сортировка лучей Wavefront", "Используется только при активном Wavefront."),
    ProxyNearFirst => ("GRAPHON_PROXY_BVH_NEAR_FIRST", Ray, Restart, SWITCH, Value::Bool(false), "Proxy: ближние узлы первыми", "Экспериментальный обход по оси разбиения. Несовместим с threaded-обходом."),
    ProxySah => ("GRAPHON_PROXY_BVH_SAH", Ray, Restart, SWITCH, Value::Bool(false), "Proxy: разбиение 16-bin SAH", "Альтернатива median. Время подготовки CPU и качество дерева могут меняться."),
    ProxyThreaded => ("GRAPHON_PROXY_BVH_THREADED", Ray, Restart, SWITCH, Value::Bool(false), "Proxy: обход с escape links", "Экспериментальный стеклесс-обход слева направо. По умолчанию выключен; несовместим с near-first."),
    ProxyVectorBox => ("GRAPHON_PROXY_BVH_VECTOR_BOX", Ray, Restart, SWITCH, Value::Bool(false), "Proxy: векторное пересечение AABB", "Меняет пересечение ограничивающих боксов; не меняет формат Proxy BVH."),
    ProxySegmentMasks => ("GRAPHON_PROXY_SEGMENT_MASKS", Ray, Restart, SWITCH, Value::Bool(false), "Proxy: маски кандидатов для сегмента луча", "Для SSRTGI RGB/YCoCg и Ambient Cube включите Proxy Fallback и SSRTGI: Hybrid Trace для промахов. Маска исключает доказанно недостижимые прокси конечного луча. При SAH, прежнем Proxy или ненадёжной маске сохраняется точный обход. SSR и Software Triangles не меняются."),
    ProxySegmentGroup => ("GRAPHON_PROXY_SEGMENT_GROUP", Ray, Restart, choices(&["4", "16", "32"]), text("4"), "Proxy: размер группы маски", "Число прокси на маску кандидатов: 4 (прежний режим), 16 или 32. Действует только при включённых масках Proxy. Размер группы сам по себе не включает маски и не меняет Software Triangles."),
    TriangleGi => ("GRAPHON_TRIANGLE_GI", Ray, Existing, SWITCH, Value::Auto, "Бэкенд GI-трассировки", "Панель GraphonEngine → Сглаживание и денойз → Бэкенд лучей. Env: 0 — Proxy, 1 — Software Triangles."),
    DirectionalSh => ("GRAPHON_GI_DIRECTIONAL_SH", Light, Existing, SWITCH, Value::Bool(false), "Направленное SH-освещение", "Панель GraphonEngine → Global Illumination → SSRTGI SH L1. Env 1 принудительно запрашивает SH на совместимом пути."),
    RenderScale => ("GRAPHON_SCALE", Light, Existing, float(0.25, 2.0), Value::Float(1.0), "Масштаб рендера", "Панель GraphonEngine → Сглаживание и денойз → Масштаб рендера. Env задаёт стартовый seed рендера; масштаб кадров берётся из живой настройки."),
    NormalsMode => ("GRAPHON_NORMALS_MODE", Light, Existing, choices(&["rgba8_oct", "rg16_oct", "rgb10a2_xyz"]), text("rg16_oct"), "Формат нормалей G-Buffer", "Панель GraphonEngine → Сглаживание и денойз → формат нормалей. Env переопределяет рендер в этой сессии."),
    ContactAsync => ("GRAPHON_CONTACT_ASYNC", Light, Restart, SWITCH, Value::Bool(false), "Контактные тени на compute-очереди", "Требует выделенной Vulkan Compute и подходящего набора стадий; иначе работает на graphics."),
    DitherAsync => ("GRAPHON_DITHER_ASYNC", Light, Restart, SWITCH, Value::Bool(false), "Дизеринг на compute-очереди", "Требует выделенной Vulkan Compute."),
    DitherDense => ("GRAPHON_DITHER_DENSE_REFERENCE", Light, Restart, SWITCH, Value::Bool(false), "Плотный эталон дизеринга", "Принудительный плотный путь для сравнения со sparse; может стоить дороже."),
    DitherSparse => ("GRAPHON_DITHER_NATIVE_SPARSE", Light, Restart, SWITCH, Value::Bool(false), "Нативный sparse-дизеринг", "Запрос экспериментального native sparse-пути при поддержке GPU."),
    Sss => ("GRAPHON_SSS", Light, Restart, SWITCH, Value::Bool(true), "Подповерхностное рассеяние (SSS)", "Разрешает стадии SSS для подходящих материалов."),
    SsrRayDistance => ("GRAPHON_SSR_RAY_DISTANCE", Light, Hot, float(0.0, 10000.0), Value::Float(0.0), "Дальность луча SSR, м", "Верхняя граница пути от отражающей поверхности, в метрах. Ограничивает экранный поиск и поиск по BVH. Если попадания нет, используются пробы или окружение. 0 сохраняет прежнюю дальность. На зеркальную камеру Planar Reflection не влияет."),
    SsrHiz => ("GRAPHON_SSR_HIZ", Light, Restart, SWITCH, Value::Bool(true), "Иерархический Z для SSR", "Выбирает Hi-Z при маршировании отражённого луча. Отключение меняет shader-вариант."),
    SsrVndf => ("GRAPHON_SSR_VNDF", Light, Restart, SWITCH, Value::Bool(true), "Выборка VNDF для SSR", "Использовать распределение видимых микрограней для отражений."),
    SsrIndirect => ("GRAPHON_SSR_INDIRECT", Light, Restart, SWITCH, Value::Bool(true), "GPU DispatchIndirect для SSR", "Запускать BVH fallback по числу GPU-промахов. Отключите для сравнения с прямым dispatch."),
    ForwardFillReuse => ("GRAPHON_FORWARD_FILL_REUSE", Light, Restart, SWITCH, Value::Bool(false), "Forward: однократная обработка Unlit/Custom", "Записывать цвет совместимых непрозрачных графов прямо при заполнении G-buffer. PBR, позднее освещение и неоднозначное покрытие сохраняют обычный Forward Lit."),
    OitDeferHdrMips => ("GRAPHON_OIT_DEFER_HDR_MIPS", Light, Restart, SWITCH, Value::Bool(true), "OIT: пропуск неиспользуемых HDR mip-уровней", "При экранно-независимой прозрачности оставляет уровень 0. Выключите для A/B со старым построением двух пирамид."),
    PlanarCaptureBudget => ("GRAPHON_PLANAR_CAPTURE_BUDGET", Light, Hot, integer(1, 4), Value::Integer(4), "Planar Reflection: бюджет захватов", "Максимальное число обновляемых плоскостей за кадр (1–4). Валидные сохранённые захваты остаются доступны. Применяется без перезапуска."),
    PlanarDirtyReuse => ("GRAPHON_PLANAR_DIRTY_REUSE", Light, Hot, SWITCH, Value::Bool(true), "Planar Reflection: dirty-обновления", "Повторно использовать неизменившиеся захваты только при доказанной валидности зависимостей. Выключите для A/B с покадровым захватом."),
    PlanarGpuCull => ("GRAPHON_PLANAR_GPU_CULL", Light, Hot, SWITCH, Value::Bool(true), "Planar Reflection: GPU culling", "Независимый GPU frustum culling зеркальной камеры. Выключите для A/B с полным набором геометрии."),
    ForwardExactDepth => ("GRAPHON_FORWARD_EXACT_DEPTH", Light, Restart, SWITCH, Value::Bool(false), "Forward Lit: точная глубина Fill", "Экспериментальная оптимизация для совместимых Surface-графов. По умолчанию сохраняется LessEqual: ускорение GPU-прохода не гарантирует ровное время кадра."),
    SsrSpatial => ("GRAPHON_SSR_SPATIAL", Light, Restart, SWITCH, Value::Bool(true), "Пространственная обработка SSR", "Разрешает пространственный фильтр отражений."),
    Rtao => ("GRAPHON_RTAO", Light, Restart, SWITCH, Value::Bool(false), "RT ambient occlusion", "Включает трассируемый AO для совместимого RT-пути."),
    GiAdaptive => ("GRAPHON_GI_ADAPTIVE", Light, Restart, SWITCH, Value::Bool(false), "Адаптивный бюджет GI-лучей", "Экспериментальный перерасчёт бюджета на поддерживаемом непрямом освещении."),
    TransportReuse => ("GRAPHON_TRANSPORT_REUSE", Light, Restart, SWITCH, Value::Bool(false), "Переиспользование световых путей", "Включает экспериментальный transport cache для совместимых путей."),
    VolumeReuse => ("GRAPHON_VOLUME_TRANSPORT_REUSE", Light, Restart, SWITCH, Value::Bool(false), "Переиспользование объёмного света", "Включает объёмное переиспользование при достаточных лимитах MRT."),
    FoliageGpuStorage => ("GRAPHON_FOLIAGE_GPU_STORAGE", Scene, Restart, SWITCH, Value::Bool(true), "Хранение растительности на GPU", "Разрешает постоянные GPU-таблицы растительности."),
    FoliageGpuCull => ("GRAPHON_FOLIAGE_GPU_CULL", Scene, Restart, SWITCH, Value::Bool(true), "GPU culling растительности", "Разрешает GPU-отбор при поддержке устройства; иначе действуют штатные пути."),
    FoliageSnapshot => ("GRAPHON_FOLIAGE_SNAPSHOT_CACHE", Scene, Restart, SWITCH, Value::Bool(true), "Кэш снапшотов растительности", "Переиспользует неизменившиеся данные растительности; не отключает обновление видимости от камеры."),
    ScatterCull => ("GRAPHON_SCATTER_CULL", Scene, Restart, SWITCH, Value::Bool(true), "Отсечение Scatter по камере", "Разрешает camera culling для поддерживаемого Scatter."),
    ScatterCluster => ("GRAPHON_SCATTER_CLUSTER", Scene, Restart, SWITCH, Value::Bool(true), "Кластерное отсечение Scatter", "Использует иерархию вместо проверки каждой точки в CPU-fallback."),
    ScatterTileCull => ("GRAPHON_SCATTER_TILE_CULL", Scene, Restart, SWITCH, Value::Bool(true), "Плиточное отсечение Scatter", "Разрешает GPU-отсечение совместимых процедурных плиток."),
    FoliageLeafM => ("GRAPHON_FOLIAGE_LEAF_M", Scene, Restart, integer(1, 128), Value::Integer(4), "Размер ячейки растительности, м", "Размер листа пространственной иерархии."),
    FoliageParentM => ("GRAPHON_FOLIAGE_PARENT_M", Scene, Restart, integer(1, 1024), Value::Integer(16), "Размер родительской ячейки, м", "Не меньше листа, округляется вверх до целых листьев."),
    FoliageRegionM => ("GRAPHON_FOLIAGE_REGION_M", Scene, Restart, integer(1, 8192), Value::Integer(128), "Размер региона растительности, м", "Не меньше эффективного размера родительской ячейки."),
    FoliageLeafBudget => ("GRAPHON_FOLIAGE_LEAF_BUDGET", Scene, Restart, integer(64, 256), Value::Integer(128), "Лимит точек в листе", "Максимальное число точек растительности в одном листе."),
    FoliageDensity => ("GRAPHON_FOLIAGE_DENSITY_LOD", Scene, Restart, SWITCH, Value::Bool(true), "Плотность растительности по LOD", "Разрешает снижать плотность мелких в экранных пикселях кластеров."),
    FoliageDensityStart => ("GRAPHON_FOLIAGE_DENSITY_START_PX", Scene, Restart, float(0.5, 64.0), Value::Float(4.0), "Начало снижения плотности, пикс.", "Экранный радиус, ниже которого плотность начинает снижаться."),
    FoliageDensityMin => ("GRAPHON_FOLIAGE_DENSITY_MIN", Scene, Restart, float(0.125, 1.0), Value::Float(0.25), "Минимальная доля растительности", "Минимальное сохраняемое отношение плотности при LOD."),
    FoliageDensitySlew => ("GRAPHON_FOLIAGE_DENSITY_SLEW", Scene, Restart, float(0.005, 0.5), Value::Float(0.08), "Скорость смены плотности", "Ограничение изменения доли за один кадр."),
    FoliageShadowCull => ("GRAPHON_FOLIAGE_SHADOW_CULL", Scene, Restart, choices(&["auto", "0", "1"]), text("auto"), "Иерархия теней растительности", "Auto — от заданного порога, 0 — выключено, 1 — принудительно при достаточных GPU-лимитах."),
    FoliageShadowMin => ("GRAPHON_FOLIAGE_SHADOW_MIN_INSTANCES", Scene, Restart, integer(1, u32::MAX), Value::Integer(32_768), "Порог теней растительности", "Минимум инстансов для авто-включения иерархии."),
    FoliageShadowFused => ("GRAPHON_FOLIAGE_SHADOW_FUSED", Scene, Restart, SWITCH, Value::Bool(true), "Объединённый проход теней", "Разрешает fused-классификацию теней растительности при достаточном числе GPU workgroups."),
    GrassPointShadowLod => ("GRAPHON_GRASS_POINT_SHADOW_LOD", Scene, Restart, integer(0, u32::MAX), Value::Integer(2), "LOD травы для точечных теней", "Используется для граней точечного света и ограничивается существующими LOD меша."),
    InstanceDirtyUpload => ("GRAPHON_INSTANCE_DIRTY_UPLOAD", Scene, Restart, SWITCH, Value::Bool(true), "Частичная загрузка инстансов", "Загружает изменённые диапазоны данных, а не весь буфер. Не является кэшем изменений камеры."),
    GraphDirtyUpload => ("GRAPHON_GRAPH_DIRTY_UPLOAD", Scene, Restart, SWITCH, Value::Bool(true), "Частичная загрузка Shader Graph", "Разрешает загрузку только изменённых страниц и диапазонов."),
    AnimLod => ("GRAPHON_ANIM_LOD", Scene, Restart, SWITCH, Value::Bool(true), "LOD вычисления анимаций", "Разрешает снижать частоту расчёта удалённых аниматоров."),
    AnimLodNear => ("GRAPHON_ANIM_LOD_NEAR", Scene, Restart, float(1.0, 1.8e19), Value::Float(20.0), "Ближний LOD анимации, м", "До этой дистанции анимация обновляется с полной частотой."),
    AnimLodMid => ("GRAPHON_ANIM_LOD_MID", Scene, Restart, float(1.0, 1.8e19), Value::Float(50.0), "Средний LOD анимации, м", "Эффективно не меньше дистанции ближнего LOD."),
    Icons => ("GRAPHON_ICONS", Scene, Existing, SWITCH, Value::Bool(true), "Значки сущностей", "Настройки → Вьюпорт → Значки сущностей. Env влияет только на начало сессии."),
    GeskResample => ("GRAPHON_GESK_RESAMPLE", Tools, NextUse, float(f32::MIN_POSITIVE, 480.0), Value::Auto, "Частота пересэмплирования клипов, Гц", "Следующая запись .gesk/.gean, исходные ключи не меняются. Авто: не пересэмплировать."),
    GeskTolerance => ("GRAPHON_GESK_KEY_TOLERANCE", Tools, NextUse, float(0.0, f32::MAX), Value::Auto, "Допуск сокращения ключей клипов", "Следующая запись .gesk/.gean. Авто: не выполнять сокращение."),
    BuildDebug => ("GRAPHON_BUILD_DEBUG", Tools, NextUse, SWITCH, Value::Bool(false), "Отладочная сборка игры", "Следующая сборка, которую вы запустите в редакторе, использует профиль Debug вместо Release."),
    CullProfileDetail => ("GRAPHON_CULL_PROFILE_DETAIL", Diagnostics, Hot, SWITCH, Value::Bool(false), "Подробный CPU-профиль culling", "Со следующего кадра добавляет замеры участков cull_data; замеры создают небольшую дополнительную нагрузку."),
    InputTrace => ("GRAPHON_INPUT_TRACE", Diagnostics, Hot, SWITCH, Value::Bool(false), "Локальная трассировка ввода", "Пишет подробные события игр и редактора в локальную консоль. Отключите после диагностики."),
    RawDump => ("GRAPHON_DUMP_RAW", Diagnostics, Hot, SWITCH, Value::Bool(false), "Дамп сырых данных кадра", "Перезаписывает artifacts/raw_frame.bin и artifacts/raw_lights.bin во время рендера. Используйте кратковременно: это запись на диск."),
    SgDump => ("GRAPHON_SG_DUMP_VARIANT", Diagnostics, Restart, SWITCH, Value::Bool(false), "Дамп вариантов Shader Graph", "При компиляции пишет WGSL в artifacts/sg_variant_*.wgsl. Не отправляет файлы вовне."),
    SgNormal => ("GRAPHON_SG_DEBUG_NORMAL", Diagnostics, Restart, SWITCH, Value::Bool(false), "Shader Graph: нормали в альбедо", "Отладочный вывод нормалей вместо альбедо; меняет G-Buffer, не материалы на диске."),
    SgMarker => ("GRAPHON_SG_DEBUG_MARKER", Diagnostics, Restart, SWITCH, Value::Bool(false), "Shader Graph: маркер G-Buffer", "Записывает контрольное значение в G-Buffer. При одновременных режимах уступает отладке нормалей."),
    SgGeomN => ("GRAPHON_SG_DEBUG_GEOMN", Diagnostics, Restart, SWITCH, Value::Bool(false), "Shader Graph: геометрические нормали", "Отладочный вывод геометрических нормалей. Уступает маркеру и выводу в альбедо."),
    SgNoOct => ("GRAPHON_SG_DEBUG_NOOCT", Diagnostics, Restart, SWITCH, Value::Bool(false), "Shader Graph: нормали без oct", "Отладочная запись нормалей без oct-кодирования. Самый низкий приоритет из четырёх вариантов."),
    SgSkip => ("GRAPHON_SG_SKIP", Diagnostics, Restart, Kind::Text(TextSyntax::StageList), text(""), "Пропустить стадии рендера", "Имена стадий через запятую, например dof,bloom_down. Может нарушать изображение; только для диагностики, не для обычной работы."),
    TransportDiagnostics => ("GRAPHON_TRANSPORT_DIAGNOSTICS", Diagnostics, Restart, SWITCH, Value::Bool(false), "Диагностика путей освещения", "Добавляет ресурсы и счётчики диагностического readback."),
    PathAudit => ("GRAPHON_PATH_AUDIT", Diagnostics, Restart, choices(&["off", "work", "rays", "proxy"]), text("off"), "Страница аудита Path Trace", "Требует диагностику путей освещения для экспорта счётчиков. При активной странице staged WebRay может отказаться от запуска."),
    SsrtgiAudit => ("GRAPHON_SSRTGI_AUDIT", Diagnostics, Restart, choices(&["off", "paths", "closest", "shadow", "cascade", "cascade-coverage", "cascade-verify", "ambient-cube", "hybrid-routes", "hybrid-results", "hybrid-work", "ambient-hybrid-routes"]), text("off"), "Аудит RGB SSRTGI", "Специализированные счётчики путей, ближайших попаданий или теней для RGB-трассировки."),
    WebrayProfile => ("GRAPHON_WEBRAY_PROFILE", Diagnostics, Restart, SWITCH, Value::Bool(false), "Раздельный профиль WebRay", "Запрашивает отдельные проходы замера. Несовместимые настройки оставляют fused-путь."),
    WebrayProxyBreakdown => ("GRAPHON_WEBRAY_PROXY_BREAKDOWN", Diagnostics, Restart, SWITCH, Value::Bool(false), "Разделить Proxy traversal и resolve", "В раздельном WebRay отдельно измеряет поиск геометрии и обработку попадания; включает цену промежуточного буфера."),
    RtWavefrontValidate => ("GRAPHON_RT_WAVEFRONT_VALIDATE", Diagnostics, Restart, SWITCH, Value::Bool(false), "Проверка Wavefront", "Включает дополнительные контрольные данные и проверку экспериментального RT-пути."),
    JoltTrace => ("JOLT_TRACE", Diagnostics, Restart, Kind::Switch(SwitchSyntax::Present), Value::Bool(false), "Локальная трассировка связей Jolt", "Печатает подробности ограничений физики в stderr/консоль. На больших сценах может существенно снизить скорость."),
}

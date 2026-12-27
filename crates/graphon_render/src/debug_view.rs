//! Debug view modes — режимы отладочного вывода (урок Flax: самый дешёвый
//! инструмент отладки рендера, поэтому встроены с первого дня).
//!
//! Режимы СГРУППИРОВАНЫ по стадиям конвейера (`DebugCategory`): `Tab` листает
//! внутри активной группы, `Shift+Tab` — назад, `B` — следующая группа,
//! `H` печатает полную таблицу в лог. Номер режима (`mode()`) — это индекс в
//! `frame.params.y`, который разбирает композит `composite.wgsl`; он живёт
//! ЗДЕСЬ, рядом с вариантами enum, чтобы таблица «вариант → номер» не могла
//! разойтись с вариантами (раньше она лежала в `stage.rs`).
//!
//! Нумерация — append-only контракт с ветками композита: Кадр 0–5, Геометрия
//! 6–8, Тени 9–10, GI 11–16, Трассировка 17–18; этап 34 добавил Геометрию
//! 20–22 и Кадр 23–24, этап 34b — Производительность 25–26, этап 34c — Материал 27–30, этапы
//! 34d–34e — Wireframe 31 и overdraw 32–33, этап 34f — Пространства 34–38
//! (позиции в Camera World/Object/View/Absolute World + тангент-базис).
//! Override-режимы (gbuffer-пасс пишет атрибут в MRT0, свет-стадии скипнуты):
//! 27–30, тангент-базис 38 и все позиционные 22/34–38 — позиция берётся из
//! интерполированного вариинга, глубинная реконструкция давала швы, ползущие
//! при движении камеры. Группы задают порядок обхода Tab/B и с номерами
//! могут не совпадать. Дубли `GBuffer0`/`GBuffer1` (дословно повторяли
//! `Unlit`/`Normals`) удалены; `GBuffer2` переименован в `MetalF0`.
//! План отражений добавил группу Отражения 48–51: SSR-карта, маска
//! промахов SSR, планарное зеркало воды и проба стекла (gi_applied).

/// Группа debug-режимов: одна стадия/семейство конвейера.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DebugCategory {
    /// Итоговый кадр и его основные буферы (LightBuffer, AO, velocity, маска).
    Frame,
    /// Геометрия: глубина, нормали, металличность.
    Geometry,
    /// Тени: накопленное поле и каскадные полосы.
    Shadows,
    /// SSRTGI Tiny Glade: иррадианс и расширенные визуализации лучей.
    Gi,
    /// Трассировка webray: непрямое освещение и полный path tracer.
    Tracing,
    /// Отражения (план отражений Э1–Э5): SSR, маска промахов, планарное
    /// зеркало воды и проба стекла (gi_applied).
    Reflections,
    /// Пост-стек (Beautify): bloom и будущие буферы эффектов.
    Post,
    /// Производительность (этап 34b): пирамида глубины, счёт источников.
    Perf,
    /// Материал (этап 34c, аналог Material Override Unity): атрибуты
    /// поверхности вместо освещения.
    Material,
    /// Пространства (этап 34f, аналог Transform Space UNIGINE): позиция
    /// в разных системах координат + тангент-базис.
    Spaces,
    /// Сегментация (42c): объекты/классы/материалы по id инстанса —
    /// различимость дро-путей, секций и материалов одним взглядом.
    Segmentation,
    Transparency,
}

impl DebugCategory {
    /// Порядок обхода клавишей `B`.
    pub const ALL: [DebugCategory; 12] = [
        DebugCategory::Frame,
        DebugCategory::Geometry,
        DebugCategory::Shadows,
        DebugCategory::Gi,
        DebugCategory::Tracing,
        DebugCategory::Reflections,
        DebugCategory::Post,
        DebugCategory::Perf,
        DebugCategory::Material,
        DebugCategory::Spaces,
        DebugCategory::Segmentation,
        DebugCategory::Transparency,
    ];

    /// Короткое русское имя для заголовка окна.
    pub fn name_ru(self) -> &'static str {
        match self {
            DebugCategory::Frame => "Кадр",
            DebugCategory::Geometry => "Геометрия",
            DebugCategory::Shadows => "Тени",
            DebugCategory::Gi => "GI",
            DebugCategory::Tracing => "Трассировка",
            DebugCategory::Reflections => "Отражения",
            DebugCategory::Post => "Пост",
            DebugCategory::Perf => "Производительность",
            DebugCategory::Material => "Материал",
            DebugCategory::Spaces => "Пространства",
            DebugCategory::Segmentation => "Сегментация",
            DebugCategory::Transparency => "Прозрачность",
        }
    }

    /// Английский ключ для лога/env-имён.
    pub fn as_key(self) -> &'static str {
        match self {
            DebugCategory::Frame => "frame",
            DebugCategory::Geometry => "geometry",
            DebugCategory::Shadows => "shadows",
            DebugCategory::Gi => "gi",
            DebugCategory::Tracing => "tracing",
            DebugCategory::Reflections => "reflections",
            DebugCategory::Post => "post",
            DebugCategory::Perf => "perf",
            DebugCategory::Material => "material",
            DebugCategory::Spaces => "spaces",
            DebugCategory::Segmentation => "segmentation",
            DebugCategory::Transparency => "transparency",
        }
    }

    /// Режимы группы в порядке обхода (порядок совпадает с `ALL`).
    pub fn members(self) -> &'static [DebugView] {
        match self {
            DebugCategory::Frame => &[
                DebugView::Final,
                DebugView::Unlit,
                DebugView::CloudTransmission,
                DebugView::CloudDepth,
                DebugView::CloudShadow,
                DebugView::CloudHistory,
                DebugView::LightBuffer,
                DebugView::Ssao,
                DebugView::Sao,
                DebugView::Velocity,
                DebugView::MaterialMask,
                DebugView::PixelValidation,
                DebugView::FalseColor,
            ],
            DebugCategory::Geometry => &[
                DebugView::Depth,
                DebugView::Normals,
                DebugView::MetalF0,
                DebugView::Roughness,
                DebugView::SpecularF0,
                DebugView::WorldPos,
            ],
            DebugCategory::Shadows => &[
                DebugView::ShadowVis,
                DebugView::ShadowCascades,
                DebugView::ShadowAtlas,
                DebugView::ContactSun,
                DebugView::ContactLocal,
                DebugView::VgsfRaw,
                DebugView::VgsfVariance,
                DebugView::VgsfHistory,
                DebugView::VgsfConfidence,
                DebugView::VgsfDisocclusion,
                DebugView::VgsfPenumbra,
                DebugView::VgsfActiveTiles,
                DebugView::VgsfIterations,
                DebugView::VgsfHitDistance,
            ],
            DebugCategory::Gi => &[
                DebugView::Gi,
                DebugView::GiHits,
                DebugView::GiRays,
                DebugView::GiScene,
                DebugView::GiIndirect,
                DebugView::GiRaw,
                DebugView::GiProxy,
                DebugView::RtTlasHeat,
                DebugView::RtBlasHeat,
                DebugView::RtTriangleHeat,
                DebugView::RtTlasBounds,
                DebugView::RtBlasBounds,
                DebugView::GiShL0,
                DebugView::GiShX,
                DebugView::GiShY,
                DebugView::GiShZ,
                DebugView::GiShDirection,
                DebugView::GiShDirectionality,
                DebugView::GiShConfidence,
                DebugView::GiShHistory,
                DebugView::GiShDisocclusion,
                DebugView::GiShApvBlend,
            ],
            DebugCategory::Tracing => &[DebugView::Indirect, DebugView::PathTrace],
            DebugCategory::Reflections => &[
                DebugView::Ssr,
                DebugView::SsrMiss,
                DebugView::PlanarReflection,
                DebugView::GlassProbe,
            ],
            DebugCategory::Post => &[DebugView::Bloom],
            DebugCategory::Perf => &[
                DebugView::DepthPyramid,
                DebugView::LightComplexity,
                DebugView::Wireframe,
                DebugView::OverdrawOpaque,
                DebugView::OverdrawTransparent,
            ],
            DebugCategory::Material => &[
                DebugView::NormalWorld,
                DebugView::NormalTangent,
                DebugView::Texcoord0,
                DebugView::Emission,
            ],
            DebugCategory::Spaces => &[
                DebugView::PosCameraWorld,
                DebugView::PosObject,
                DebugView::PosView,
                DebugView::PosAbsWorld,
                DebugView::TangentBasis,
            ],
            DebugCategory::Transparency => &[
                DebugView::TransparentCoverage,
                DebugView::TransparentDepthOrder,
                DebugView::RefractionSource,
                DebugView::TransparentResolved,
                DebugView::RefractionChange,
                DebugView::TransparencyPath,
            ],
            DebugCategory::Segmentation => &[
                DebugView::SegObjects,
                DebugView::SegClasses,
                DebugView::SegMaterials,
                DebugView::SegLods,
                DebugView::Tessellated,
                DebugView::TessStage2,
            ],
        }
    }

    /// Следующая группа по кругу.
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|c| *c == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// Режим отладочного просмотра кадра.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DebugView {
    // --- Кадр (mode 0–5) ---
    Final,
    Unlit,
    LightBuffer,
    Ssao,
    /// SAO (второй AO, порт GShade AO_SAO): карта rt.sao.
    Sao,
    Velocity,
    MaterialMask,
    /// Валидация пикселей: NaN/Inf — красный, отрицательные — зелёный,
    /// валидные — затемнённый кадр (этап 34).
    PixelValidation,
    /// False color: люминанс HDR → шкала jet (этап 34).
    FalseColor,
    // --- Геометрия (mode 6–8, 20–22) ---
    Depth,
    Normals,
    /// GBuffer2: металличность/f0 модели затенения.
    MetalF0,
    /// Шероховатость (GBuffer1.b) — этап 34.
    Roughness,
    /// F0 зеркальности: mix(0.04, albedo, metal) метал-воркфлоу — этап 34.
    SpecularF0,
    /// Мировые координаты поверхности (override: интерполированный вариинг,
    /// без швов глубинной реконструкции), fract для читаемости — этап 34.
    WorldPos,
    // --- Тени (mode 9–10) ---
    /// Накопленное теневое поле (выход shadow_taa): 0 = тень, 1 = свет.
    ShadowVis,
    /// Каскадные полосы (k→цвет) × затенённость — границы каскадов и тень разом.
    ShadowCascades,
    /// Атлас направленных теней (аналог Shadow Debug Mode «Visualize
    /// Directional Atlas» Unity): 2×2 тайла-каскада, яркость = глубина.
    ShadowAtlas,
    ContactSun,
    ContactLocal,
    VgsfRaw,
    VgsfVariance,
    VgsfHistory,
    VgsfConfidence,
    VgsfDisocclusion,
    VgsfPenumbra,
    VgsfActiveTiles,
    VgsfIterations,
    VgsfHitDistance,
    // --- GI: SSRTGI (mode 11–16, прокси — 43) ---
    /// Тонмап ¼-разрешения иррадианса SSRTGI.
    Gi,
    /// Класс попадания луча: зелёный = экран, синий = прокси, красный = небо.
    GiHits,
    /// Направления косинус-лучей как нормали (базис/шум).
    GiRays,
    /// Сырой радианс попадания (Рейнхард-превью) — светлячки и экранность.
    GiScene,
    /// Изолированный вклад GI на полном разрешении (после фильтра).
    GiIndirect,
    /// Вклад GI без 3×3-фильтра апсемпла (сравнение с GiIndirect).
    GiRaw,
    /// Прокси-сцена GI/PT камерными лучами: сферы и k-OBB инстансов
    /// (плоскость-земля — такой же OBB) — ровно те объёмы, что видит
    /// трассировка. Цвет — материал прокси, яркость дробится по id коробки.
    GiProxy,
    RtTlasHeat,
    RtBlasHeat,
    RtTriangleHeat,
    RtTlasBounds,
    RtBlasBounds,
    GiShL0,
    GiShX,
    GiShY,
    GiShZ,
    GiShDirection,
    GiShDirectionality,
    GiShConfidence,
    GiShHistory,
    GiShDisocclusion,
    GiShApvBlend,
    // --- Трассировка webray (mode 17–18) ---
    /// Изолированный вклад webray-непрямого освещения (MC-накопление).
    Indirect,
    /// Path-трассировщик (webray-style): прогрессивное накопление, тени и
    /// затенение из light transport. Сходимость при неподвижной камере.
    PathTrace,
    // --- Пост-стек (mode 19) ---
    /// Bloom-пирамида (выход up0) — GPU-дебаг порога/цепочки пост-стека.
    Bloom,
    // --- Производительность (mode 25–26, этап 34b) ---
    /// Пирамида глубины (мип 3): окклюдеры низкого разрешения.
    DepthPyramid,
    /// Число источников света с вкладом в пиксель (солнце + точечные), /8.
    LightComplexity,
    // --- Материал (mode 27–30, этап 34c) ---
    /// Мировые нормали (0.5n + 0.5).
    NormalWorld,
    /// Касательный базис из экранных производных world/uv (SG7b).
    NormalTangent,
    /// UV-развёртка: шахматка 8×8, R/G подсвечивают fract(uv).
    Texcoord0,
    /// Emission: альбедо × emissive-фактор материала.
    Emission,
    // --- Производительность, этапы 34d–34e ---
    /// Wireframe-каркас по edge-индексам мешей (LineList, скрытые линии
    /// отсечены глубиной).
    Wireframe,
    /// Overdraw непрозрачных: счёт растровых слоёв (jet-шкала, 32 = зашкал).
    OverdrawOpaque,
    /// Overdraw прозрачных: все слои forward-списков.
    OverdrawTransparent,
    // --- Пространства (mode 34–38, этап 34f) ---
    /// Позиция в мире относительно камеры: fract(world − camera_pos), override.
    PosCameraWorld,
    /// Локальная позиция вершины объекта (override, fract).
    PosObject,
    /// Позиция в видовом пространстве камеры: fract(view_pos), override.
    PosView,
    /// Абсолютная мировая позиция: fract(world_pos), override (дубль 22).
    PosAbsWorld,
    /// Тангент-базис целиком: канал = выравнивание оси по мировой
    /// диагонали (экранный котангент-базис SG7b, override).
    TangentBasis,
    // --- Сегментация (mode 39–41, 42c) ---
    /// Каждый инстанс — свой цвет (палитра по id): различимость дро-путей
    /// и секций (41c) одним взглядом.
    SegObjects,
    /// Класс инстанса: прозрачный/скин/шейдер-граф/без теней — по флагам
    /// записи Object.
    SegClasses,
    /// Материал: палитра по (слой текстуры, SG-флаг, шероховатость) —
    /// разные материалы различимы даже с равным альбедо.
    SegMaterials,
    /// Выбранный LOD-уровень инстанса (49c): зелёный → красный по уровню,
    /// пурпурный — принудительный (пин ссылки `#base_LODk` / оверрайд).
    SegLods,
    /// Тесселяция: инстансы с тесселированным материалом — бирюзовые,
    /// прочие — тёмно-серые (флаг записи Object.params5.y, override).
    Tessellated,
    /// Стадия 2 цепной тесселяции активна — зелёные, стадия 1 — бирюзовые,
    /// прочие — тёмно-серые (Object.params5.y/z, override).
    TessStage2,
    // --- Отражения (mode 48–51, план Э1–Э5) ---
    /// ИЗОЛИРОВАННЫЙ вклад SSR (reflect − light_raw, как view mode
    /// «Reflections» в UE) — без базового цвета сцены.
    Ssr,
    /// Маска промахов SSR (rt.ssr_miss): красный — промах (BVH-фолбэк/небо),
    /// зелёный — попадание в экран.
    SsrMiss,
    /// Планарное зеркало воды (planar_reflect_tex, 960×540): зеркальный кадр
    /// из-под плоскости воды. Пасс planar включён и в этом режиме.
    PlanarReflection,
    /// ИЗОЛИРОВАННЫЙ вклад GI (gi_applied − reflect, как «DiffuseIndirect»
    /// в UE) — проба, что сэмплит отражение стекла, без сцены.
    GlassProbe,
    TransparentCoverage,
    TransparentDepthOrder,
    RefractionSource,
    TransparentResolved,
    RefractionChange,
    TransparencyPath,
    CloudTransmission,
    CloudDepth,
    CloudShadow,
    CloudHistory,
}

impl DebugView {
    /// Все режимы в порядке обхода `Tab`/`B` (по группам, группы — по `DebugCategory::ALL`).
    pub const ALL: [DebugView; 88] = [
        // Кадр
        DebugView::Final,
        DebugView::Unlit,
        DebugView::CloudTransmission,
        DebugView::CloudDepth,
        DebugView::CloudShadow,
        DebugView::CloudHistory,
        DebugView::LightBuffer,
        DebugView::Ssao,
        DebugView::Sao,
        DebugView::Velocity,
        DebugView::MaterialMask,
        DebugView::PixelValidation,
        DebugView::FalseColor,
        // Геометрия
        DebugView::Depth,
        DebugView::Normals,
        DebugView::MetalF0,
        DebugView::Roughness,
        DebugView::SpecularF0,
        DebugView::WorldPos,
        // Тени
        DebugView::ShadowVis,
        DebugView::ShadowCascades,
        DebugView::ShadowAtlas,
        DebugView::ContactSun,
        DebugView::ContactLocal,
        DebugView::VgsfRaw,
        DebugView::VgsfVariance,
        DebugView::VgsfHistory,
        DebugView::VgsfConfidence,
        DebugView::VgsfDisocclusion,
        DebugView::VgsfPenumbra,
        DebugView::VgsfActiveTiles,
        DebugView::VgsfIterations,
        DebugView::VgsfHitDistance,
        // GI
        DebugView::Gi,
        DebugView::GiHits,
        DebugView::GiRays,
        DebugView::GiScene,
        DebugView::GiIndirect,
        DebugView::GiRaw,
        DebugView::GiProxy,
        DebugView::RtTlasHeat,
        DebugView::RtBlasHeat,
        DebugView::RtTriangleHeat,
        DebugView::RtTlasBounds,
        DebugView::RtBlasBounds,
        DebugView::GiShL0,
        DebugView::GiShX,
        DebugView::GiShY,
        DebugView::GiShZ,
        DebugView::GiShDirection,
        DebugView::GiShDirectionality,
        DebugView::GiShConfidence,
        DebugView::GiShHistory,
        DebugView::GiShDisocclusion,
        DebugView::GiShApvBlend,
        // Трассировка
        DebugView::Indirect,
        DebugView::PathTrace,
        // Отражения
        DebugView::Ssr,
        DebugView::SsrMiss,
        DebugView::PlanarReflection,
        DebugView::GlassProbe,
        // Пост-стек
        DebugView::Bloom,
        // Производительность
        DebugView::DepthPyramid,
        DebugView::LightComplexity,
        DebugView::Wireframe,
        DebugView::OverdrawOpaque,
        DebugView::OverdrawTransparent,
        // Материал
        DebugView::NormalWorld,
        DebugView::NormalTangent,
        DebugView::Texcoord0,
        DebugView::Emission,
        // Пространства
        DebugView::PosCameraWorld,
        DebugView::PosObject,
        DebugView::PosView,
        DebugView::PosAbsWorld,
        DebugView::TangentBasis,
        // Сегментация
        DebugView::SegObjects,
        DebugView::SegClasses,
        DebugView::SegMaterials,
        DebugView::SegLods,
        DebugView::Tessellated,
        DebugView::TessStage2,
        DebugView::TransparentCoverage,
        DebugView::TransparentDepthOrder,
        DebugView::RefractionSource,
        DebugView::TransparentResolved,
        DebugView::RefractionChange,
        DebugView::TransparencyPath,
    ];

    /// Группа режима.
    pub fn category(self) -> DebugCategory {
        match self {
            DebugView::TransparentCoverage
            | DebugView::TransparentDepthOrder
            | DebugView::RefractionSource
            | DebugView::TransparentResolved
            | DebugView::RefractionChange
            | DebugView::TransparencyPath => DebugCategory::Transparency,
            DebugView::Final
            | DebugView::Unlit
            | DebugView::CloudTransmission
            | DebugView::CloudDepth
            | DebugView::CloudShadow
            | DebugView::CloudHistory
            | DebugView::LightBuffer
            | DebugView::Ssao
            | DebugView::Sao
            | DebugView::Velocity
            | DebugView::MaterialMask
            | DebugView::PixelValidation
            | DebugView::FalseColor => DebugCategory::Frame,
            DebugView::Depth
            | DebugView::Normals
            | DebugView::MetalF0
            | DebugView::Roughness
            | DebugView::SpecularF0
            | DebugView::WorldPos => DebugCategory::Geometry,
            DebugView::ShadowVis
            | DebugView::ShadowCascades
            | DebugView::ShadowAtlas
            | DebugView::ContactSun
            | DebugView::ContactLocal
            | DebugView::VgsfRaw
            | DebugView::VgsfVariance
            | DebugView::VgsfHistory
            | DebugView::VgsfConfidence
            | DebugView::VgsfDisocclusion
            | DebugView::VgsfPenumbra
            | DebugView::VgsfActiveTiles
            | DebugView::VgsfIterations
            | DebugView::VgsfHitDistance => DebugCategory::Shadows,
            DebugView::Gi
            | DebugView::GiHits
            | DebugView::GiRays
            | DebugView::GiScene
            | DebugView::GiIndirect
            | DebugView::GiRaw
            | DebugView::GiProxy
            | DebugView::RtTlasHeat
            | DebugView::RtBlasHeat
            | DebugView::RtTriangleHeat
            | DebugView::RtTlasBounds
            | DebugView::RtBlasBounds
            | DebugView::GiShL0
            | DebugView::GiShX
            | DebugView::GiShY
            | DebugView::GiShZ
            | DebugView::GiShDirection
            | DebugView::GiShDirectionality
            | DebugView::GiShConfidence
            | DebugView::GiShHistory
            | DebugView::GiShDisocclusion
            | DebugView::GiShApvBlend => DebugCategory::Gi,
            DebugView::Indirect | DebugView::PathTrace => DebugCategory::Tracing,
            DebugView::Ssr
            | DebugView::SsrMiss
            | DebugView::PlanarReflection
            | DebugView::GlassProbe => DebugCategory::Reflections,
            DebugView::Bloom => DebugCategory::Post,
            DebugView::DepthPyramid | DebugView::LightComplexity => DebugCategory::Perf,
            DebugView::NormalWorld
            | DebugView::NormalTangent
            | DebugView::Texcoord0
            | DebugView::Emission => DebugCategory::Material,
            DebugView::Wireframe | DebugView::OverdrawOpaque | DebugView::OverdrawTransparent => {
                DebugCategory::Perf
            }
            DebugView::PosCameraWorld
            | DebugView::PosObject
            | DebugView::PosView
            | DebugView::PosAbsWorld
            | DebugView::TangentBasis => DebugCategory::Spaces,
            DebugView::SegObjects
            | DebugView::SegClasses
            | DebugView::SegMaterials
            | DebugView::SegLods
            | DebugView::Tessellated
            | DebugView::TessStage2 => DebugCategory::Segmentation,
        }
    }

    /// Индекс режима в `frame.params.y` — контракт с `composite.wgsl` и
    /// ветками GI/трассировки. Единственное место, где номер задан.
    pub fn is_directional_gi_debug(self) -> bool {
        matches!(self.mode(), 52..=61)
    }

    /// These diagnostics inspect a normally shaded scene, not a G-buffer override.
    pub(crate) fn scene_view(self) -> Self {
        if self.transparency_producers().is_some() {
            Self::Final
        } else {
            self
        }
    }

    pub fn transparency_help(self) -> Option<&'static str> {
        Some(match self {
            Self::TransparentCoverage => {
                "Накопленное покрытие всех прозрачных слоёв: белый = 1, чёрный = 0. Это не альфа отдельного материала."
            }
            Self::TransparentDepthOrder => {
                "Ближайшая поверхность из TransparentDepth: зелёная перед непрозрачной, красная за ней, жёлтая при совпадении. Чёрный: нет поверхности или выключен Transparent Depth."
            }
            Self::RefractionSource => {
                "Первый mip SceneColor перед первым прозрачным слоем; показ HDR с фиксированной компрессией x/(1+x) и sRGB."
            }
            Self::TransparentResolved => {
                "Результат Sorted/OIT после resolve и до TAA. Та же фиксированная компрессия, что у SceneColor."
            }
            Self::RefractionChange => {
                "Сумма абсолютных изменений линейного HDR по рефракционным слоям. Включает отражение и окраску, это не смещение UV и не карта попаданий."
            }
            Self::TransparencyPath => {
                "Фиолетовый: Hybrid K-Buffer; красный: весь кадр перешёл на Sorted из-за переполнения; оранжевый: Sorted, включая ограничения устройства/памяти; голубой: Weighted OIT. Яркость показывает покрытие."
            }
            _ => return None,
        })
    }

    pub(crate) fn transparency_producers(self) -> Option<&'static [&'static str]> {
        Some(match self {
            Self::TransparentDepthOrder => &["gbuffer", "glass_depth"],
            Self::RefractionSource => &["volumetric_fog", "forward_scene_color_pyramid"],
            Self::TransparentCoverage
            | Self::TransparentResolved
            | Self::RefractionChange
            | Self::TransparencyPath => &[
                "volumetric_fog",
                "forward_scene_color_pyramid",
                "forward_transparent",
                "forward_refraction",
                "forward_transparency_resolve",
            ],
            _ => return None,
        })
    }

    pub fn is_vgsf(self) -> bool {
        matches!(self.mode(), 69..=77)
    }

    pub fn mode(self) -> u32 {
        match self {
            DebugView::TransparentCoverage => 78,
            DebugView::TransparentDepthOrder => 79,
            DebugView::RefractionSource => 80,
            DebugView::TransparentResolved => 81,
            DebugView::RefractionChange => 82,
            DebugView::CloudTransmission => 84,
            DebugView::CloudDepth => 85,
            DebugView::CloudShadow => 86,
            DebugView::CloudHistory => 87,
            DebugView::TransparencyPath => 83,

            DebugView::Final => 0,
            DebugView::Unlit => 1,
            DebugView::LightBuffer => 2,
            DebugView::Ssao => 3,
            DebugView::Sao => 46,
            DebugView::ShadowAtlas => 47,
            DebugView::ContactSun => 67,
            DebugView::ContactLocal => 68,
            DebugView::VgsfRaw => 69,
            DebugView::VgsfVariance => 70,
            DebugView::VgsfHistory => 71,
            DebugView::VgsfConfidence => 72,
            DebugView::VgsfDisocclusion => 73,
            DebugView::VgsfPenumbra => 74,
            DebugView::VgsfActiveTiles => 75,
            DebugView::VgsfIterations => 76,
            DebugView::VgsfHitDistance => 77,
            DebugView::Velocity => 4,
            DebugView::MaterialMask => 5,
            DebugView::Depth => 6,
            DebugView::Normals => 7,
            DebugView::MetalF0 => 8,
            DebugView::ShadowVis => 9,
            DebugView::ShadowCascades => 10,
            DebugView::Gi => 11,
            DebugView::GiHits => 12,
            DebugView::GiRays => 13,
            DebugView::GiScene => 14,
            DebugView::GiIndirect => 15,
            DebugView::GiRaw => 16,
            DebugView::GiProxy => 43,
            DebugView::RtTlasHeat => 62,
            DebugView::RtBlasHeat => 63,
            DebugView::RtTriangleHeat => 64,
            DebugView::RtTlasBounds => 65,
            DebugView::RtBlasBounds => 66,
            DebugView::GiShL0 => 52,
            DebugView::GiShX => 53,
            DebugView::GiShY => 54,
            DebugView::GiShZ => 55,
            DebugView::GiShDirection => 56,
            DebugView::GiShDirectionality => 57,
            DebugView::GiShConfidence => 58,
            DebugView::GiShHistory => 59,
            DebugView::GiShDisocclusion => 60,
            DebugView::GiShApvBlend => 61,
            DebugView::Indirect => 17,
            DebugView::PathTrace => 18,
            DebugView::Bloom => 19,
            DebugView::Roughness => 20,
            DebugView::SpecularF0 => 21,
            DebugView::WorldPos => 22,
            DebugView::PixelValidation => 23,
            DebugView::FalseColor => 24,
            DebugView::DepthPyramid => 25,
            DebugView::LightComplexity => 26,
            DebugView::NormalWorld => 27,
            DebugView::NormalTangent => 28,
            DebugView::Texcoord0 => 29,
            DebugView::Emission => 30,
            DebugView::Wireframe => 31,
            DebugView::OverdrawOpaque => 32,
            DebugView::OverdrawTransparent => 33,
            DebugView::PosCameraWorld => 34,
            DebugView::PosObject => 35,
            DebugView::PosView => 36,
            DebugView::PosAbsWorld => 37,
            DebugView::TangentBasis => 38,
            DebugView::SegObjects => 39,
            DebugView::SegClasses => 40,
            DebugView::SegMaterials => 41,
            DebugView::SegLods => 42,
            DebugView::Tessellated => 44,
            DebugView::TessStage2 => 45,
            DebugView::Ssr => 48,
            DebugView::SsrMiss => 49,
            DebugView::PlanarReflection => 50,
            DebugView::GlassProbe => 51,
        }
    }

    /// Человекочитаемая метка для заголовка/таблицы.
    pub fn label(self) -> &'static str {
        match self {
            DebugView::TransparentCoverage => "Покрытие прозрачных слоёв",
            DebugView::TransparentDepthOrder => "Порядок глубины прозрачной поверхности",
            DebugView::RefractionSource => "SceneColor до прозрачных слоёв",
            DebugView::TransparentResolved => "HDR после разрешения прозрачности",
            DebugView::RefractionChange => "Изменение HDR рефракционными слоями",
            DebugView::CloudTransmission => "Пропускание облаков",
            DebugView::CloudDepth => "Глубина облаков (км, лог.)",
            DebugView::CloudShadow => "Облачная тень",
            DebugView::CloudHistory => "Вес истории облаков",
            DebugView::TransparencyPath => "Путь прозрачности кадра",

            DebugView::Final => "финальный кадр (ACES + виньетка)",
            DebugView::Unlit => "альбедо+AO без света",
            DebugView::LightBuffer => "LightBuffer (HDR, тонмап)",
            DebugView::Ssao => "SSAO",
            DebugView::Sao => "SAO (второй AO)",
            DebugView::Velocity => "velocity (|NDC-дельта|×8)",
            DebugView::MaterialMask => "Material Mask (биты)",
            DebugView::PixelValidation => "валидация: NaN/Inf красный, <0 зелёный",
            DebugView::FalseColor => "false color (люминанс → jet)",
            DebugView::Depth => "линейная глубина",
            DebugView::Normals => "нормали (view)",
            DebugView::MetalF0 => "metal/f0 модели затенения",
            DebugView::Roughness => "шероховатость (gbuffer1.b)",
            DebugView::SpecularF0 => "F0 = mix(0.04, albedo, metal)",
            DebugView::WorldPos => "мировые координаты (fract)",
            DebugView::DepthPyramid => "пирамида глубины (мип 3)",
            DebugView::LightComplexity => "источники с вкладом (jet, /8)",
            DebugView::NormalWorld => "мировые нормали (0.5n+0.5)",
            DebugView::NormalTangent => "касательный базис (производные)",
            DebugView::Texcoord0 => "UV-развёртка (шахматка 8×8)",
            DebugView::Emission => "emission (альбедо × фактор)",
            DebugView::Wireframe => "wireframe (рёбра мешей)",
            DebugView::OverdrawOpaque => "overdraw непрозрачных (jet)",
            DebugView::OverdrawTransparent => "overdraw прозрачных (jet)",
            DebugView::ShadowVis => "накопленное поле теней",
            DebugView::ShadowCascades => "каскадные полосы × тень",
            DebugView::ShadowAtlas => "атлас теней (2×2 каскада, глубина)",
            DebugView::ContactSun => "Контактные тени: солнце",
            DebugView::ContactLocal => "Контактные тени: локальные источники",
            DebugView::VgsfRaw => "VGSF: исходная видимость",
            DebugView::VgsfVariance => "VGSF: дисперсия",
            DebugView::VgsfHistory => "VGSF: длина истории",
            DebugView::VgsfConfidence => "VGSF: доверие истории",
            DebugView::VgsfDisocclusion => "VGSF: сброс истории",
            DebugView::VgsfPenumbra => "VGSF: радиус полутени",
            DebugView::VgsfActiveTiles => "VGSF: активные тайлы",
            DebugView::VgsfIterations => "VGSF: итерации фильтра",
            DebugView::VgsfHitDistance => "VGSF: расстояние до блокера",
            DebugView::Gi => "SSRTGI иррадианс (¼)",
            DebugView::GiHits => "GI: класс попадания луча",
            DebugView::GiRays => "GI: направления лучей",
            DebugView::GiScene => "GI: сырой радианс попадания",
            DebugView::GiIndirect => "GI: изолированный вклад (×2)",
            DebugView::GiRaw => "GI: вклад без 3×3-фильтра",
            DebugView::GiProxy => "RT: геометрия (Proxy / Triangles)",
            DebugView::RtTlasHeat => "RT: TLAS traversal heatmap",
            DebugView::RtBlasHeat => "RT: BLAS traversal heatmap",
            DebugView::RtTriangleHeat => "RT: triangle tests heatmap",
            DebugView::RtTlasBounds => "RT: TLAS node bounds",
            DebugView::RtBlasBounds => "RT: BLAS node bounds",
            DebugView::GiShL0 => "SH: L0",
            DebugView::GiShX => "SH: L1 X (signed)",
            DebugView::GiShY => "SH: L1 Y (signed)",
            DebugView::GiShZ => "SH: L1 Z (signed)",
            DebugView::GiShDirection => "SH: Dominant Direction",
            DebugView::GiShDirectionality => "SH: Directionality",
            DebugView::GiShConfidence => "SH: Confidence",
            DebugView::GiShHistory => "SH: History / 32",
            DebugView::GiShDisocclusion => "SH: Fresh / Reprojected",
            DebugView::GiShApvBlend => "SH: APV Blend",
            DebugView::Indirect => "webray-непрямое (MC-накопление)",
            DebugView::PathTrace => "path tracer (эталон)",
            DebugView::Ssr => "SSR — изолированный вклад (как UE Reflections)",
            DebugView::SsrMiss => "SSR промахи: красный = фолбэк/небо",
            DebugView::PlanarReflection => "планарное зеркало воды (доля кадра)",
            DebugView::GlassProbe => "GI вклад — проба стекла (gi_applied − reflect)",
            DebugView::Bloom => "bloom-пирамида (up0)",
            DebugView::PosCameraWorld => "позиция (Camera World, fract)",
            DebugView::PosObject => "позиция (Object, fract)",
            DebugView::PosView => "позиция (View, fract)",
            DebugView::PosAbsWorld => "позиция (Absolute World, fract)",
            DebugView::TangentBasis => "тангент-базис (TBN)",
            DebugView::SegObjects => "сегментация: объекты",
            DebugView::SegClasses => "сегментация: классы",
            DebugView::SegMaterials => "сегментация: материалы",
            DebugView::SegLods => "сегментация: LOD-уровни",
            DebugView::Tessellated => "сегментация: тесселяция",
            DebugView::TessStage2 => "сегментация: тесселяция стадия 2",
        }
    }

    /// Позиция в группе: (группа, индекс с нуля, всего в группе).
    pub fn position(self) -> (DebugCategory, usize, usize) {
        let cat = self.category();
        let members = cat.members();
        let i = members.iter().position(|v| *v == self).unwrap_or(0);
        (cat, i, members.len())
    }

    /// Следующий режим внутри группы (по кругу).
    pub fn next_in_category(self) -> Self {
        let members = self.category().members();
        let i = members.iter().position(|v| *v == self).unwrap_or(0);
        members[(i + 1) % members.len()]
    }

    /// Предыдущий режим внутри группы (по кругу).
    pub fn prev_in_category(self) -> Self {
        let members = self.category().members();
        let i = members.iter().position(|v| *v == self).unwrap_or(0);
        members[(i + members.len() - 1) % members.len()]
    }

    /// Режим накапливает MC-сэмплы по кадрам (скриншот-бина копит их
    /// `GRAPHON_PT_FRAMES` кадров, а не пару прогрева).
    pub fn is_accumulating(self) -> bool {
        matches!(self, DebugView::PathTrace | DebugView::Indirect)
    }

    /// Полная таблица групп и режимов (печатается при старте приложения).
    pub fn table() -> String {
        let mut out = String::from("debug view modes:\n");
        for cat in DebugCategory::ALL {
            out.push_str(&format!(
                "  {:<12} {}\n",
                format!("[{}]", cat.as_key()),
                cat.name_ru()
            ));
            for v in cat.members() {
                out.push_str(&format!(
                    "    mode {:>2}  {:<14} {}\n",
                    v.mode(),
                    v.as_str(),
                    v.label()
                ));
            }
        }
        out.push_str("  клавиши: Tab — след. режим группы, Shift+Tab — пред., B — след. группа, H — эта таблица");
        out
    }

    /// Устаревшее: плоский обход всех режимов (оставлен для внешних вызовов).
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DebugView::TransparentCoverage => "transparent_coverage",
            DebugView::TransparentDepthOrder => "transparent_depth_order",
            DebugView::RefractionSource => "refraction_source",
            DebugView::TransparentResolved => "transparent_resolved",
            DebugView::RefractionChange => "refraction_change",
            DebugView::CloudTransmission => "cloud_transmission",
            DebugView::CloudDepth => "cloud_depth",
            DebugView::CloudShadow => "cloud_shadow",
            DebugView::CloudHistory => "cloud_history",
            DebugView::TransparencyPath => "transparency_path",

            DebugView::Final => "final",
            DebugView::Unlit => "unlit",
            DebugView::LightBuffer => "light_buffer",
            DebugView::Ssao => "ssao",
            DebugView::Sao => "sao",
            DebugView::Velocity => "velocity",
            DebugView::MaterialMask => "material_mask",
            DebugView::PixelValidation => "pixel_validation",
            DebugView::FalseColor => "false_color",
            DebugView::Bloom => "bloom",
            DebugView::Depth => "depth",
            DebugView::Normals => "normals",
            DebugView::MetalF0 => "metal_f0",
            DebugView::Roughness => "roughness",
            DebugView::SpecularF0 => "specular_f0",
            DebugView::WorldPos => "world_pos",
            DebugView::DepthPyramid => "depth_pyramid",
            DebugView::LightComplexity => "light_complexity",
            DebugView::NormalWorld => "normal_world",
            DebugView::NormalTangent => "normal_tangent",
            DebugView::Texcoord0 => "texcoord0",
            DebugView::Emission => "emission",
            DebugView::Wireframe => "wireframe",
            DebugView::OverdrawOpaque => "overdraw_opaque",
            DebugView::OverdrawTransparent => "overdraw_transparent",
            DebugView::ShadowVis => "shadow_vis",
            DebugView::ShadowCascades => "shadow_cascades",
            DebugView::ShadowAtlas => "shadow_atlas",
            DebugView::ContactSun => "contact_sun",
            DebugView::ContactLocal => "contact_local",
            DebugView::VgsfRaw => "vgsf_raw",
            DebugView::VgsfVariance => "vgsf_variance",
            DebugView::VgsfHistory => "vgsf_history",
            DebugView::VgsfConfidence => "vgsf_confidence",
            DebugView::VgsfDisocclusion => "vgsf_disocclusion",
            DebugView::VgsfPenumbra => "vgsf_penumbra",
            DebugView::VgsfActiveTiles => "vgsf_active_tiles",
            DebugView::VgsfIterations => "vgsf_iterations",
            DebugView::VgsfHitDistance => "vgsf_hit_distance",
            DebugView::Gi => "gi",
            DebugView::GiHits => "gi_hits",
            DebugView::GiRays => "gi_rays",
            DebugView::GiScene => "gi_scene",
            DebugView::GiIndirect => "gi_indirect",
            DebugView::GiRaw => "gi_raw",
            DebugView::GiProxy => "gi_proxy",
            DebugView::RtTlasHeat => "rt_tlas_heat",
            DebugView::RtBlasHeat => "rt_blas_heat",
            DebugView::RtTriangleHeat => "rt_triangle_heat",
            DebugView::RtTlasBounds => "rt_tlas_bounds",
            DebugView::RtBlasBounds => "rt_blas_bounds",
            DebugView::GiShL0 => "gi_sh_l0",
            DebugView::GiShX => "gi_sh_x",
            DebugView::GiShY => "gi_sh_y",
            DebugView::GiShZ => "gi_sh_z",
            DebugView::GiShDirection => "gi_sh_direction",
            DebugView::GiShDirectionality => "gi_sh_directionality",
            DebugView::GiShConfidence => "gi_sh_confidence",
            DebugView::GiShHistory => "gi_sh_history",
            DebugView::GiShDisocclusion => "gi_sh_disocclusion",
            DebugView::GiShApvBlend => "gi_sh_apv_blend",
            DebugView::Indirect => "indirect",
            DebugView::PathTrace => "path_trace",
            DebugView::Ssr => "ssr",
            DebugView::SsrMiss => "ssr_miss",
            DebugView::PlanarReflection => "planar_reflection",
            DebugView::GlassProbe => "glass_probe",
            DebugView::PosCameraWorld => "pos_cam_world",
            DebugView::PosObject => "pos_object",
            DebugView::PosView => "pos_view",
            DebugView::PosAbsWorld => "pos_abs_world",
            DebugView::TangentBasis => "tangent_basis",
            DebugView::SegObjects => "seg_objects",
            DebugView::SegClasses => "seg_classes",
            DebugView::SegMaterials => "seg_materials",
            DebugView::SegLods => "seg_lods",
            DebugView::Tessellated => "tessellated",
            DebugView::TessStage2 => "tess_stage2",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DebugCategory, DebugView};
    use std::collections::HashSet;

    #[test]
    fn transparency_menu_exposes_independent_diagnostic_products() {
        let category = DebugCategory::ALL
            .iter()
            .find(|c| c.as_key() == "transparency")
            .expect("Transparency diagnostics category missing from editor menu");
        let keys: Vec<_> = category.members().iter().map(|v| v.as_str()).collect();
        assert_eq!(
            keys,
            [
                "transparent_coverage",
                "transparent_depth_order",
                "refraction_source",
                "transparent_resolved",
                "refraction_change",
                "transparency_path"
            ]
        );
    }

    /// Номера режимов уникальны и покрывают 0..len без дыр: номер — это
    /// контракт с композитом, дыра или дубль молча ломают ветку шейдера.
    #[test]
    fn modes_are_unique_and_dense() {
        let mut seen = HashSet::new();
        for v in DebugView::ALL {
            assert!(
                seen.insert(v.mode()),
                "дубль mode {} у {}",
                v.mode(),
                v.as_str()
            );
        }
        let mut modes: Vec<u32> = seen.into_iter().collect();
        modes.sort_unstable();
        assert_eq!(modes, (0..DebugView::ALL.len() as u32).collect::<Vec<_>>());
        assert_eq!(DebugView::Final.mode(), 0);
        assert_eq!(DebugView::ALL.len(), 88);
    }

    /// Группы — точное разбиение ALL: сумма членов равна ALL, порядок
    /// внутри группы совпадает с порядком в ALL.
    #[test]
    fn categories_partition_all() {
        let mut flat = Vec::new();
        for cat in DebugCategory::ALL {
            flat.extend_from_slice(cat.members());
        }
        assert_eq!(flat, DebugView::ALL.to_vec());
        assert_eq!(flat.len(), DebugView::ALL.len());
    }

    /// Навигация внутри группы замыкается и не выходит за её границы.
    #[test]
    fn navigation_stays_in_category() {
        for v in DebugView::ALL {
            let cat = v.category();
            assert_eq!(v.next_in_category().category(), cat);
            assert_eq!(v.prev_in_category().category(), cat);
            // Полный обход группы возвращает исходный режим.
            let mut cur = v;
            for _ in 0..cat.members().len() {
                cur = cur.next_in_category();
            }
            assert_eq!(cur, v);
        }
    }

    /// Цикл категорий замыкается: обход всех групп возвращает исходную.
    #[test]
    fn category_cycle_covers_all_groups() {
        let mut cat = DebugCategory::Frame;
        let mut visited = vec![cat];
        for _ in 1..DebugCategory::ALL.len() {
            cat = cat.next();
            visited.push(cat);
        }
        assert_eq!(cat.next(), DebugCategory::Frame);
        visited.sort_by_key(|c| DebugCategory::ALL.iter().position(|x| x == c));
        assert_eq!(visited.to_vec(), DebugCategory::ALL.to_vec());
    }

    /// Таблица печатает все режимы (для стартового лога).
    #[test]
    fn table_lists_every_mode() {
        let table = DebugView::table();
        for v in DebugView::ALL {
            assert!(table.contains(v.as_str()), "{} нет в таблице", v.as_str());
        }
    }
}

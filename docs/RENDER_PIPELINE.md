# GraphonEngine — спецификация конвейера рендера

Версия 0.1 (каркас). Документ описывает целевую архитектуру рендера и служит
чек-листом стадий — в духе открытой «Rendering Sequence» Unigine: любой пасс
движка можно найти в этом списке с его форматами буферов.

Дизайн собран из разбора четырёх систем (см. §9 «Заимствования»):
**Flax**, **Bevy**, **Unigine** и доклада Pounce Light по **Tiny Glade**.

---

## 1. Цели и не-цели

### Цели
- Одиночная разработка, наружные сцены с растительностью и «аномальными»
  эффектами (целевой образец игр — Проект А12: PvPvE-шутер).
- Windows-first; wgpu оставляет открытыми DX12/Vulkan/Metal/WebGPU.
- Deferred-освещение для дешёвого множества источников и декалей,
  forward — для прозрачностей.
- Отладка с первого дня: debug view modes, лог стадий, метки GPU-пассов.
- Архитектура, в которую позже встают TAA, SS-эффекты и софт-рейтрейс GI
  **без переписывания каркаса**.

### Не-цели (сейчас)
- Mesh shaders, GPU-driven кластеризация, bindless — фаза 3+.
- Редактор, контент-пайплайн, ассеты — вне рендера этого документа.
- Консоли.

## 2. Стек и структура

| Слой | Выбор | Почему |
|---|---|---|
| Язык | Rust | нет UB-класса багов; соло-разработка (опыт Bevy и Tiny Glade) |
| RHI | wgpu | один API поверх DX12/Vulkan/Metal; путь Bevy/Tiny Glade |
| Шейдеры | WGSL | родной для wgpu; композицией займёмся позже (урок WESL) |
| Математика | glam | стандарт де-факто (Bevy), SIMD |
| Окно | winit | стандарт де-факто |
| ECS | пока свой `World` на Vec | заменить на hecs/bevy_ecs позже без смены архитектуры |

```
crates/
  graphon_gfx/      — wgpu-инициализация (device/surface), хелперы RT
  graphon_render/   — каркас кадра: стадии, draw-листы, пассы, debug views
  graphon_app/      — окно, главный цикл, extract-снапшот
shaders/            — WGSL
docs/               — этот документ
```

## 3. Архитектура кадра

Три принципа, взятые у разобранных систем:

1. **Extract-снапшот** (урок Bevy): симуляция и рендер разделены типами.
   Игровой `World` не знает про GPU; рендер видит только `RenderSnapshot`.
   Сейчас.extract однопоточный, но граница уже проведена — распараллеливание
   (рендер-поток + double-buffer миров) добавится без переписывания пассов.
2. **Фиксированный порядок стадий, а не граф** (урок Bevy 0.19): пассы —
   функции в заданном порядке (`Vec<Stage>`). Добавить пасс = добавить модуль
   и строку в `default_stages()`. Порядок защищён юнит-тестом.
3. **Draw-листы** (урок Flax): геометрия собирается в списки `Opaque`,
   `Decals`, `Forward`, `Transparent`, `ShadowCascade(n)` со своей сортировкой
   у каждого. CPU-сортировка сейчас; GPU-driven — фаза 3.

## 4. Последовательность стадий (v1)

Имена совпадают с `graphon_render::stage::default_stages()` и защищены тестом.

| # | Стадия | Что делает | Статус |
|---|---|---|---|
| 1 | `shadow_csm` | Каскадные тени солнца, 4 каскада, PCF (Unigine) | **фаза 1** |
| 2 | `depth_prepass` | Depth-only для alpha-test/сложных материалов | каркас (нет alpha-test материалов) |
| 3 | `gbuffer` | Заполнение GBuffer MRT (см. §5) | **фаза 1** |
| 4 | `decals` | Deferred-декали: alpha-blend в GBuffer0 (albedo-пятна) | **фаза 2b** (нормали/roughness — фаза 3) |
| 5 | `ssao` | AO по глубине+нормалям (R8), питает ambient лайт-пасса | **фаза 2а** |
| 6 | `deferred_light` | Свет аддитивно в LightBuffer: направленный + точечные фуллскрин-пассом с циклом по источникам (объёмы-сферы и тайлинг — фаза 3, приём Flax) | **фаза 1** |
| 7 | `sky` | Процедурный градиент + солнечный диск прямо в LightBuffer (emissive-семантика Flax) | **фаза 1** (кубмапа — фаза 2c) |
| 8 | `volumetric_fog` | Froxel-объём (compute: рассеяние солнца/ambient/точечных по фрокселям) + интеграция по лучу в `fogged` | **фаза 2b** |
| 9 | `forward_transparent` | Прозрачности и частицы forward-проходом | каркас |
| 10 | `taa` | Temporal AA: джиттер Гальтона, репроекция по prev_view_proj, клампинг по 3×3 окрестности (после лайтинга, до поста — Flax) | **фаза 2а** |
| 11 | `post_composite` | **Один** фуллскрин-пасс: exposure + тонмаппинг (ACES-fit) + виньетка (урок Flax — свернуть в один блит) | **фаза 1** |
| 12 | `cas_sharpen` | Contrast Adaptive Sharpening (Flax) | каркас |
| 13 | `blit_to_swapchain` | Копирование результата в свопчейн | **фаза 1** |

Дорожная карта вставок: froxel-туман и SSR — после `sky` (фаза 2b/3); Material Mask —
в GBuffer (фаза 2b); velocity RG16F — при появлении движущихся объектов (TAA фазы 2
сейчас реконструирует движение по prev_view_proj — камерныйMotion).

## 5. Раскладка GBuffer (целевая)

| Слот | Буфер | Формат | Содержимое |
|---|---|---|---|
| MRT0 | **LightBuffer** | RGBA16F | финальный HDR-цвет: emissive/небо пишутся уже в `gbuffer`, свет копится аддитивно (Flax) |
| MRT1 | GBuffer0 | RGBA8 | RGB альбедо, A — AO |
| MRT2 | GBuffer1 | RGBA8 | RG нормаль (view-space), B шероховатость, A — свободно |
| MRT3 | GBuffer2 | RGBA8 | R металличность, G f0, B shading model, A — свободно |
| Depth | — | D32F | глубина |
| Velocity | **RG16F (вкл. с 2c)** | NDC-дельта (текущий − прошлый клип) для TAA движущихся объектов | **фаза 2c** |
| (фаза 2) | Material Mask | R32U | юзерские биты для пост-эффектов (Unigine) |

Константа раскладки живёт в коде: `graphon_render::gbuffer::GBUFFER_FORMATS`
(тест сверяет с этой таблицей).

## 6. Draw-листы и сортировка

| Лист | Сортировка | Зачем |
|---|---|---|
| `Opaque` | front-to-back по дистанции | ранний z-reject |
| `Decals` | по sort_order, затем материал | батчинг (Flax) |
| `Forward` | по материалу, затем дистанция | минимум переключений PSO |
| `Transparent` | **back-to-front** по дистанции | корректный блендинг |
| `ShadowCascade(n)` | по каскаду | переиспользование маркеров |

Детерминизм: при равенстве ключей — стабильный порядок по `mesh` (тест).

## 7. Debug view modes (с первого дня)

`Tab` в приложении циклит: `Final → Unlit → Depth → Normals → LightBuffer →
GBuffer0 → GBuffer1 → GBuffer2 → Final`. Реализация — переключение шейдерной
ветки на выводе (урок Flax: режимы отладки — самый дешёвый инструмент).

## 8. Фазы

- **Фаза 0 (сейчас)**: каркас — окно, стадии в порядке, draw-листы с
  сортировкой и тестами, blit-шейдер, debug view enum, лог стадий.
- **Фаза 1 (текущая)**: настоящие `gbuffer`+`deferred_light` на процедурной тест-сцене
  (плоскость/куб/сферы, PBR-материалы, движущийся точечный свет), CSM 4×PCF с
  тексель-снаппингом, композит-пасс (ACES-fit, виньетка), рабочие debug views,
  offscreen-скриншот-бин (`cargo run -p graphon_app --bin screenshot`) для
  визуальной проверки всех режимов без окна.
- **Фаза 2а (текущая)**: SSAO (16-tap полусфера, R8, питает ambient) и TAA
  (джиттер Гальтона 8-фазный, репроекция по prev_view_proj, клампинг истории
  по 3×3 окрестности, ping-pong history).
- **Фаза 2b (текущая)**: froxel-туман (compute-рассеяние по фрокселям 16³
  экрана×64 среза, интеграция по лучу с экстинкцией, высотный профиль),
  deferred-декали (alpha-blend albedo).
- **Фаза 2c**: velocity RG16F + TAA по velocity (движущийся куб в сцене),
  декали с roughness (blend в канал B GBuffer1). Далее: Material Mask (R32U),
  кубмапа-небо.
- **Фаза 3**: SSRTGI (ray march → софт-BVH), SSR с компакцией промахов под
  будущий RT (Tiny Glade), кластеризация света (Bevy), CAS, апскейл.
- **Фаза 4**: рендер-поток (pipelined), GPU-driven батчи, reference-режим
  path tracer'а для валидации GI (методология Tiny Glade: референс — прежде
  чем тюнить).

## 9. Заимствования

| Приём | Источник |
|---|---|
| LightBuffer как MRT0: emissive/небо в GBuffer-пассе, свет аддитивно туда же | Flax (`Renderer.cpp`) |
| Один композитный пост-пасс: тонмап+грейдинг+виньетка+CA в один блит | Flax (`PostProcessingPass.cpp`) |
| CAS после AA, перед выводом | Flax (`ContrastAdaptiveSharpeningPass`) |
| Froxel-туман с инъекцией света по Z-срезам | Flax (`VolumetricFogPass.cpp`) |
| Extract/render world split, пассы как упорядоченные системы вместо графа | Bevy 0.17–0.19 |
| Кластеризация света, GPU-driven батчи, effect_stack для юзерских пост-FX | Bevy |
| Каноническая задокументированная последовательность стадий с форматами | Unigine docs |
| Velocity-буфер отключаемый; sRGB+статическая экспозиция до TAA | Unigine |
| Material Mask R32U с юзерскими битами для пост-эффектов | Unigine |
| Свой временной накопитель у каждого SS-эффекта | Unigine |
| Shadow TAA со статистикой в shadow-map пространстве | Tiny Glade (GPC 2024) |
| Дуэт линейный+point сэмплер глубины против ray-march acne | Tiny Glade |
| Компакция SSR-промахов перед RT-фолбэком; SSAO как гид денойзера | Tiny Glade |
| Референс-режим path tracer'а до тюнинга GI | Tiny Glade |
| BRDF-lobe-проекция как радиус spatial-фильтра | Tiny Glade |

## 10. Ссылки

- Flax Renderer (source): https://github.com/FlaxEngine/FlaxEngine/tree/master/Source/Engine/Renderer
- Bevy release notes (0.17, 0.19): https://bevy.org/news/
- Unigine rendering sequence (AI-docs): https://github.com/unigine-engine/ai-docs
- «Rendering Tiny Glades With Entirely Too Much Ray Marching», GPC 2024:
  https://www.youtube.com/watch?v=jusWW2pPnA0

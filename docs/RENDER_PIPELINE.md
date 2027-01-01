# GraphonEngine — спецификация конвейера рендера

Версия 0.2. Документ описывает целевую архитектуру рендера и служит
чек-листом стадий — в духе открытой «Rendering Sequence» Unigine: любой пасс
движка можно найти в этом списке с его форматами буферов.

Дизайн собран из разбора четырёх систем (см. §9 «Заимствования»):
**Flax**, **Bevy**, **Unigine** и доклада Pounce Light по **Tiny Glade**.

**Forward Rendering:** [план исправления и развития (30 этапов)](FORWARD_RENDERING_PLAN.md).
Документ фиксирует результаты аудита, целевой порядок проходов и критерии
приёмки. Новые стадии из плана не считаются реализованными до проверки.

**Переходы скелетных мешей.** При смене автоматического SLOD
`World::extract` на 0,18 с передаёт две геометрии с общими `object_id`,
`skin_base` и материалами секций. У стандартных непрозрачных материалов
`Object.params4.z` кодирует вход как `-t` и выход как `-1-t` при
`0 < t < 1`. Значения 0 и 1 сохраняют смысл автоуровня и фиксации.
В глубине, GBuffer, Forward и картах теней функция `skin_lod_keep`
выбирает одну из геометрий по координатам пикселя текущего прохода.
Для прокси GI учитывается только входящая геометрия.

**Mesh blend в Forward Opaque.** Любая непрозрачная поверхность с
`fade_distance > 0` требует Z-prepass и копию глубины даже при отсутствии
Deferred. В prepass попадают обычные секции обоих путей и совместимые
графы с проверенным early-depth вариантом. Сами fade-поверхности исключены
из копии. Fill, базовый цвет и поздний resolve используют одинаковую
дистанцию до геометрии, а temporal guides получают затухшее покрытие.
Неподдерживаемые early-depth графы не участвуют в глубине фона для fade.

**Контракт глубины (ветка `feature/forward-pass-ordering`, 2026-12-13):**
`rt.depth` — OpaqueDepth и исходный слой OpaqueHiZ; его используют SSAO/SAO,
SSR и fallback, GI trace/apply, temporal и denoise, считывающие opaque-GBuffer.
`rt.depth_merged` — CompositeDepth = min(OpaqueDepth, TransparentDepth), отдельный D32F. OpaqueDepth = `rt.depth` для GBuffer/AO/SSR/GI; TransparentDepth = `rt.depth_transparent` для стекла и cutout-частиц. Полноэкранный `composite_depth` выполняется до экранного шейдинга; `composite_depth_late` — после particle-depth.
преломления/постобработки, DOF, flares и debug Depth; не смешивать её с
непрозрачными normal/roughness/albedo из GBuffer. Отдельная многослойная
TransparentDepth/HiZ ещё не реализована. Подробности и проверки —
[аудит зависимостей](FORWARD_RENDERING_AUDIT_20261213.md).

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
- Редактор, контент-пайплайн, ассеты — вне рендера этого документа;
  редактор строится поверх app-слоя (этап 1 «сцена как данные» начат
  2026-09: SceneData/RON, см. graphon_app/src/scene.rs).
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

### Шейдерные модули и #import

wgpu не имеет include-механизма, поэтому в `resources.rs` есть мини-резолвер:
директива `#import "имя.wgsl"` раскрывается текстуально при загрузке шейдера
(include-once, рекурсивно; набор модулей зашит в `SHADER_MODULES`). Общие
модули:

| Модуль | Содержимое |
|---|---|
| `common.wgsl` | `Frame`-uniform (единственный источник правды), `vs_fullscreen`, октаэдральная упаковка нормалей, реконструкция позиций из глубины (`world_pos`/`view_pos`), `linear_depth`, каскады (`cascade_index`/`cascade_tile`), `sky_radiance`, `fresnel_schlick`, `point_light_falloff`, `hash12` |
| `objects.wgsl` | `Object` — инстанс сцены (mesh/cull/shadow) |
| `proxies.wgsl` | BVH-трейсер прокси-сцены `proxy_trace` + объявление буфера `proxies` на **group(1) binding(9)** — слот обязателен для всех импортёров (WGSL запрещает передавать storage-указатели в функции) |

Правила:
  • NDC z ∈ [0,1]; реконструкция мира — только через `world_pos`/`view_pos`
    из common.wgsl (GL-ремап `depth*2−1` и «сырые» NDC-формулы запрещены).
  • Биндинги group(0)/group(1) каждого эффекта не менялись; тест
    `wgsl_shaders_parse` прогоняет naga по уже раскрытым модулям.

## 3. Архитектура кадра

При включённой нативной выборке Frame и Frame Compute используют одинаковые дескрипторы текстур материалов. Включая wavefront, трассировка треугольников получает физический слой, размеры и число mip-уровней отдельно для каждой карты. При смене привязанных пулов пересоздаются обе группы. См. [адресацию пулов](NATIVE_GPU_TEXTURE_SAMPLING.md).

Три принципа, взятые у разобранных систем:

1. **Extract-снапшот** (урок Bevy): симуляция и рендер разделены типами.
   Игровой `World` не знает про GPU; рендер видит только `RenderSnapshot`.
   Сейчас.extract однопоточный, но граница уже проведена — распараллеливание
   (рендер-поток + double-buffer миров) добавится без переписывания пассов.
2. **Фиксированный порядок стадий, а не граф** (урок Bevy 0.19): пассы —
   функции в заданном порядке (`Vec<Stage>`). Добавить пасс = добавить модуль
   и строку в `default_stages()`. Порядок защищён юнит-тестом.
3. **Draw-листы** (урок Flax): геометрия собирается в списки `Opaque`,
   `Decals`, `Forward`, `Transparent`, `ShadowCascade(n)`. С фазы 5 opaque
   идёт через GPU-driven indirect: compute-куллинг сам формирует порядок
   (CPU-сортировка снята); контракты сортировок остаются для
   transparent/forward.
4. **Потоки и readback.** Main владеет миром и extract, render-поток —
   acquire/encode/submit/present. Preview/photo используют in-flight `map_async`
   без блокировки steady-state. Контракты потоков и
   [разбивка времени Vulkan Acquire](THREADING.md#vulkan-acquire) описаны в THREADING.md.
5. **Multi-CB encode:** `GRAPHON_ENCODE_THREADS=N` задаёт непрерывные
   диапазоны того же списка стадий, `GRAPHON_PARALLEL_ENCODE=1` включает
   scoped workers. Все CB уходят одним `queue.submit` в каноническом
   порядке; side effects применяются после join. `Renderer::render` сохраняет
   последовательный один-CB fallback.
   GPU-резидентный Scatter дополнительно использует
   `FrameCommands.before_scene`: после `upload`, но до первого
   `gpu_cull`, для консервативного PBR tile-frustum culling. Это часть
   того же graphics-submit, а не отдельный покадровый submit.
   Архитектура и ограничения: [GPU Scatter camera-tile visibility](GPU_SCATTER_CAMERA_TILE_VISIBILITY_2026-12-16.md).
6. **Native async compute (opt-in):** `GRAPHON_ASYNC_COMPUTE=1` (default off,
   только Vulkan с отдельной compute-only семьёй) кодирует сегмент `ssao`
   (`render_batched_split_async`) в выделенную compute-очередь. Порядок:
   D0 (upload+graphics prefix) → C0 (`wait_for` D0) → D1 (debug+mid) → D2
   (tail, неявный join по shared `ssao`). Debug/не-Final, неканонический
   список стадий и `free_compute` откатываются в sync `render_batched`.
   Shared-набор, layout-инварианты и обработка ошибок — в
   [THREADING.md](THREADING.md); порядок стадий и отчёт по абсолютным
   индексам не меняются.

## 4. Последовательность стадий (v1)

Имена совпадают с `graphon_render::stage::default_stages()` и защищены тестом.

| # | Стадия | Что делает | Статус |
|---|---|---|---|
| 0 | `gpu_cull` | GPU-driven куллинг (фаза 5): фрустум-отсечение инстансов по сферам границ, компакция в per-mesh списки, `instanceCount` indirect-аргументов | **фаза 5** |
| 1 | `shadow_csm` | Каскадные тени солнца, 4 каскада, атлас 4096² (2×2 по 2048); mesh/SG кастеры + opt-in particle cutout variants (`cast_shadows`, общий `alpha_cutoff`). `shadow_cull` стартует с 1024 слотов меш×секция и растёт по фактической потребности без отбрасывания/объединения секций. В point-shadow mesh/SG/particle VS сохраняет настоящий clip position, а линейную дистанцию/радиус после интерполяции world пишет отдельный point FS через `@frag_depth`. Shadow-SG `Screen Position` получает отдельный main-camera `camera_pos`; Particle `DepthFade` читает `rt.depth_fade` через `bgl_particles b2`, подготовленный ранним prepass текущего кадра | **фаза 1; particles — 2026-12-01; point-depth/capacity fix — 2026-12-02** |
| 1 | `cloud_shadow` | После point_shadow и до planar_shadow. Генерация шума по seed и карта солнечного пропускания облаков 1024². Геометрические CSM независимы. | Облака |
| 1a | `planar_reflection` | Planar reflections для воды (план отражений, Этап 5; доработки Э7–Э9): зеркальный рендер в таргет RGBA16F **динамического размера** — доля внутреннего кадра (Э2 плана снятия ограничений, 2026-11-23: `planar_reflection_scale`, default 0.5, кламп 0.25–1.0, драг «Доля» в строке пасса панели «Конвейер» / GRAPHON_PLANAR_SCALE; смена доли/ресайз пересоздают таргет и группы с его вью в `ensure_planar_size`, viewport и inv_res PlanarParams — от актуального размера; линза исходной камеры сохраняется; прежний фиксированный 960×540 достигается долей 0.75 при 1280×720). Камера W′ = R·W (R(p) = (I−2nnᵀ)p + 2·offset·n) о **произвольную** плоскость normal·p = offset (Э3: `planar_plane_normal` + `planar_plane_y` как отступ вдоль нормали; YAML-дефолт (0,1,0), md5-паритет горизонтали; драги «Отступ»/«Нормаль», GRAPHON_PLANAR_NORMAL; норма нормируется в mirror_camera, фолбэк (0,1,0)). W′ несобственная — зеркальная обмотка; исходная матрица проекции сохраняет перспективу, сдвиг линзы и ортографию (P0), клип за плоскостью — oblique near-plane (для мини-CSM — ЧИСТАЯ проекция без oblique: обратная матрица oblique взрывает каскадные боксы). Содержимое зеркала (Э8): deferred+SG бакеты gbuffer/forward_lit и отдельный persistent capture stream обычного PBR (ленивые planar-пайплайны ensure_planar_pipes, cull перевёрнут; feedback закрыт «зеркально-безопасной» geometry_sg-группой). **Стекло в зеркале (Э6)**: после opaque — копия таргета (planar_scene, аналог scene_color/gi_applied) и glass-дро стекольных CPU-бакетов, пересортированных под зеркальную камеру (encode, `planar_glass_draws`), «зеркально-безопасной» группой bgl_glass (scene_color/gi_applied = копия, depth = глубина зеркала — пробы стекла маршат по ней, b7/b8 = нулевые PlanarParams + белая 1×1 — feedback-защита); stock Glass использует зеркальный Frame, CW front-face и точную реконструкцию oblique depth. SG-стекло v1 — дефолтным glass-пайплайном (граница v1). Point/Spot используют независимую кластерную таблицу зеркальной камеры. Зеркальному кадру гасятся AO/SSR/GI/туман (белые 1×1); **тени солнца — со своего мини-CSM при planar_shadows (Э4, строка 1b)**; шейдинг зеркала маршит выделенный атлас (b15, флаг debug_extra.z) вместо экранного shadow_vis. IBL зеркала читает предыдущее валидное окружение того же источника: зеркало требуется до GBuffer, а sky-граф может читать глубину GBuffer. При смене источника вклад IBL зеркала на первом кадре отключён. **Стадия ДО `gbuffer`** (лаг-1-кадр снят Э1). Шейдинг воды читает таргет нодой «Планарное отражение»: входы «Смещение» (волны) и «Шероховатость» (Э5: LOD по мип-цепочке, строка 1c), выход «Вес» (0/1); преобразование clip→texture учитывает направление Y сверху вниз; surface-слоты g1b4/b5, glass-слоты g1b7/b8; выключенный пасс → вес 0. Выкл по умолчанию («Мир» / GRAPHON_PLANAR=1); замер: ~0.019 мс при доле 0.75 на сцене смока, цена ∝ разрешению | **2026-11-23** |
| 1b | `planar_shadow` | Тени солнца внутри planar-отражения (план снятия ограничений, Э4, 2026-11-23): мини-CSM зеркальной камеры — 2 каскада по 1024² в верхнем ряду собственного атласа 2048² (общая 2×2-тайловая конвенция марша). Сплиты — ручные из настроек теней «Мира», фрустум — ЧИСТАЯ проекция зеркальной камеры (без oblique — обратная матрица oblique взрывает каскадные боксы), тайл PLANAR_SHADOW_TILE. Списки инстансов — свои CPU в prepare (все кастеры меша, кап SHADOW_LIST_CAP; буферы куллера не трогаются), дро — существующими теневыми пайплайнами через свои sel/list/args (тесселяция — базовыми буферами, SG-бакеты не рисуются — границы v1). Зеркальный Frame-uniform при planar.shadows: frame.csm/splits/radii от мини-CSM, shadow_extra.w = сторона тайла зеркала, сила теней 1, debug_extra.z = 1 — тогда шейдинг зеркала (shading.wgsl) маршит выделенный атлас (g1b15 обоих световых наборов) вместо экранного shadow_vis главной камеры. Гейт: planar.enabled && planar.shadows && shadows_enabled && солнце; producer должен быть активным и предшествовать active capture. Ранее содержимое атласа не используется, если producer пропущен; тоггл «Тени» в строке пасса / GRAPHON_PLANAR_SHADOWS, default ВЫКЛ (второй теневой проход). Замер: 0.005 мс на сцене смока | **2026-11-23** |
| 1c | `planar_mips` | Мип-цепочка зеркала (план снятия ограничений, Э5, 2026-11-23): таргет отражения несёт цепочку (базовое вью — вся цепочка для textureNumLevels, attachment пасса — single-mip вью [0]; формат = light_buffer_format, даунсэмпл общим mip_blit). Стадия сразу после planar_reflection (уровень 0 готов) и до gbuffer: блит l → l+1, билиней с тексельных центров = box 2×2. Нода «Планарное отражение» получила вход «Шероховатость» (порт 1, дефолт 0): LOD = clamp(rough,0,1)·(textureNumLevels−1) — размытие отражения по гладкости; неподключён — LOD 0, эмиссия бит-в-бит прежняя (md5-паритет кадра сохранён). Группы даунсэмпла пересобираются в ensure_planar_size | **2026-11-23** |
| 2 | `depth_prepass` | Z-prepass (2026-11-23): depth-only проход по `CullRegion::Opaque` (default-material deferred — SG-инстансы исключены из стандартных списков, их глубину кладут собственные вариантные дро gbuffer-пасса) теми же indirect-аргументами, что и gbuffer; фрагмент — `fs_prepass` (общие хелперы `alpha_lod_floor`/`alpha_cut` с `fs_gbuffer` — силуэт бит-в-бит). Глубина чистая — `Less`; gbuffer ниже берёт `Load` вместо `Clear` и перезаписывает равную глубину (`LessEqual`) той же величиной — результат кадра прежний, выигрыш — ранний z-reject по overdraw gbuffer (6 MRT-таргетов). Стадия после `tessellate` и теперь ДО CSM/point-shadow — силуэт LOD0 обязан совпадать. Тоггл: «Z-prepass» в панели рендер-графа / `GRAPHON_Z_PREPASS=0`, дефолт вкл; обычный путь при material-override/пустом opaque-пуле скипается, но активный particle ShadowCaster с `DepthFade` форсирует prepass даже при выключенном тоггле, чтобы тень не читала depth прошлого кадра | **2026-11-23** |
| 2b | `fade_depth_copy` | Mesh blend / depth fade у opaque (2026-11-25): копия `rt.depth` → `rt.depth_fade` сразу после раннего prepass, до CSM/point-shadow и gbuffer — источник scene-z для затухания покрытия у пересечения с чужой геометрией. Материал несёт `fade_distance` (метры, .gmat/YAML, 0 = выкл) → `Object.params6.z`; fade-инстансы в prepass НЕ пишут (`fs_prepass` discard по params6.z) — копия содержит только чужую геометрию, self-hit исключён архитектурно (как у проб стекла). В `fs_gbuffer` покрытие домножается на линейную рампу `(scene_z − frag_z) / fade_distance` ДО хэш-отсечения `hashed_alpha_keep` (hashed-режим — мягкое растворение под TAA, бит 30 mask взводится и по params6.z; cutoff-режим — ползущая жёсткая кромка). Форвард-путь: тот же фейд в `fs_forward` (группа 3 bgl_fade), заливка forward-региона (fs_gbuffer) повторяет срез — контур глубины совпадает с цветом; planar-зеркало и SG forward — entry `fs_forward_planar` без фейда (копия снята с главной камеры). Гейт стадии: (`has_fade` ИЛИ активный particle ShadowCaster с `DepthFade`) && prepass активен; оба случая форсируют prepass независимо от тоггла. Мастер-выключатель: «Mesh blend» в панели рендер-графа / `GRAPHON_MESH_BLEND=0` (extract зануляет fade_distance — бит-в-бит как раньше). Ограничения: тени не фейдятся (силуэт тени полный), SG-поверхности — только deferred-контур (их gbuffer-варианты собраны с bgl_fade и фейдятся; тени SG без фейда), в planar-зеркале меш целый | **2026-11-25** |
| 3 | `gbuffer` | Заполнение GBuffer MRT (см. §5); indirect-дро по мешам. Surface-ноды `Sample Irradiance / Baked GI` и `Sample Reflection Probe` читают здесь APV SH (b26/b27) и reflection cube-cache (b28/b29) для ручного indirect; realtime rolling-слот — последний готовый кадр, экранные GI/SSR в эту фазу не выставляются | **фаза 1** (indirect — фаза 5) |
| 3a | `material_passes_pre_light` | Pass-list многопроходных материалов до света: GBuffer/LightBuffer/depth/velocity/mask, custom MRT; декали применяются поверх. Ошибка прохода пропускается. | **2026-12-05** |
| 4 | `decals` | Deferred-декали (50): копии GBuffer0/1/2 → бокс-проекция вдоль локальной Y, лерп каналов по флагам декали (albedo/normal/roughness/metal), storage-массив одним instanced draw; depth — read-only. Слои текстур — из пулов кадра | 50a |
| 4b | `depth_pyramid` | Пирамида глубины (этап 34b, debug `depth_pyramid`; с GTAO — его источник): сид уровня 0 из главной глубины + MIN-даунсемпл 2×2 (R32Float mip-цепочка, ближайший окклюдер); композит читает мип 3, GTAO — стабилизированное чтение дальних сэмплов | **этап 34b** |
| 4c | `glass_depth` | TransparentDepth: clear D32F в 1.0, depth-only растеризация стекла в независимый `rt.depth_transparent`. Никаких записей opaque/composite; GPU-контракт SG vertex parity с цветом, fragment alpha-parity SG ещё требует проверки. | **2026-12-14** |
| 4d | `composite_depth` | Depth-only fullscreen `composite_depth.wgsl` записывает `rt.depth_merged` = min(`rt.depth`, `rt.depth_transparent`). Opaque HiZ/SSR/GI/AO читают только `rt.depth`. | **2026-12-14** |
| 5 | `ssao` | GTAO (XeGTAO-подобный, compute, full-res): интеграл по углам горизонта 9 срезов × 3 шага → ao_raw, 2 итерации edge-aware 3×3-денойза → rt.ssao (Rgba8, канал .r); шум давят денойз+TAA; заменил фрагментный SSAO 16 точек полусферы. **SG15:** непустой `settings.compute_graphs` заменяет всю цепочку стеком compute-графов (ping-pong `sg_chain_a/b`, последний пишет rt.ssao; битый вариант — built-in, warn) | **фаза 2а → GTAO; SG15 — стек** |
| 5a | `sao` | SAO (порт техники AO_SAO из GShade SSAO.fx, McGuire «Scalable AO») — независимый второй AO поверх GTAO: нормали из производных view-позиции, 12 спиральных тапов по камеро-диску (радиус `settings.sao.radius`, м), кривая McGuire + экстраполяция в чёрный (fSAOClamp); сепарабельный edge-aware блюр (ключ края в альфе) → rt.sao. Свет-пасс: ambient × min(gtao, sao) — объединение окклюзии без двойного затемнения щелей. Дефолт выключен (сцена без секции `sao:` не меняется) | порт GShade |
| 5b | `shadow_taa` | Мягкие тени Tiny Glade: общий с Shader Graph приёмник CSM в `csm_visibility.wgsl`, PCF 2×2 с поправкой глубины на наклон поверхности, для мягких теней — поиск блокера и диск из 12 выборок PCF с радиусом, пропорциональным расстоянию до блокера, dedicated-аккумулятор с репроекцией и клампом 3×3 | **фаза 5b** |
| 5b+ | `sky_bake` | [Физическая атмосфера](SKY_RADIANCE.md#atmosphere) вычисляет таблицы пропускания и рассеяния, панораму с облаками и объёмы воздушной перспективы. В fog_apply локальные слои тумана разделяют интервалы воздушной перспективы до глубины геометрии. Фон получает только локальный туман. | Режим источника неба |
| 5c | `env_spec` | Спекулярный IBL (план отражений, Этап 1): compute-бейк префильтрованной кубмапы окружения 128⁶×8 мип (GGX importance sampling, источник — тот же выбор, что у `sky`: аналитика `sky_radiance` / HDRI / бейк sky-графа) + split-sum BRDF LUT (интеграл Karis). В том же кадре `sky_bake → env_spec → probe_capture / deferred_light / forward_opaque_base / ssr`. Ключ учитывает сцену, источник, вариант и значения графа. Статическое небо не перезапекается каждый кадр; BRDF LUT не зависит от неба. При ошибке sky-графа и видимое небо, и отражения берут чёрный резерв, не данные предыдущей сцены. Вклад в шейдинге: `env·(f0·A+B)·ao`, при включённом SSR гасится целиком — стохастический SSR+фолбэк оценивают тот же GGX-интеграл (план отражений Э2, двойного счёта нет) | **2026-11-22** |
| 5d | `probe_capture` | Reflection-пробы (план «аналог HDRP», Этап 4, 2026-11-24): захват шести граней куб-камеры rolling-слота кадра (бюджет — одна проба за кадр; слот `frame_index % n` ставит prepare) во временный таргет 128² жёсткой правой камерой (переиспользуемые back-cull пайплайны forward-шейдинга: дефолтные секции — `forward_lit`, SG — `variant.forward`; нет forward-варианта у deferred-only графа — дефолтный PBR в пробе, ограничение v1) и flip-x блитом в грань слота cube-array (рамка грани WebGPU левосторонняя — зеркало в проекции флипало бы cull, см. probe_face_blit.wgsl; инвариант камеры грани — тест probe_face_camera_matches_cube_dir). Кадр грани — per-face frame-uniform (`mirror=Some` гасит SSR/GI/туман/тени/AO — куб pre-fog, солнце без теней), световой набор — белая 1×1 вместо экранных ssao/sao/shadow_vis (probe_fwd_group, МАИН-атлас солнца). Кластеры точечных — от главной камеры (паритет planar). Стекло/частицы в пробу не рисуются (v1). **2026-11-25**: пробы — ноды иерархии (`kind: reflection_probe`, план «отражения объектами сцены», этап А; legacy `settings.reflection_probes` мигрируется). Этап Б: форма влияния — сфера (v1) или бокс (полуразмеры/смещение/поворот ноды; вес — box-SDF с фейдом от граней на кромку бленда, box projection корректирует направление сэмпла пересечением луча с боксом — `gi_apply.wgsl probe_weight/probe_project_dir`, зеркало веса в `ssr_fallback.wgsl`; ProbeParams 7 vec4 на пробу); `importance` (Unity) — extract сортирует по убыванию, рендер режет хвост сверх 16. Этап В (2026-11-25): режимы пробы (Unity Type) — realtime (rolling как раньше) / baked (кубмапа из ассета `.gecube`: 6 граней × 8 мипов RGBA16F, строки по 256 Б; бейк из инспектора пробы — форс-слот кадра через `Job::Frame.probe_bake` → readback слоя после submit) / custom (чужой `.gecube`); запечённые слои заливаются `write_texture` разово (ключ — Arc данных), rolling-множество — только realtime-пробы; `probe_cube_tex` получил COPY_SRC+COPY_DST. Этап Г (2026-11-25): per-object назначение (Unity ReflectionProbeUsage у MeshRenderer) — `MeshInstance.reflection_probes` Blend/Off/Simple + якорная проба (id ноды → слот в extract); код едет в mask GBuffer биты 25..29 (params6.w; хэш id урезан до 24 бит, читатели сравнивают >> 1u — консистентно), gi_apply читает `g_mask` (b12): Off — без проб, Simple — только якорный слот; ssr_fallback по тому же коду не гасит небо у Off и гасит только якорем у Simple. SG-draw'ы используют capture-safe geometry_sg: нулевые PlanarParams, dummy reflection cube и нулевые probe params — ручные ноды отражений не сэмплируют записываемый cube-array | **2026-11-24** |
| 5e | `probe_prefilter` | GGX-конволюция захваченной пробы (Этап 4): mip0 слоя (сырой захват) → мипы 1..8 того же слоя, estimator паритетен `env_spec_bake` (Hammersley + importance GGX, Karis; чтение sampled mip0 и запись storage-мипов 1.. — непересекающиеся подресурсы одной текстуры). Разрешение проб — единая константа 128 (куб-array держит равные слои; настройка «на пробу» невозможна без раздельных текстур — отступление от плана) | **2026-11-24** |
| 6 | `deferred_light` | Свет аддитивно в LightBuffer: направленный (видимость теней — одна билинейная выборка) + точечные по кластерам 16³; ambient = APV-пробы/hemi + спекулярный IBL (5c); при SSS — MRT-разделение + RGB bilateral X/Y (см. ниже) | **фаза 1** (кластеры — фаза 3) |
| 6b | `indirect_apply` | Webray-непрямое освещение (фаза 5e): 1 MC-бонс по прокси-BVH с материалами — в кернеле pathtrace.wgsl (ветка mode ≠ PathTrace), накопление pt_accum → pt_display, аддитивное применение к LightBuffer. Выбор осветителя — `G` (цикл webray → SSRTGI → выкл) / `GRAPHON_GI_MODE=webray|ssrtgi|off`; при активном webray вклад SSRTGI подавлен (post.z=0, стадии идут). Накопление — temporal-фильтром (см. §7). Debug-режим `indirect` (mode 17) | **фаза 5e** |
| 7 | `sky` | Процедурный градиент + солнечный диск прямо в LightBuffer (emissive-семантика Flax) | **фаза 1** (кубмапа отложена до контент-пайплайна — процедурного неба достаточно, см. §8) |
| 8 | `ssr` | Screen-space отражения: при `ssr_enabled=0` fragment-пасс оставляет passthrough, а zero/compact/BVH fallback не кодируются. Френель по f0 = mix(0.04, albedo, metal). **Порог roughness трассировки** (2026-11-27): `World.ssr_roughness_threshold` → `RenderPrefs` → snapshot → `frame.output.z`, ползунок «Порог roughness» в строке SSR, default 0.5, диапазон 0..1 (`GRAPHON_SSR_ROUGHNESS` в screenshot-bin). При roughness выше порога primary возвращает miss=1 до VNDF/march, fallback не вызывает `hit_proxies`/NEE: остаются префильтрованное окружение и reflection-пробы; 1.0 трассирует все материалы. Этап 2 плана отражений: гейт rough ≤ 0.35 снят — луч джиттерится внутри GGX-лобы, усредняет TAA. **Джиттер — VNDF** (план «аналог HDRP», Этап 2, 2026-11-24: полу-вектор из видимых нормалей GGX, Heitz 2018, форма SampleGGX_VNDF из HDRP; плотность ∝ D(h)·(v·h), α = rough² — конвенция importance_ggx/env_spec_bake; отсев NdotL ≤ 0 — промах в BVH-фолбэк, паритет HDRP; blue-noise + золотая фаза по номеру кадра; `GRAPHON_SSR_VNDF=0` — прежний cone_jitter ∝ rough⁴). **Мapч — Hi-Z по max-пирамиде глубины** (план «аналог HDRP», Этап 1, 2026-11-24: ячейка мипа хранит максимум глубины — «пол»; луч, выходящий из ячейки раньше пола, перепрыгивает её; касание пола — спуск на мип точнее; старт с mip ≤ 4, подъём на мип после чистого прыжка; точный тест со слэбом толщины ∝ (0.5+0.05·t)·(1+2·rough) и бинарный рефайн — на mip 0, где пол = поверхность; бюджет 64 итерации / t ≤ 64 view-юнитов против прежних 32 шагов ≈ 41 юнита; bgl_ssr b7 = пирамида, textureLoad по мипам). Ортокамера (gi_accum.w) и `GRAPHON_SSR_HIZ=0` — прежний квадратичный мapч. Фолбэк промахов (compute-компакция списка + трассировка прокси-BVH) **продолжает ту же GGX/VNDF-лобу по roughness** (2026-11-27; раньше идеальный `reflect(-v,n)` в fallback возвращал чёткое отражение независимо от шероховатости): on-screen-попадание читает LightBuffer, **оффскрин-попадание шейдится NEE** (proxy_direct_light: emissive + солнце + точечные + hemi — общий модуль proxy_shading.wgsl с GI), промах трассы — **префильтр окружения env_spec** с LOD по шероховатости (Этап 3) | **фаза 3** (roughness-SSR Э2, NEE/небо-фолбэк Э3, Hi-Z/VNDF — план «аналог HDRP» Э1/Э2) |
| 8a | `ssr_accumulate` | Темпоральный накопитель SSR (план «аналог HDRP», Этап 3, 2026-11-24): отдельная ping-pong история от финального TAA — шум стохастического SSR сходится без цветового клампа 3×3 (кламп TAA режет валидную историю на грубом отражении). Накапливается **только дельта отражения** (`reflect − light_buffer`, история `ssr_delta_a/b`): reflect = scene + отражение, и накопление полного кадра давало второй, более слабый TAA без дисокклюзионной валидации — сильнейший шлейф на небе и силуэтах при движении камеры (фикс 2026-11-24). Дельта на небе ≡ 0 (SSR там passthrough) — небесная ветка репроекции не нужна, сцену фильтрует только финальный TAA. Репроекция дельты по velocity поверхности — идиома fs_taa; **история ограничена тремя сэмплами** (2026-11-28): alpha RGBA16F `ssr_delta` хранит N=1..3, `α = max(1/N, speed_rejection)`, быстрое движение ≥16 px сбрасывает N; NaN-guard. **Лёгкий денойз (2026-11-27)**: внутри того же прохода свежая дельта фильтруется 5 тапами (центр ±X ±Y) с edge-stop по глубине, нормали, roughness и object id, радиус 1–3 px по roughness, сила фильтра плавно растёт с rough 0.2 до 0.5 (полированные материалы не получают постоянный blur); те же тапы дают μ/σ для history clamp `μ ± 1.5σ`. Отдельного полноэкранного пасса/RT и тайловой классификации нет; A/B `GRAPHON_SSR_SPATIAL=0` — temporal-only. Fallback использует общий с основным SSR blue-noise тайл; ресет по ключу `ssr_acc_scene_key` (сцена/дебаг-вью/тоглы/размер — камера НЕ в ключе, движение репроецируется). Два таргета: location 0 — дельта (история), location 1 — композит scene + дельта (`ssr_hist_a/b`). Режимы по чекбоксу «Накопление»: вкл — temporal максимум 3 кадра; выкл — однокадровый 3×3-фильтр с variance-adaptive силой и firefly clamp, история не читается. Reset отдаёт текущий кадр уже с пространственным фильтром. Потребители (gi_trace/gi_apply b0, дебаг-вью 48 через composite b13) читают композит ВСЕГДА. Стадия между `ssr` (BVH-фолбэк дописывает reflect) и `gi_trace` | **2026-11-24** |
| 8b | `gi_trace` / `gi_apply` | SSRTGI «полный картофель» (Tiny Glade): 1 косинус-луч на 4×4 пикселей в ¼-разрешении, мапч; попадание в экран — радианс LightBuffer, промах — прямая подсветка точки прокси-попадания (NEE солнца/огней + ambient — зеркало `pathtrace.wgsl`), полный промах — небо; косинус-боссинг в `gi_applied` с физической интенсивностью (шкала webray). **Этап 3 плана «аналог HDRP»: экранный радианс (b0) — НАКОПЛЕННЫЙ SSR** (выход ssr_accumulate; паритетные группы gi_trace/gi_apply по паритету кадра) | **фаза 3** (BVH-фолбэк — фаза 4→5, depth-aware фильтрация — фаза 4; webray-транспорт прокси-ветки — фикс 2026-09-24; накопленный SSR — 2026-11-24) |
| 8b-late | `custom_indirect` | Поздний custom-lighting проход (план «GI/SSR-ноды поздним pass», 2026-11-27): redraw deferred surface-графов с экранными нодами Sample Screen GI / Sample SSR поверх готовых экранных данных кадра. Ранний gbuffer-вариант таких графов — direct-only (ноды = 0, custom_lighting принудительно 1); здесь отдельный fs_gbuffer_late пересчитывает граф с настоящими текстурами: нода GI читает `rt.gi` (¼, сырой irradiance, depth-aware апсемпл), нода SSR — накопленную `ssr_delta` (паритетная группа 3 `bgl_sg_screen_indirect`: gi + ssr_delta + rt.depth). Пишется ТОЛЬКО location 0 = `gi_applied` (Load+replace всего custom-цвета; отдельный одно-выходной entry, пасс и пайплайн имеют один attachment, исходный GBuffer не прикрепляется), глубина read-only LessEqual (Equal отвергнут: требует @invariant на vs, меняющий кадр на части драйверов). Движковой GI/SSR на этих пикселях не гасится — replace затирает его, а сам он служит источником нод (двойного учёта нет). zwrite=false → тест отбрасывает, остаётся ранний direct-only цвет. Скип: PathTrace, material-override, нет late-бакетов. Smoke: screen_indirect_smoke (A/B gi/ssr on/off) | **2026-11-27** |
| 8b-fwd | `forward_lit` | Непрозрачный forward-пасс (2026-11-11): материалы render_path=Forward шейдятся во фрагменте тем же кодом, что deferred (shading.wgsl), поверх `gi_applied` (Load+replace; gbuffer их рисовал masked-заливкой depth/velocity/mask, цветной мусор под ними перекрывается). Глубина read-only LessEqual; световой набор — shadow_vis/ssao/sao/point_atlas/probes (паритет); alpha: cutoff | hashed (Wyman'17). До частиц и тумана — они достаются штатно | **2026-11-11** |
| 8b-mp | `material_passes_post_light` | Pass-list поверх готового света/GI/SSR: gi_applied и цветовые оверлеи; depth read-only, до частиц/тумана. | **2026-12-05** |
| 8c | `particles` | Альфа/аддитивный/SG цвет с depth-test и optional depth-write в независимый `particle_depth_test` (копия opaque), soft/DepthFade читают копию `depth_fade`. Cutout transparent depth пишется в `rt.depth_transparent`, velocity/mask — штатными variant pipelines. Это исключает загрязнение opaque GBuffer depth; SSR/GI остаются по opaque. | **2026-12-14** |
| 8d | `composite_depth_late` | При реально видимых cutout/depth-write particles повторный полноэкранный min-resolve публикует их передний слой в `depth_merged` для DOF, Depth debug и прочих композитных потребителей. | **2026-12-14** |
| 8 | `cloud_trace` | После particles. Трассировка сферического слоя облаков или объёмного сияния до глубины поверхности, восстановление полного размера и репроекция в cloud_resolve. Композицию с чистым небом и воздухом выполняет fog_apply. Там же добавляется радуга с учётом тени у камеры. [Профили и диагностика](SKY_RADIANCE.md#volumetric-clouds). | Объёмные облака |
| 9 | `volumetric_fog` | Независимые Global Fog (exp-профиль + Layer, с tint) и Local Fog (сферы, Box, Baked Volume, Volume Graph). Если активных froxel-источников нет, scatter не запускается, история не читается. `fog_apply` всегда композитит воздух, облака и частицы в `fogged` + reactive R8 `fog_mask`. Сферы сохраняют эмиссивный цвет; Box и поля получают ambient, солнце с CSM и cloud shadow, точечный свет. При интеграции интервал oriented box пересекается с Z-срезом; для полей и динамической кромки до 8 подвыборок внутри пересечения. Volume Graph накладывается отдельно после froxel apply только при Local Fog. Репроекция/EMA и optional variance-guided фильтр относятся к общей сетке. | **Global/Local Fog** |
| 9b | `particles_distortion` | Hot-air частицы: копия `fogged → scene_color`, затем premultiplied distortion в `fogged`. Normal-атлас задаёт XY-смещение, линейная маска и soft-fade — coverage; flow UV и normal strength общие с color. Particle SG получает явный vec2 `distortion` и дополнительный `coverage`: graph/built-in выбирается последовательными runs с per-system SG params offset, глобальный порядок не меняется. Читается только grab-копия, собственный attachment не сэмплируется; forward_scene_color_pyramid повторно копирует результат для стекла. Depth/velocity не пишутся | **2026-12-01** |
| 9c | `material_passes_post_fog` | Pass-list после частиц и тумана: запись `fogged`, до стекла. | **2026-12-05** |
| 9d | `forward_scene_color_pyramid` | Неизменяемый HDR `fogged → scene_color` после fog/distortion/post-fog и mip-downsample `scene_color` и `gi_applied`. Source не совпадает с render attachment прозрачных стадий. При отсутствии стекла стадия пропускается. При opt-in OIT с доказанной независимостью обоих HDR-ресурсов сохраняется mip 0, а старшие уровни достраиваются только при необходимости (до чтения предыдущего кадра). | **2026-12-14** |
| 10 | `forward_transparent` | Единый transparent dispatcher. Если есть хотя бы один Replace/refraction слой, все transparent base-pass инстансы (включая default PBR) разворачиваются в per-instance draw stream и глобально сортируются back-to-front по view depth. Если кадр содержит только SG Alpha/Additive, включается Weighted Blended OIT: RGBA16F `oit_accum` + `oit_reveal` + `oit_additive`, без зависимости от порядка бакетов. Frozen `scene_color` остаётся неизменяемым источником проб. | **2026-12-14** |
| 10a | `forward_refraction` | Совместимая stage-boundary; геометрия refraction уже исполнена внутри глобально сортированного `forward_transparent`, поэтому стадия не делает второй draw и не нарушает interleaved порядок Alpha/Replace. Многослойная физическая refraction остаётся отдельной задачей. | **2026-12-14** |
| 10b | `forward_transparency_resolve` | Fullscreen resolve объединяет sorted `transparency_color` и Weighted OIT accum/reveal/additive в `fogged`, затем layer-weighted deformable motion в `rt.velocity`, до TAA. | **2026-12-14** |
| 10b | `editor_outline` | Оверлей редактора (этап 3): силуэт выделенного объекта инвертированным хуллом (вершины вдоль нормалей +0.045, cull Front) — один дро, `first_instance` = индекс выделения, читает инстанс напрямую из storage (g1b0). Пишет в `fogged` (сглаживается TAA), depth read-only. Материалы инстансов НЕ трогает; `snapshot.selected` | **этап 3 редактора** |
| 11 | `taa` | Temporal AA: джиттер Гальтона, репроекция по velocity/prev_view_proj, клампинг по 3×3 окрестности (после лайтинга, до поста — Flax); дисокклюзионная валидация глубина/нормаль/id против снимков прошлого кадра (та же схема, что у pathtrace — абзац ниже про `pt_depth_hist`). Исключение: hashed-альфа пиксели (бит 30 mask, `MASK_BIT_ALPHA_HASH`; взводится mesh-blend фейдом и hashed Alpha-частицами — та же стохастика покрытия) валидацию проходят релаксированно — их покрытие флипает «выживший/дырка» от джиттера по дизайну, строгая валидация сбрасывала бы историю каждый флип (мерцание силуэта вблизи); историю впитывает кламп 3×3, TAA усредняет покрытие до гладкой альфы. При движении камеры пиксели с `fog_mask > 0.9` используют текущий кадр (reactive), поскольку у плотного тумана собственный параллакс и froxel-история; R11G11B10/стекло/outline на маску не влияют | **фаза 2а/2c; hashed-релаксация — 11-13** |
| 11b | `path_trace` | Path-трассировщик webray-style (два compute-прохода 8×8: `cs_trace` — сэмпл в буфер `pt_sample`, `cs_resolve` — temporal-накопитель; 1 сэмпл/кадр): PCG32, NEE-теневые лучи к солнцу/огням по прокси-BVH, косинус-бонсы, металл-fuzz (`reflect + roughness·rand_unit`), диэлектрик (Снелл + TIR + Шлик, луч изнутри — дальний корень), прогрессивное накопление в `pt_accum` (reset по камере/режиму), HDR-среднее в `pt_display`. Только в режиме `PathTrace` — см. §7 | **фаза 5d** (dielectric/fuzz — фаза 5f) |
| HDR-стек | `shader_post`, `dof`, `bloom`, `exposure`, `lens_flares` | Порядок задаётся в сцене. Post Graph и DoF последовательно обновляют только рабочий цвет post_a/post_b; Bloom (down+up), Exposure и Flares берут пробы цвета на своей позиции. Composite применяет накопленные эффекты. TAA/Dither, Path Trace, ACES, LDR AA/CAS, UI и вывод отделены фиксированными границами. Дефолт для старых сцен совпадает с прежним порядком. | **HDR post chain** |
| 11c | `dof` | DoF v1 (пост-стек Beautify): CoC из глубины (фокус/диапазон — мировые единицы), 16-сэмпловый диск по золотому углу; читает HDR в своей позиции и пишет в следующий post_a/post_b (без блита в TAA). max_coc = 0 — пропуск. GRAPHON_DOF | **этап пост-стека** |
| 11d | `bloom_down` / `bloom_up` | Bloom (Beautify): пирамида 5 даунсемплов ½…1/32 с bright-pass (soft-knee), прогрессивный tent-апсемпл с ре-аддом; композит аддит up0 в HDR до ACES. GRAPHON_BLOOM | **этап пост-стека** |
| 11e | `lens_flares` | ¼-res аддитив: anamorphic (горизонтальный стрейч ярких) + sun flares (ghosts по оси центр—солнце + гало, окклюзия по глубине). GRAPHON_FLARES / GRAPHON_ANAMORPHIC | **этап пост-стека** |
| 11f | `exposure` | Автоэкспозиция (Eye Adaptation): compute 512 проб по HDR на позиции замера → адаптация к key (скорости вверх/вниз, клампы, центральный замер); состояние в storage-буфере, композит читает при post.exposure.x. GRAPHON_AUTOEXPOSURE | **этап пост-стека** |
| 12 | `post_composite` | **Один** фуллскрин-пасс: pixelate → (CA + bloom + flares адд) → ACES → грейд (sat/contrast/temp) → Purkinje/Daltonize → NV/thermal → стабильное зерно → виньетка → полосы → пульс маски → рамка; автоэкспозиция вместо ручной exposure. Он же — debug views (Bloom = mode 19). Ручная настройка — PostParams (env GRAPHON_CA/GRAIN/PIXELATE/BANDS/NV/THERMAL/FRAME/GRADE-семейство) | **фаза 1/2 + пост-стек Beautify** |
| 12b | `godrays` (в `volumetric_fog`) | Тень фрокселя — 8 сэмплов CSM с хэш-джиттером ±1.5 текселя (интерливинг по кадру, TAA глушит шум) — мягкие шахты; post.godrays.x множит солнечный инскаттер. Legacy-сферы дают независимый от света цвет, Box и Baked Volume участвуют в освещаемом рассеянии вместе с глобальным профилем; сумма экстинкции учитывает все включённые источники | **этап пост-стека** |
| 12c | `dlaa_edge` + `dlaa_fuse` | DLAA (Directionally Localized AA, порт GShade DLAA.fx): префильтр с силой края в альфе → короткое+длинное ребро, направленный бленд. Гейт world.dlaa_enabled (сила 0); знак < 0 — debug-маска. GRAPHON_DLAA/DLAA_DEBUG/DLAA_STRENGTH | **этап пост-стека** |
| 12d | `smaa_edge` + `smaa_weights` + `smaa_blend` | SMAA 1x (Subpixel Morphological AA, порт SMAA.h v2.8): luma edge detection (LCA ×2) → рёбра; площади паттернов по area/search LUT (диагонали, corner rounding) → веса; neighborhood blending → `smaa_output` (CAS читает его вместо intermediate). Пресет Ultra (порог 0.05, поиск 32/16); не-каноническая сила бленда 0..2 (1 = каноника). Гейт world.smaa_enabled (порог 0); знак < 0 — debug-весов. GRAPHON_SMAA/SMAA_DEBUG/SMAA_THRESHOLD/SMAA_STRENGTH | **этап пост-стека** |
| 13 | `cas_sharpen` | Contrast Adaptive Sharpening (Flax); при апскейле в ноль — шарпит RCAS после EASU | **фаза 3** (FSR-связка — фаза 5) |
| 13b | `ui_overlay` | Игровой UI (спайк Этапа 0, docs/ui.md): тестовые квады → `ui overlay` (sRGB8, полный размер); финальный блит сэмплит как `ui_tex` и блендит premultiplied **до** egui-оверлея (игровой UI под интерфейсом редактора в PIE); кадр фото без UI | **Этап 0 UI** |
| 14 | `blit_to_swapchain` | Вывод в свопчейн; при scale<1 — FSR 1.0: EASU в `upscaled` полного размера + RCAS в вывод | **фаза 1** (FSR — фаза 5) |

**Глобальные Post-материалы сцены.** Одна и та же цепочка действует для всех камер сцены. Позиция задаётся в `.gsg`: `before-taa` читает линейный HDR после тумана и прозрачности, пишет в `post_a/b` до temporal resolve; `hdr-stack` (по умолчанию) работает в переставляемой HDR-группе до ACES; `before-final-aa` получает уже закодированный для дисплея цвет из композита, до DLAA/SMAA/CAS. После TAA ни один эффект не пишет в history. Порядок внутри позиции берётся из списка сцены, параметры привязаны к исходному слоту. Изменение валидной цепочки `before-taa` сбрасывает только цветовую историю TAA/Dither; Sky SceneColor в этот кадр не получает старый результат. На входе `before-taa` восстановленное Dither Coverage ещё недоступно (нейтральное значение). Подробности: [Global Post Stack](GLOBAL_POST_STACK.md).

**Локальные пост-вольюмы (UE PostProcessVolume):** нода `kind: post_volume` в
.ges — бокс-зона (масштаб = размеры) или `unbound`, с sparse-оверрайдами
`settings` (имена = поля PostParams) и семантикой UE (`priority`,
`blend_radius` — линейный фоллау за границей, `blend_weight`). Блендинг —
CPU-сторона extract (`World::blend_post_volumes`): волюмы с весом > 0 лерпят
переопределённые поля в снапшот по возрастанию priority ДО render-тоглов
(выключатель эффекта сильнее волюма). Пассы не тронуты — эффект всегда один,
блендятся значения, не изображения.

Дорожная карта вставок: froxel-туман и SSR — после `sky` (фаза 2b/3); Material Mask —
в GBuffer (фаза 2b); velocity RG16F — при появлении движущихся объектов (TAA фазы 2
сейчас реконструирует движение по prev_view_proj — камерныйMotion).

## 5. Раскладка GBuffer (целевая)

| Слот | Буфер | Формат | Содержимое |
|---|---|---|---|
| MRT0 | **LightBuffer** | RGBA16F / R11G11B10 | финальный HDR-цвет: emissive/небо пишутся уже в `gbuffer`, свет копится аддитивно (Flax). Формат — рантайм-выбор (`gbuffer::light_buffer_format`, init до первого Renderer): R11G11B10 (4 Б/пкс) при поддержке адаптером render+blend+filter, иначе RGBA16F. Тот же формат носят fogged, TAA ping-pong, пост-ping-pong, блум-пирамида, SSR-цепочка; альфа не используется (аддитивный свет пишет RGB-only) |
| MRT1 | GBuffer0 | RGBA8 | RGB альбедо, A — резерв (1.0; запечённый AO). В режимах нормалей 1/2 канал A занят шероховатостью |
| MRT2 | GBuffer1 | RGBA8 / RG16F / RGB10A2 | нормаль (view-space), кодировка по режиму `NormalsMode` (настройка редактора, common.wgsl `frame.normals.x`): 0 — oct RG8 + дизер ±½LSB (~0.9°); 1 — oct RG16**F**loat (~0.05°; **дефолт**; Rg16Unorm нельзя — не renderable в wgpu); 2 — XYZ·0.5+0.5 10 бит/канал RGB10A2Unorm (~0.36°). В режиме 0: B шероховатость, A — 1.0; в режимах 1/2 своего канала под шероховатость нет (у Rg16 нет b/a, у RGB10A2 канал b занят z) — она пишется в GBuffer0.A |
| MRT3 | GBuffer2 | RGBA8 | R металличность, G политика SSR (0.04 — по старому умолчанию, 1.0 — opt-out; F0 вычисляется из R и альбедо), B shading model: 0 — стандарт, 1 — кастомный прямой свет графа, 2 — без GI (SG12; RGBA8 unorm хранит [0,1] — код ×0.5), A — просвечивание листвы (маска SSS → backlight-термин light.wgsl) |
| Depth | — | D32F | глубина |
| Velocity | **RG16F (вкл. с 2c)** | NDC-дельта (текущий − прошлый клип) для TAA/SSR движущихся объектов; у скиннинга прошлая позиция считается отдельной палитрой костей прошлого кадра по `object_id` (первый кадр/сброс — текущая поза) | **фаза 2c** |
| Material Mask | **R32U (2c)** | бит 0 — поверхность помечена декалью; потребитель — пульс аномалий в композите (Unigine: юзерские биты) | **фаза 2** |
| (фаза 2) | Material Mask | R32U | юзерские биты для пост-эффектов (Unigine) |

Константа раскладки живёт в коде: `graphon_render::gbuffer::gbuffer_formats(NormalsMode)`
(тест сверяет дефолтный режим с этой таблицей). Смена режима в рантайме —
`FrameResources::ensure_gbuffer_normals_mode` (ребилд gbuffer1, семейства
пайплайнов и SG-кешей; шейдеры не перекомпилируются — декод/кодировка
ветвятся по `frame.normals.x` в хелперах common.wgsl: `g1_normal`,
`g1_normal_world`, `g1_rough`, `pack_gbuffer1`). В игре режим константен.

### Вывод: 10-битный свопчейн и ручной sRGB (2026-11-16)

Формат свопчейна — настройка «Мир → Синхронизация и вывод → Вывод»
(`graphon_gfx::OutputDepth`, `pick_output_format`): Auto/10 бит берут
`Rgb10a2Unorm`, если он есть в capabilities поверхности, иначе фолбэк
8-битный sRGB. У `Rgb10a2Unorm` нет sRGB-варианта, поэтому гамма-контракт
LDR-цепочки перенесён в шейдеры (common.wgsl `srgb_encode`/`srgb_decode`):
`intermediate`/`smaa_output`/`sharpened`/`upscaled` создаются в НЕ-sRGB
формате (`resources::ldr_format_of` — Rgb10a2Unorm либо парный Unorm 8-бит),
писатели кодируют перед store, читатели декодируют после sample (composite,
dlaa, smaa, cas, easu, downsample). Финальный блит (`fs_blit`/`fs_rcas`)
блендит egui-оверлей (отдельная sRGB8-текстура — egui-wgpu принимает только
sRGB8) и кодирует по флагу `frame.output.x`: 1 — ручной encode (не-sRGB
свопчейн), 0 — отдаёт линейное (аппаратный sRGB-view кодирует сам).
`frame.output.y` — кадр фото: бленд оверлея подавлен (чистые фототесты).
`frame.output.z` — порог roughness SSR/BVH-трассировки (выше — только
окружение/пробы), `frame.output.w` — резерв.
Это 10-битный SDR (sRGB), не HDR10/PQ — цветовое пространство свопчейна
wgpu менять не умеет.

### Декали (этап 50)

CPU определяет консервативный экранный прямоугольник объёма. При
пересечении near plane используется весь экран; фрагментный шейдер читает
глубину сцены и восстанавливает мировую позицию с точной обратной матрицей
кадра (включая TAA jitter). Пиксели фона, за пределами локального бокса и
обратные поверхности отсекаются. UV = локальные XZ, локальная Y — нормаль
проектора. Плавное угловое затухание уменьшает растяжение на боковых
поверхностях.

Пасс копирует GBuffer0/1/2 и Material Mask; шейдер смешивает включённые
PBR-каналы с исходными по непрозрачности (альфа текстуры либо радиальная
маска × alpha × угловое затухание). Нормали смешиваются в декодированном
пространстве и заново упаковываются с учётом normals_mode. Material Mask
сохраняет исходные биты и выставляет бит 0. Depth, velocity и LightBuffer
не изменяются. Текстуры выбираются по логическим ID Color/Data через
[таблицу физических пулов](NATIVE_GPU_TEXTURE_SAMPLING.md). ID 0 означает отсутствие текстуры. Материал — ассет .gdm без смены формата.

Записи едут одним storage-буфером: 256 записей по 240 Б, страницы параметров,
далее по 256-битной маске кандидатов на экранный тайл 32×32. CPU строит маски по
консервативной проекции боксов точной матрицей кадра; при пересечении
near plane кандидат попадает во все тайлы. Один instanced draw (6 вершин
на тайл), пустые тайлы не растеризуются. Фрагмент читает исходный GBuffer
один раз, последовательно смешивает кандидатов в порядке snapshot
(от дальних к ближним) и записывает накопленный результат один раз.
Выключенный канал сохраняет вклад предыдущих декалей; angle fade использует
исходную нормаль поверхности, а normal map — текущую накопленную нормаль.
Повторного копирования GBuffer и промежуточного квантования нет.
Decal Domain: необязательный shader в .gdm ссылается на .gsg класса Decal.
Графы компилируются в функции единого тайлового шейдера, выбираются по ID
внутри последовательного накопления; legacy-декали смешиваются в том же порядке.
Ошибочный граф использует фиксированный материал. Параметры графа передаются
через страницы storage-буфера. Velocity копируется вместе с GBuffer;
движение проектора вычисляется по предыдущей матрице стабильного ID и
смешивается по alpha в порядке декалей. Первый кадр, статичные и вновь
появившиеся декали наследуют velocity принимающей геометрии. TAA отклоняет
историю при изменении бита покрытия декалью. AO и emissive декали не пишут;
отдельный рендер-проход для графа не создаётся.

## 6. Draw-листы и сортировка

| Лист | Сортировка | Зачем |
|---|---|---|
| `Opaque` | front-to-back по дистанции | ранний z-reject; с фазы 5 порядок задаёт GPU-компакция куллинга (CPU-сортировка снята) |
| `Decals` | CPU-фрустум-кулл (плоскости cs_cull), затем от дальних к ближним — ближняя смешивается последней (тайловый фрагмент накапливает все слои) | 50d |
| `Forward` | по материалу, затем дистанция | минимум переключений PSO |
| `Transparent` | **back-to-front** по дистанции | корректный блендинг |
| `ShadowCascade(n)` | по каскаду | переиспользование маркеров |

Детерминизм: при равенстве ключей — стабильный порядок по `mesh` (тест).

## 7. Debug view modes (с первого дня)

Режимы СГРУППИРОВАНЫ по стадиям конвейера (`DebugView`/`DebugCategory`,
crates/graphon_render/src/debug_view.rs). Навигация в приложении:
`Tab` — следующий режим ГРУППЫ, `Shift+Tab` — предыдущий, `B` — следующая
группа (первый режим), `H` — печать полной таблицы групп/режимов в лог.
Заголовок окна показывает `[группа N/5 · имя позиция m/M] режим mode K` плюс
флаги эффектов (тени/непрямое/стекло) — состояние кадра видно целиком.
Режимы не рендерят HUD: единственные каналы — заголовок окна и лог.

Непрямое освещение переключается ОДНИМ состоянием `GiMode` (world.rs):
`G` циклит `webray → SSRTGI → выкл`. Раньше это были два независимых флага,
и «оба выключены» было недостижимо, а заголовок показывал «GI: вкл» даже при
активном webray (читал сырое поле, тогда как extract его уже гасил) — теперь
источник правды один, а рендер получает привычные два bool-флага снапшота
(`indirect_enabled` / `gi_enabled`), выведенные из `GiMode`. Оффлайн:
`GRAPHON_GI_MODE=webray|ssrtgi|off` (парные `GRAPHON_INDIRECT=0` /
`GRAPHON_GI=0` сохранены как совместимость, «оба нуля» = выкл).

Номер режима (`DebugView::mode()`) — это индекс в `frame.params.y`, который
разбирает композит; он задан РЯДОМ с вариантами enum (раньше таблица
«вариант → номер» дублировалась в stage.rs и могла разойтись — теперь это
закрыто тестами `modes_are_unique_and_dense` и
`frame_uniform_params_y_is_debug_mode`). Нумерация — append-only (номер =
id ветки композита, группы задают порядок Tab/B): выбор — дропдаун в верхней
панели (этап 34a) или Tab/Shift+Tab внутри группы, B — группа, H — таблица.

| Группа | Режимы (mode) |
|---|---|
| Кадр | `final` (0), `unlit` (1), `light_buffer` (2), `ssao` (3), `sao` (46) — второй AO (GShade SAO), `velocity` (4), `material_mask` (5), `pixel_validation` (23) — NaN/Inf красный, <0 зелёный; `false_color` (24) — люминанс → jet |
| Геометрия | `depth` (6), `normals` (7), `metal_f0` (8), `roughness` (20) — g1_rough (GBuffer1.b в режиме RGBA8, GBuffer0.a в RG16/RGB10A2); `specular_f0` (21) — mix(0.04, albedo, metal); `world_pos` (22) — fract(позиция); с 34f — override из интерполированного вариинга (глубинная реконструкция давала швы, ползущие при движении камеры) |
| Тени | `shadow_vis` (9) — накопленное поле (0 = тень, 1 = свет); `shadow_cascades` (10) — k→цвет × затенённость |
| GI (SSRTGI) | `gi` (11) — тонмап ¼-иррадианса; `gi_hits` (12) — класс попадания (зелёный = экран, синий = прокси-BVH, красный = небо), тепловой оттенок = дистанция; `gi_rays` (13) — направления косинус-лучей как нормали; `gi_scene` (14) — сырой радианс попадания (Рейнхард), светлячки и экранность; `gi_indirect` (15) — изолированный вклад GI после фильтра апсемпла (×2); `gi_raw` (16) — без 3×3-фильтра (A/B «что даёт фильтр») |
| Трассировка (webray) | `indirect` (17) — изолированное непрямое (MC-накопление); `path_trace` (18) — эталон светопередачи |
| Пост | `bloom` (19) — пирамида up0 |
| Производительность | `depth_pyramid` (25) — мип 3 пирамиды (стадия `depth_pyramid` после decals, только в этом режиме); `light_complexity` (26) — счёт источников с вкладом (/8), свет-стадии скипнуты; `wireframe` (31) — рёбра мешей (edge-буферы, скрытые линии отсечены глубиной); `overdraw_opaque` (32) / `overdraw_transparent` (33) — счёт растровых слоёв 1/32 аддитивно, jet-шкала |
| Материал (34c, аналог Material Override Unity) | `normal_world` (27), `normal_tangent` (28) — TBN из экранных производных; `texcoord0` (29) — шахматка UV; `emission` (30) — альбедо × фактор; геометрию рисует debug_override-пайплайн gbuffer-пасса, атрибут прямо в LightBuffer |
| Пространства (34f, аналог Transform Space UNIGINE) | `pos_cam_world` (34), `pos_view` (36), `pos_abs_world` (37, дублирует `world_pos`) — fract(позиция в СК); `pos_object` (35) — fract(локальная позиция вершины); `tangent_basis` (38) — котангент-базис SG7b, канал = выравнивание оси по мировой диагонали (R = X тангента, G = Y битангента, B = Z нормали); все пять — override-режимы как 27–30: позиция из интерполированного вариинга (без швов реконструкции глубины), локальная позиция и TBN в композите недоступны |

`gi_hits/gi_rays/gi_scene` пишут визуализацию прямо в ¼-буфер gi_trace,
`gi_indirect/gi_raw` — в gi_applied (полное разрешение, gi_apply); композит
показывает их как есть. Оффлайн: `GRAPHON_WARMUP=N` прогревает TAA перед
снимком, а накопительные режимы (`path_trace`, `indirect` —
`DebugView::is_accumulating`) копят `GRAPHON_PT_FRAMES` кадров (иначе кадр
снимается несошедшимся). Дубли `gbuffer0`/`gbuffer1` (дословно повторяли
`unlit`/`normals`) удалены, `gbuffer2` переименован в `metal_f0`.

### Temporal-накопитель webray (фаза 5g, структура Unigine)

У webray-трассировщика СВОЙ временной фильтр — как у Unigine, где «каждый
эффект имеет собственную стадию TAA» (SSRTGI/SSGI/SSR у них со своим TAA,
а динамические отражения рендерятся «missing TAA»). Устройство (два прохода
в `pathtrace.wgsl`):

1. `cs_trace` — 1 сэмпл на пиксель за кадр в буфер `pt_sample` (это может
   быть камерный луч в режиме `path_trace` либо однобонсовое непрямое от
   GBuffer-приёмника в остальных режимах);
2. `cs_resolve` — накопитель: репроекция истории по velocity (для неба и
   пикселей без velocity — по `frame.prev_view_proj`), ЧТЕНИЕ истории по
   репроецированному пикселю, валидация (information lost), EMA с капом.

История — два буфера `pt_accum_a/b` (ping-pong): кадр читает историю из
одного и пишет результат в другой, поэтому история всегда ровно одного
кадра давности и репроекция по скорости за кадр согласована.

Параметры (`frame.pt_temporal`, значения-ориентиры Unigine 2.22):
`max_frames` — кап истории (`render_indirect_diffuse_temporal_filtering_frame_count`
= 50 у Unigine; здесь 1000, потому что у нас накапливается СЫРОЙ радианс без
денойза и клампа, и окно 50 срезало сходимость статики — A/B давал 11%
расхождения с прежним неограниченным счётчиком);
`depth_threshold` = 0.1 (`render_taa_information_lost_depth_threshold`);
`velocity_px` = 2 px (`Frames By Velocity`: быстрый пиксель получает короткое
окно 4 кадра вместо капа — история с длинным окном при движении камеры
«застывает», старые сэмплы из прошлых поз не дают адаптироваться);
`.w` = `PT_TEMPORAL_OUTLIER_K` — порог детектора смены распределения
(выключен, см. ниже).

Отличия от Unigine, зафиксированные сознательно:
- **Цветовой кламп окрестности не делается.** У Unigine он опирается на
  пространственно отфильтрованный (denoise) свежий кадр; у нас свежий кадр —
  1 сэмпл, т.е. шум. Кламп к шумному диапазону смещает матожидание
  (`E[clamp(X)] ≠ E[X]`): A/B статики давал 12.6% RMSE при том же шуме.
  Ghosting вместо клампа ловит валидация (разрыв класса «небо/геометрия»,
  глубина прошлого кадра, допуск, растущий со скоростью пикселя, границы
  экрана). Цена: движение ИСТОЧНИКА света по статичной поверхности
  валидацией по глубине не ловится в принципе — движущиеся огни оставляют
  временной шлейф длиной в кап истории (заметно в `indirect` при
  `GRAPHON_PT_SWEEP=1`).
- **Детектор смены распределения (SVGF-style) реализован, но выключен
  (pt_temporal.w = 0).** Вместо клампа значения — детектор смены
  распределения: второй момент E[X²] копится в ping-pong буферах `pt_sq_a/b`
  тем же EMA-весом, что и среднее; свежий сэмпл, отклонившийся от среднего
  истории больше чем на `k·σ_h` PT_OUTLIER_STREAK (3) кадров подряд,
  укорачивает окно до PT_FAST_FRAMES — EMA быстро забывает источник, а
  статика (шум независим между кадрами) сходится unbiased. Измерение
  отвергло его как лекарство от шлейфа движущихся огней: тот — сдвиг
  ~1·σ_h на фоне файлфлай-хвостов 1-spp Монте-Карло. Пространственный
  вариант (3×3-окрестность с albedo-весами, σ_n/√n) рвал статические
  границы теней уже при k=4 (асимметричная смесь тапов на ступенчатом
  разрыве радианса того же albedo даёт сдвиг до ~2.9·σ_n — конфликт с
  чувствительностью неустраним никаким k; пол статики: hf 26 → 55, RMSE
  ON/OFF 0.75 → 8.1). Временный вариант корректен для статики (серия из 3
  нарушений защищает от файлов-флаев), но шлейф огня пропускает при любом
  безопасном k. Разделить сдвиг ~1σ и шум без пространственного ДЕНОЙЗА
  свежего кадра — слоя Unigine ПЕРЕД temporal-фильтром — статистически
  невозможно. **Фаза 5h добавила этот слой, и детектор включён** (см.
  следующий подраздел).
- **Валидация глубины — по глубине ПРОШЛОГО кадра, и не «в лоб».** История
  репроецируется в пиксель `prev_px`; её глубиной честно является глубина
  прошлого кадра в этой точке — снимок `g_depth` в текстуру `pt_depth_hist`
  делается в конце кадра (passes/pathtrace.rs). Сравнение с ТЕКУЩИМ кадром
  (как было до верификации 5g) не ловит дисокклюзию за движущимся объектом:
  фон за ним уже «виден», проверка всегда проходит — за прыгающим кубом
  жил шлейф-призрак. А «в лоб» сравнивать нельзя всё равно: репроекция
  дрожания TAA попадает на соседний пиксель, на склоне его глубина законно
  отличается на десятки процентов (наивный порог 0.1 шумил на полу под
  скользящим углом) — поэтому допуск растёт со скоростью пикселя, а небо
  выделено отдельным классом (смена класса = разрыв).
- **В режиме `path_trace` движение камеры по-прежнему сбрасывает
  накопитель.** Там накапливается зависящее от камеры значение (радианс
  вдоль луча камеры) — усреднять его между ракурсами физически неверно
  (это смаз, а не денойз). Temporal работает для непрямого освещения
  (`indirect`), где накапливается ИРРАДИАНС приёмника — величина, от
  ракурса не зависящая.

### Пространственный денойз à-trous + SVGF-полировка (фаза 5h, порядок Unigine «денойз → temporal»)

Недостающий слой Unigine, без которого σ-детектор истории и цветовой кламп
не работают на сыром 1-spp шуме. Два ядра в модуле pathtrace.wgsl:

- `cs_filter` (этап A, между cs_trace и cs_resolve): 4 итерации edge-avoiding
  à-trous (Dammertz 2010) шагами 1/2/4/8 — радиус ≈15 px при ~25 чтениях на
  пиксель;
- `cs_filter_display` (этап B, после cs_resolve): 2 итерации шагами 4/8 над
  накопителем (pt_display → pol_a → pol_b) — дочищает остаточный шум;
  composite (modes 17/18) и indirect_apply читают pol_b вместо pt_display
  по флагу `frame.shadows.w`.

Ключевые решения, проверенные метриками:

- **Фильтруется ТЕРМ = радианс / albedo, результат ремодулируется на albedo
  центра.** Альбедо-края (шахматка) остаются резкими по построению, а шум
  смешивается через альбедо-границу (терм с обеих сторон одинаков).
- **Цветовой edge-stop variance-guided (SVGF):** `w = exp(−|Δтерм|/(σ²+ε))`,
  σ² из накопленных моментов истории того же паритета (E[X²]−μ² в единицах
  терма). Шумный пиксель фильтруется на всю ширину ядра, сошедшийся (σ²→0)
  не смешивается ни с кем. Первая версия этапа A с фиксированным слабым
  весом (×1) давала подмешивание градиентов освещённости (−5% яркости грани
  куба к OFF-эталону, hf 12.8) — variance-ядро сжало bias до −2% и hf до 3.2.
  Жёсткий вес (×10) вырождал фильтр в identity (20.5 против 20.7 OFF).
- **Термы клампятся коленом 6.0** (как KNEE_CEILING gi_trace): файлфлай-хвост
  не тащится соседями.
- Гейт: `frame.shadows.w` (флаг денойза), `frame.pt_temporal.w` = число сигм
  детектора — активен ТОЛЬКО с денойзом (см. отличия выше). Шаги итераций —
  константный uniform-буфер (7 слотов по 256 Б, статические оффсеты); группы
  фильтра паритетны (σ читает accum/sq того же паритета, что и resolve).

Измерение (same-build A/B, `artifacts/ptfilter/`; камера сцены статична с
этапа 8a редактора — свип двигает огни/прыгуна, `GRAPHON_SETTLE=127` строит
эталон финального состояния свипа тем же ракурсом; шум = средний |лапласиан|
грани куба 80×60):

| Метрика | OFF | этап A | этап B |
|---|---|---|---|
| hf, f16 (раннее накопление) | 71.0 | 21.2 | **10.2** |
| hf, f512 (сошёлся) | 20.1 | 12.8 | **3.2** |
| bias грани (яркость к OFF) | — | −5.3% | **−2.1%** |
| фликер 512/513 (RMSE) | — | 0.75 | **0.73** |
| шлейф огня свипа (RMSE к эталону позы) | 24.6 | 22.5 | **17.3** |

Шлейф визуально мягкий и короткий, шахматка и тени резкие. Переключение:
`R` в приложении, `GRAPHON_PT_DENOISE=0` в скриншот-бине.

Проверка (детерминированный A/B, env `GRAPHON_PT_SWEEP=1` — камера едет,
снапшот пересобирается каждый кадр): в движении непрямое с temporal ближе
к сошедшемуся эталону той же позы, чем без него (RMSE 0.086 против 0.093);
`path_trace` в движении совпадает с прежним поведением (0.0945 = 0.0945);
на статике оба режима сходятся к одному кадру (расхождение ≈0.25%).
Выключение: `Y` в приложении, `GRAPHON_PT_TEMPORAL=0` в скриншот-бине —
возврат к прежнему «накопление на месте + сброс по движению камеры».

Аудит 5g (артефакты `artifacts/ptttaa_check/`, метрики —
`cargo run -p graphon_app --bin ptmetrics`): шум статики падает по √N
(высокочастотный шум грани куба: 136 → 20 (512 кадр) → 10.5 (2048), отношения
соседних октав 0.71 ≈ 1/√2); фликера ping-pong нет (кадры 512/513 — RMSE
0.67, один лишний сэмпл); статика temporal ON ≡ OFF (RMSE 0.1); в режиме
`path_trace` свип ON и OFF побитово совпадают (политика сброса от камеры);
сошедшийся эталон финальной позы свипа: непрямое с temporal ближе к истине,
чем без (RMSE 29.5 против 33.5 в 8-битных единицах дисплея). Найденный
аудитом шлейф за прыгающим кубом устранён валидацией по глубине прошлого
кадра (см. отличия выше); шлейф движущихся ОГНЕЙ остаётся сознательной
ценой отказа от клампа.

`path_trace` (mode 18, фаза 5d/5f) — эталон светопередачи в духе
[webray](https://github.com/BLaZeKiLL/webray): compute-кернел трассирует
прокси-BVH (сферы/OBB/пол-шахматка), свет — NEE-теневые лучи к солнцу и
точечным огням + косинус-бонсы, металл с fuzz (`reflect + roughness·rand_unit`),
диэлектрик (Снелл + TIR + Шлик; зеркало CPU-эталона `pathtrace.rs`), RNG —
PCG32 webray. Прогрессивное накопление: пока камера неподвижна, кадр
дозирается по сэмплу за кадр (reset при движении камеры и входе в режим;
анимация объектов НЕ сбрасывает — движущиеся объекты оставляют «призраки»).
Тонмаппинг тот же, что у final — кадр сравним с финалом и `artifacts/reference.png`.
Оффлайн-дамп: `phase1_path_trace.png`.

`V` — глубокие дебаги теней light.wgsl (misc.w): выкл → видимость сырого
марча → каскадный z → uv/каскад → изоляция (каскады = матрица камеры).
Оффлайн-диагностика — `shadow_probe` (env `GRAPHON_SHADOW_DEBUG`,
`GRAPHON_TOPDOWN`).

`C` — проба координат в заголовке окна (`graphon_app/probe.rs`): точка под
курсором (при захваченной камере — в центре экрана, «прицел») во всех
пространствах конвейера — `world`, `absolute world` (без иерархии/origin-shift
пока совпадает с world), `object` (локаль инстанса), `screen` (пиксель,
обратная проверка трансформов) и `clip` (NDC: x,y ∈ [-1,1], z ∈ [0,1]).
CPU-рейкаст по тем же треугольникам, что рисует opaque-пасс, — world-точка
обязана совпасть с картинкой; `[N]` — индекс инстанса.

Интерактивный фототест теней (оконный режим): `стрелки` — дискретный сдвиг
камеры 0.5 юнита, `N` — тени вкл/выкл (shadows в Frame-uniform гасит только
shadow-фактор, свет тот же), `Space` — пауза анимаций, `P` — фото в
`artifacts/photo_manual_NN.png`, `T` — авто-серия: тень вкл → выкл → сдвиги
вперёд/назад/влево/вправо по 0.5 с фото после каждого (~40 кадров TAA-паузы
перед снимком, камера возвращается сама). Что смотреть: пара вкл/выкл
различается только тенью; на сдвигах тень прижата к кубу — не плывёт, не
мигает, не пропадает.

## 8. Фазы

- **Фаза 0 — ЗАКРЫТА**: каркас — окно, стадии в порядке, draw-листы с
  сортировкой и тестами, blit-шейдер, debug view enum, лог стадий.
- **Фаза 1 — ЗАКРЫТА**: настоящие `gbuffer`+`deferred_light` на процедурной
  тест-сцене (плоскость/куб/сферы, PBR-материалы, движущийся точечный свет),
  CSM 4×PCF с тексель-снаппингом, композит-пасс (ACES-fit, виньетка),
  рабочие debug views, offscreen-скриншот-бин для проверки без окна.
- **Фаза 2 — ЗАКРЫТА**: SSAO (16-tap, питает ambient) и TAA (Гальтон,
  репроекция, клампинг 3×3, ping-pong); velocity RG16F + TAA по velocity
  (прыгающий куб); декали с roughness и мокрыми нормалями; Material Mask
  R32U (биты от декалей, потребитель — пульс аномалий). Кубмапа-небо
  срезана: имеет смысл только с контент-пайплайном.
- **Фаза 3 — ЗАКРЫТА**: CAS (AMD), SSR (мапч + бинарный рефайн + френель),
  кластеризация света 16³ (кап 8→32 огней, приём Bevy), SSRTGI
  «картофельный» (1 луч/4×4 в ¼-res, косинус-боссинг, шум вращается по
  кадру — дожимает TAA), апскейл. Срезано: SSR-temporal (детерминированный
  марш, шум копит основной TAA).
- **Фаза 4 — ЗАКРЫТА**: reference path tracer (CPU-эталон,
  `cargo run -r -p graphon_app --bin pathtrace`); рендер-поток (surface
  рождается на главном потоке, GPU-цикл в воркере, канал owned-заданий);
  depth-aware фильтрация GI-апсемпла (билатераль по глубине — против
  протечек через силуэты); Catmull-Rom апскейл (дефолт Flax; при нативе —
  билинейка); GI-фолбэк для промахов мимо экрана (аналитические прокси —
  земля/сферы/OBB — в storage-буфере, попадание проецируется на экран за
  радиансом). Пометка: апсемплер можно усилить — FSR 1.0 (EASU+RCAS) или
  гибрид CR+негативный LOD; текущий CR закрывает потребности при
  scale ≥ 0.5.
- **Фаза 5 — ЗАКРЫТА**: GPU-driven батчи — инстансы в storage-буфере (кап
  64→4096), compute-куллинг по фрустуму с компакцией в per-mesh списки
  (динамические offset'ы биндинга), indirect-дро в gbuffer; тени — все
  инстансы прямым дро (кастеры за кадром). FSR 1.0 (EASU+RCAS, порт
  ffx_fsr1.h) вместо Catmull-Rom: EASU в таргет полного размера, RCAS
  шарпит в разрешении дисплея; CAS остаётся для натива. BVH (median split,
  CPU) над прокси GI-фолбэка вместо плоского списка — обход стеком в
  gi_trace, буфер растёт по требованию. Стресс-сцена `GRAPHON_ROCKS=N`
  (поле камней): 1500 инстансов ≈ 64–99 fps на RTX 4070 Ti (натив ~100).
  Попутно: debug-ветка GI в композите (mode 11). Срезано: GPU-сортировка
  opaque (куллинг важнее порядка); ассет-пайплайн и кубмапа неба — за
  контент-пайплайном (см. ниже).
- **Фаза 5b — ЗАКРЫТА**: мягкие тени Tiny Glade (GPC 2024) вместо 4-tap
  PCF. Экранный блокер-поиск в поле глубин атласа (атлас 2048²→4096²):
  дуэт «линейный+point» против acne, диск 12 тапов радиуса ∝ зазору
  приёмник-блокер (контактное затвердевание), джиттер вращается по кадру.
  Стабильная сетка CSM не зависит от TAA: каждый срез вписан в сферу по не-джиттеренной проекции камеры, поэтому её поворот не меняет размер теневого текселя. Центр ортографического каскада округляется в light-space по X/Y/Z к мировой сетке каскада; запас удерживает исходное покрытие кастеров, а следующий тайл включает зону смешивания. Разрешение, FOV и границы каскадов могут менять размер сетки. У PCSS без действующей истории ориентация выборок остаётся привязана к миру, без вращения от времени.
  Нормальное смещение CSM и поправка глубины по площади PCF используют геометрическую плоскость приёмника, не интерполированную нормаль освещения. Экранный проход восстанавливает её по ближайшим по глубине соседям (на силуэте или вырожденном участке доступен прежний fallback); нода Shader Graph `ShadowAtten` берёт производные мировой позиции текущего фрагмента. Явно изменённые позиция или нормаль запроса сохраняются. У скользящего света ограничиваем экстраполяцию глубины примерно десятью теневыми текселями на шаг. Нормальное смещение задаёт допустимый предел коррекции для каждой выборки: нельзя добавить новое самозатенение на той же плоскости. Это ограничение действует и на выборки поиска блокера PCSS; расчёт ширины полутени по физическому зазору сохранён.
  Отдельный теневой TAA (стадия `shadow_taa`, R8 ping-pong): репроекция по
  prev_view_proj, кламп к min/max 3×3, история 0.15; лайт-пасс читает
  свежее поле одной выборкой. Нюанс реализации: марч от приёмника
  shadow map вырождается (первые поверхности всегда освещены), поэтому
  приёмник берётся из экранной глубины — «статистика в shadow-map
  пространстве» из доклада заменена экранным dedicated-аккумулятором
  (приём Unigine). 1508 инстансов ≈ 92–96 fps (RTX 4070 Ti).
- **Фаза 5c — ЗАКРЫТА**: дожим Tiny Glade §9. (1) Фильтр GI: радиус
  ядра ∝ roughness (BRDF-lobe-проекция), рёбра — по нормали и SSAO;
  AO примешивается к непрямому свету (гид: плотный стабильный окклюдер
  дополняет слепой к мелочи 1-луч). (2) SSR: маска промахов вторым MRT,
  compute-компакция в список (атомарный счётчик), BVH-трасса промахов по
  прокси сцены, результат — storage-записью в reflect; тяжелее — только
  потокам-промахам. effect_stack юзерских пост-FX (Bevy) остаётся в
  фазе 6.
- **Фаза 6 (кандидат): ассет-пайплайн и кубмапа неба (блокер снят только
  контент-пайплайном), per-cascade куллинг теней, GPU-сортировка opaque
  (bitonic по мешу), FSR при «динамическом» разрешении, effect_stack
  юзерских пост-FX (Bevy).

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
| Shadow TAA (отдельный накопитель, репроекция + кламп 3×3) | Tiny Glade (GPC 2024), фаза 5b |
| Дуэт линейный+point сэмплер глубины против ray-march acne | Tiny Glade, фаза 5b |
| Компакция SSR-промахов перед RT-фолбэком (прокси-BVH, storage-запись) | Tiny Glade, фаза 5c |
| SSAO как гид денойзера GI (стоппер фильтра + окклюзия непрямого) | Tiny Glade, фаза 5c |
| BRDF-lobe-проекция как радиус spatial-фильтра GI | Tiny Glade, фаза 5c |
| Референс-режим path tracer'а до тюнинга GI | Tiny Glade |
| BRDF-lobe-проекция как радиус spatial-фильтра | Tiny Glade |
| FSR 1.0 (EASU+RCAS) как пара «апскейл + шарп после» | AMD GPUOpen (`FidelityFX-FSR`, MIT) |
| SMAA 1x (edge/weights/blend, area+search LUT 2.8) | Jiménez et al., «SMAA: Enhanced Subpixel Morphological Antialiasing» (Computer Graphics Forum 31(2), 2012; `github.com/iryoku/smaa`, MIT) |
| Storage-инстансы + compute-компакция + indirect-дро | Bevy (GPU-driven batching) |

## 10. Ссылки

- Flax Renderer (source): https://github.com/FlaxEngine/FlaxEngine/tree/master/Source/Engine/Renderer
- Bevy release notes (0.17, 0.19): https://bevy.org/news/
- Unigine rendering sequence (AI-docs): https://github.com/unigine-engine/ai-docs
- «Rendering Tiny Glades With Entirely Too Much Ray Marching», GPC 2024:
  https://www.youtube.com/watch?v=jusWW2pPnA0


## Screen-space diffusion SSS (deferred light)

В основном deferred-пути стадия `deferred_light` при наличии потенциального
SSS-материала исполняет три GPU-пасса:

1. `sss light split` — `sss_light.wgsl`: MRT0 добавляет в LightBuffer
   specular/Charlie sheen/IBL, legacy thin-surface backlight и нерассеиваемую
   долю diffuse; MRT1 (RGBA16F) хранит diffuse (RGB) и вес диффузии (A).
2. `sss diffusion horizontal` — фильтрует выделенный слой в отдельный RGBA16F.
3. `sss diffusion vertical + composite` — фильтрует по Y и аддитивно
   возвращает только выделенную долю diffuse в LightBuffer до GI/SSR.

Вес — `gbuffer2.a * (1 - metallic)`, то есть существующая маска
`translucency` графа или `transmission * sss_gain` встроенного материала.
Нулевая маска оставляет исходное освещение. Профиль первого этапа общий:
радиус 0.035 м, нормированные RGB Gaussian-веса (R шире G, G шире B),
9 выборок на ось. Радиус переводится в пиксели с учётом перспективы /
ортографической камеры и ограничивается 48 px. Bilateral-гейты отсекают
разрывы глубины, нормалей, маски и хэша id объекта (R32U). Emissive,
specular и SSR не фильтруются. RT-группы пересоздаются при ресайзе и смене
формата нормалей; новые проходы отражаются в отчёте стадии.

CPU-проверка необходимости SSS использует кеш по UID и `identity_hash` графа.
Кеш обновляется при изменении набора вариантов до параллельного encode;
в `deferred_light` остаётся один линейный проход по инстансам и O(1)-поиск UID.
Динамические страницы параметров не требуют повторного анализа графа.

`GRAPHON_SSS=0` до создания Renderer возвращает старый single-pass путь
для A/B. Без потенциальных SSS-материалов и при свободной замене deferred
light проходы пропускаются. Пока только штатное deferred-освещение:
пользовательский Custom Lighting, forward/glass, capture и PT не имеют
диффузионного слоя; отдельных профилей материалов, толщины и цвета SSS нет.
Legacy backlight не меняется. GPU-проверка — `cargo run -p graphon_app --bin sss_smoke`.

## Directional SH GI — этап 1 (математическое ядро)

`shaders/spherical_harmonics.wgsl` — общий внутренний WGSL-модуль без
биндингов. Направления и нормали — единичные в мировом пространстве, RGB —
линейный HDR. Базис совпадает с APV: L1 = [1, y, z, x] с нормирующими
множителями, L2 дополнительно [xy, yz, 3z²−1, xz, x²−y²].

- `ShL1Radiance`: коэффициенты интеграла L(w) Y(w) dw.
  `sh_l1_project` даёт один вклад L(w) Y(w)/pdf(w), pdf в sr⁻¹;
  вызывающий усредняет валидные сэмплы. При семплировании полусферы
  проекция описывает продолженное нулём поле, не полную сферу.
- `ShL1Irradiance` / `ShL2Irradiance`: коэффициенты после косинусной
  свёртки (π, 2π/3, π/4 по полосам). `sh_l1_convolve_cosine` принимает
  только радианс; `sh_l1_evaluate` и `sh_l2_evaluate` возвращают E, не E/π.
  При окончательном применении Lambert: max(E,0) × diffuse_albedo / π.
  Отрицательные коэффициенты и промежуточные оценки не зажимать.
- APV `.gepv` хранит уже свёрнутые коэффициенты с масштабом 1/(4π).
  `sh_l2_from_apv` восстанавливает E-коэффициенты без повторной свёртки;
  `sh_l2_to_l1` отбрасывает L2, `sh_l1_lerp` смешивает E-коэффициенты.

На этапе 1 текущий APV/SSRTGI, форматы ассетов, render targets, стадии и
визуальный результат не меняются. Новый режим ещё не включён в кадр.
Интеграция должна отдельно согласовать старый масштаб GI с E/π.

Проверки: `cargo test -p graphon_render --lib wgsl_shaders_parse` (Naga
parse + validate всех функций через compute harness);
`cargo run -p graphon_app --bin directional_sh_smoke` (GPU, аналитические
поля, знаки, PDF, APV L2/L1, линейный бленд).


## Directional SH GI — этап 2 (GPU-ресурсы)

`RenderTargets::ensure_directional_sh(device)` лениво создаёт
`DirectionalShResources`; обычный RGB GI не выделяет эти ресурсы и не
запускает дополнительных проходов. `release_directional_sh()` освобождает
набор. При `FrameResources::ensure_size` выделенный набор пересоздаётся
с пустой историей; невыделенный остаётся отсутствующим. Размер GI общий
с RGB: max(full_width,4)/4 × max(full_height,4)/4 (целочисленно),
независимо от internal/SSAA.

| MRT location | Current | History | Filtered | Alpha |
|---|---|---|---|---|
| 0 | gi_sh_0 | gi_sh_history_0 | gi_sh_filtered_0 | sample count, 0 = invalid |
| 1 | gi_sh_y | gi_sh_history_y | gi_sh_filtered_y | confidence [0,1] |
| 2 | gi_sh_z | gi_sh_history_z | gi_sh_filtered_z | reserved, 0 |
| 3 | gi_sh_x | gi_sh_history_x | gi_sh_filtered_x | reserved, 0 |

Каждая из 12 текстур — отдельный RGBA16Float, 1 mip, 1 sample,
RENDER_ATTACHMENT | TEXTURE_BINDING | COPY_SRC | COPY_DST. RGB хранит
знаковые коэффициенты иррадианса E после свёртки, не E/π. Не зависит от
выбранного формата LightBuffer. Логический объём — 96 Б на GI-тексель
(11.87 МиБ при 1920×1080; без накладных расходов GPU).

`gi_sh_mrt.wgsl` задаёт единый контракт GiShMrt, pack/unpack;
`create_directional_sh_pipeline` — фабрика четырёх MRT без blending.
`gi_sh_copy.wgsl` / `DirectionalShResources::copy` выполняют точное
копирование четырёх выходов одним fullscreen draw (textureLoad без
фильтрации); запрещён feedback при совпадении наборов. `clear` очищает
выбранный набор прозрачным нулём, включая счётчик. Bind groups
создаются вместе с текстурами. Это инфраструктура, а не новый проход
в default_stages; динамическая трассировка и temporal/filter остаются
этапами 3–5.

Приёмка: `cargo test -p graphon_render --lib directional_sh` (размер,
порядок, уникальные имена и Naga validation);
`cargo run -p graphon_app --bin directional_sh_targets_smoke` (GPU:
FP16 signed MRT, metadata, copy, clear, resize и disable/re-enable).


## Directional SH GI — этап 3 (однолучевая трассировка)

Экспериментальный режим: `GRAPHON_GI_DIRECTIONAL_SH=1` до создания
Renderer, либо `Renderer::set_directional_sh_enabled(true)`.
Он применяется только к SSRTGI (не APV, Webray, Off или PathTrace);
`GiHits/GiRays/GiScene/GiProxy` остаются на старом пути. При отключении
SH-ресурсы освобождаются, RGB-история сбрасывается при переходе между
режимами. Существующие проектные настройки/ассеты не меняются.

- `gi_trace.wgsl::trace_gi_ray` — общий транспорт screen → BVH proxy → sky,
  включая существующий радианс сцены с SSR, emissive и мягкое колено.
- `fs_gi_trace_directional` восстанавливает приближённую геометрическую
  нормаль по ближайшим depth-соседям в view-space, ориентирует её по
  shading normal. На невалидных/разрывных соседях — shading fallback.
  Это экранная оценка геометрической нормали, не отдельный GBuffer.
- `gi_sh_sampling.wgsl`: 50% uniform + 50% cosine, одна инверсия CDF
  z=(sqrt(1+8u)-1)/2, PDF=(0.25+0.5z)/π; направление в world-space.
  PDF ограничена снизу, RGB-радианс конечен и ограничен knee. Проекция
  L(w)Y(w)/pdf(w) и свёртка с cosine дают E-коэффициенты из одного луча.
  Поле продолжено нулём за пределами выбранной полусферы.
- MRT locations 0..3 = L00,Y,Z,X (RGBA16F); sample count=1, confidence=1
  для валидного луча, 0 для неба/невалидного. Confidence здесь только
  индикатор валидности, не оценка надёжности транспорта.
- MRT location 4 = прежний RGB `rt.gi` (E/π): из того же луча
  L × max(dot(shading_normal,w),0)/(π×pdf). Старый RGB temporal путь
  сохраняется. `gi_apply` и SG Sample Screen GI работают с этим RGB.
  Требуется 5 color attachments и консервативный лимит 40 Б/сэмпель;
  при недостатке лимитов — legacy RGB. Нет второго марча или resolve.
- Current SH перезаписывается каждый кадр. History/Filtered пока
  не заполняются, SH temporal/filter — этапы 4–5; PBR-оценка SH по
  произвольной нормали — этап 6. Поэтому экспериментальный режим
  пока не демонстрирует финальное направленное освещение.

Проверки: `directional_sh_smoke` (аналитические интегралы PDF, базис
шести осей, полусфера), `directional_sh_trace_smoke` (полный кадр,
readback четырёх SH-таргетов, signed FP16, отношение полос, смена фазы,
legacy debug и Off), `directional_sh_targets_smoke` (ресурсы).


## Directional SH GI — этап 4 (Temporal Reprojection)

В рамках существующей стадии `gi_trace` после directional MRT выполняется
`gi_sh_temporal.wgsl::fs_gi_sh_temporal`. Текущий SH (1 луч/тексель)
остаётся неизменным. History и текущий набор читаются, Filtered временно
служит scratch для четырёх накопленных коэффициентов. После draw — пять
copy (4 SH + geometry) в History; обратной связи с attachment нет.
В этапе 5 пространственный фильтр будет читать History и писать Filtered.
GPU-профайлер имеет отдельный timestamp `gi SH temporal` и метку history copy.

- Репроекция: velocity в NDC (now−prev), преобразование в UV с инверсией Y.
  Валидация глубины через inv_view_proj и prev_view_proj (NDC z [0,1]).
  Геометрия прошлых кадров хранится отдельно от TAA/PT: RGBA32Uint,
  depth (f32 bits), world shading normal (oct UNORM16×2), полная mask/id,
  статус 0=invalid, 1=fresh, 2=reprojected.
- Проверяются четыре соседних GI-текселя в прошлой позиции; вместо выбора
  единственного ближайшего выполняется билинейная интерполяция всех
  совместимых SH-историй. Каждый тап отдельно проверяется по mask,
  cos нормали ≥0.85 и глубине ±max(0.04 м, 2.5% ожидаемой);
  глубина/нормаль дополнительно влияют на вес. Если все тапы отклонены,
  остаётся свежий сэмпл. Для движения объекта вдоль Z ожидаемая глубина
  статического мира консервативно отсекает несовместимые сэмплы.
  Более мягкий motion cap (0.12 вместо 0.35 на тексель смещения)
  сохраняет больше геометрически валидированной истории при трансляции
  камеры, в частности при 1/4-res и одном луче на тексель.
  Репроекция адресует историю как `p - motion_uv * sh_size`, а не через
  округлённый центр GBuffer: при нулевой скорости вес соседа строго нулевой,
  в том числе при нечётных размерах. Velocity уже включает raster jitter;
  отдельная компенсация не применяется. Дробное смещение ограничивает
  эффективный срок истории (коэффициент 1.5), уменьшая накопление размытия.
  GPU smoke проверяет поточечную рекуррентность стационарной SH-истории.
- Счётчик L00.a от 1 до 32 (эффективный, дробный при движении/клампе);
  L1Y.a = min(N/8,1) — уверенность накопления. Вес свежего 1/N единый
  для всех знаковых RGB-коэффициентов. Ограничение истории по яркости
  L00 (центр + 4 валидных соседа, широкий mean/variance envelope),
  масштабируется вся SH-форма, не отдельные знаковые полосы.
- Обычное движение камеры не входит в SH reset key. Сброс по смене
  сцены/режима/света/проекции, настройке normal format, размеру,
  явному reset_history, abort-frame, телепорту >5 м или углу >60°.
  При выключенном gi_accum_enabled накапливание отключено, но история
  обновляется свежим сэмплом; при re-enable ключ сбрасывает её.
- RGB compatibility остаётся прежней статической оценкой E/π.
  Исправлены счётчик alpha и NaN-recovery: gi/gi_hist теперь всегда
  RGBA16Float даже при R11G11B10 LightBuffer; alpha реально содержит N
  (кап 32), reset возвращает fresh, а не арифметику с NaN.
  При компактном HDR это +8 Б на GI-тексель для пары RGB-текстур.
- Дополнительная SH geometry history: 2 × RGBA32Uint, +32 Б/тексель,
  всего SH 128 Б/тексель (15.82 МиБ при 1920×1080; без накладных
  расходов драйвера). Опционально, RGB/APV/Webray не выделяют эти SH
  ресурсы. PBR ещё читает совместимый RGB — полноценный SH resolve
  остаётся этапом 6.

Приёмка: `cargo run -p graphon_app --bin directional_sh_trace_smoke`
(статическое накопление, камера/объекты, disocclusion, reset и режимы);
`cargo test -p graphon_render --lib directional_sh`, WGSL validation.


## Directional SH GI — этап 5 (Spatial Cross-Bilateral Filtering)

После temporal resolve и копии в History стадия `gi_trace` выполняет
`gi_sh_spatial.wgsl::fs_gi_sh_spatial` (GPU timestamp `gi SH spatial`).
Один fullscreen draw с четырьмя RGBA16Float MRT в GI-разрешении.
Входы: четыре текстуры History и `gi_sh_geometry_history` того же кадра;
выходы: `gi_sh_filtered_0/y/z/x`. Никаких чтений full-res GBuffer или
новых текстур. History сохраняется **нефильтрованной**, чтобы пространственный
blur не накапливался во времени. Filtered временно используется temporal
как scratch и только после commit перезаписывается итогом фильтра.

- 3×3, до девяти текселей, гауссово-подобное ядро [1 2 1; 2 4 2; 1 2 1]/4.
- Тап отбрасывается при несовпадении mask/id, отсутствии геометрии,
  невалидной SH, разнице линейных глубин >= max(0.06 м, 4% глубины центра)
  или cos нормалей <=0.85. Остальные получают плавные depth/normal веса.
  За границей текстуры тапы пропускаются (без дублирования края).
- Вес соседа умножается на mix(0.25, 1, confidence). Вес центра
  1+2*confidence; итоговая сила mix(1, 0.35, confidence). Сходимость
  temporal уменьшает пространственное размытие, fresh/disocclusion
  получают более сильную поддержку. Все четыре полосы и RGB-каналы
  используют одни и те же нормированные веса; отрицательные SH сохраняются.
- L00.a (эффективный N), L1Y.a (confidence) сохраняются от центра:
  spatial не симулирует дополнительные temporal-сэмплы.
  Invalid/sky возвращает прозрачный ноль, изолированный центр — без изменений.
  Общая проверка конечности и N/confidence вынесена в `gi_sh_mrt.wgsl`.
- Проход выполняется и при выключенном temporal accumulation (свежий
  History после commit), только в opt-in directional режиме. RGB/APV/Webray
  не запускают его. Дополнительная VRAM для текстур: 0; полный SH-набор
  128 Б/GI-тексель (15.82 МиБ на 1920×1080).
- Фильтр консервативен к тонким/наклонным поверхностям; shading normal
  из temporal metadata может уменьшать поддержку на normal maps.
  Полноразмерное edge-aware восстановление и применение SH к PBR
  остаются этапом 6. RGB compatibility не меняется.

Приёмка: `cargo run -p graphon_app --bin directional_sh_trace_smoke`.
Синтетический GPU-тест проверяет 12 случаев, веса четырёх знаковых полос,
сохранение history побайтно и метаданных центра. Полный кадр проверяет,
что Filtered отличается от History без NaN и сохраняет валидность/счётчик.


## Directional SH GI — этап 6 (PBR resolve)

Opt-in режим `GRAPHON_GI_DIRECTIONAL_SH=1` выбирает отдельный entry
`gi_apply.wgsl::fs_gi_apply_directional` внутри существующей стадии
`gi_apply`. Он читает четыре Filtered RGBA16F и matching
`gi_sh_geometry_history` (группа 2), итоговые GBuffer0/1/2 и mask
после deferred decals, **opaque depth** (не glass depth), SSAO и SAO.
Scene/SSR parity и reflection probes остаются в штатной группе 1.
Новых fullscreen-проходов и render targets не требуется. При недостатке
MRT/texture/bind-group лимитов остаётся обычный RGB-путь.

`gi_sh_resolve.wgsl::gi_sh_reconstruct` восстанавливает E в полном
внутреннем разрешении по четырём ближайшим GI-текселям (2×2):
- точный mask/id, valid geometry и SH, глубина ±max(0.06 м, 4%),
  dot(world shading normal, guide normal)>0;
- нормализованные bilinear × depth × normal × confidence веса;
  normal guide мягче spatial для деталей Normal Map и декалей;
- все SH-полосы оцениваются по одной итоговой world normal:
  E(n) = sum(c_lm Y_lm(n)), коэффициенты уже cosine-convolved.
  Оценка линейна, поэтому подписанные E соседей смешиваются до clamp;
- если подходящих текселей нет (тонкая геометрия/силуэт), локальный
  hemi ambient используется вместо чужого RGB/GI. APV hybrid — этап 7.

Диффузный BRDF: L = max(E,0)/π × albedo × 0.96 × (1-metallic)
× mix(1, min(SSAO,SAO), 0.4); SAO участвует только при включении.
0.96 — запас энергии dielectric F0=0.04, тот же F0, что у GGX.
Никакой повторной cosine convolution, sRGB/exposure или HDR clamp.
Режим GiIndirect показывает итоговый вклад ×2, GiRaw — nearest
валидированный Filtered SH без bilinear upsample (spatial уже выполнен).
В профайлере отдельное имя `gi apply directional` вместо `gi apply`.

Main camera uniform `Frame.output.w` = 1 только после успешного
создания directional apply. Built-in deferred light и SSS split
не добавляют прежний diffuse hemi/APV при этом флаге; прямой свет,
emissive, specular IBL и reflection-probe fallback не отключаются.
GI добавляется один раз. Вспомогательные зеркальные/probe камеры и
forward ambient остаются прежними; forward opaque перекрашивается позже.
GI для SSS пока добавляется после diffusion (не размывается SSS отдельно).

ShadingModel 2 (Unlit) не получает GI. ShadingModel 1 (Custom Lighting)
получает движковую диффузную добавку, сохраняя авторский direct/emissive.
Поздние графы с Sample Screen GI/SSR по-прежнему заменяют цвет
`gi_applied`, не складываются с ним. Их старые экранные ноды читают
RGB compatibility (SH-ноды и переход этих потребителей — этап 8).
Авторский ambient/indirect внутри свободного или custom-графа движок
автоматически не удаляет. Для legacy RGB/APV/Webray флаг 0 и старый
apply остаётся без изменений.

Приёмка: `cargo run -p graphon_app --bin directional_sh_trace_smoke`.
Numeric GPU fixture использует production SH reconstruction/BRDF;
scene smoke проверяет full-res PBR, Metallic=1, Unlit, Custom Lighting,
замену ambient и регрессии temporal/spatial.


## Directional SH GI — этап 7 (Hybrid SH + APV)

В экспериментальном режиме `GRAPHON_GI_DIRECTIONAL_SH=1` + SSRTGI
гибрид автоматически активен при наличии запечённых APV-объёмов.
Режим ProbeVolume (только APV) и обычный RGB SSRTGI остаются отдельными
путями; переключатель/UI будет на этапе 9.

`gi_sh_resolve.wgsl` возвращает signed E, валидность и усреднённый
Confidence (по тем же весам, что и 2×2 реконструкция). Новый
`gi_sh_hybrid.wgsl` сэмплит **полный SH L2** существующего APV-атласа
в world position и по той же итоговой world shading normal.
`probe_sampling.wgsl` — общий код существующего L2/trilinear sampler;
bindings вынесены в legacy `probes.wgsl` (g1b10/11) и hybrid (g3b0/1).

APV: внутри каждого объёма — трилинейная интерполяция 8 проб,
между перекрывающимися объёмами — нормализация по весам
`w_i = clamp(distance_to_edge_i / PROBE_FADE, 0, 1)`.
Для гибрида сохраняется абсолютное покрытие `A = max(w_i)`
(0 на внешней границе, 1 на расстоянии ≥ 1 м внутрь).
Проверяются metadata/границы атласа и конечность оценок.
Нулевой иррадианс не означает отсутствие данных.

Гибрид смешивает **иррадианс E**, а не готовый albedo × GI:
`base = valid_dynamic ? E_dynamic : π × hemi_ambient`;
`C = valid_dynamic ? confidence : 0`;
`w_APV = A × (1 − C)`;
`E_final = mix(base, E_APV, w_APV)`.
E_APV уже включает 4π нормализацию старого формата коэффициентов;
E_dynamic и E_APV делятся на π ровно один раз в `gi_sh_diffuse`.
BRDF, metallic, AO и защита Unlit остаются на этапе resolve.
При C=1 пропускаются APV-чтения, при отсутствии APV остаётся
этап 6; вне покрытых точек валидная динамическая оценка не ослабляется.
На disocclusion/свежем SH (C=1/8) APV стабилизирует освещение,
при невалидной динамике APV замещает её с затуханием у края.
Hemi — последняя страховка, а не дополнительный источник.
Внутри deferred light прежний diffuse ambient по-прежнему отключён
флагом Frame.output.w; specular IBL, direct/emissive неизменны.

В `ShApply` отдельная группа 3 содержит ссылки на существующие
`probe_meta_buffer` и `probe_sh_buffer`; `ensure_probe_capacity`
пересобирает её при росте storage. Новых буферов данных, текстур и
GPU-проходов нет (требуется 4 bind groups). Исправлено смещение
`sh_offset`: CPU передаёт индекс пробы, а не число f32, так как оба
runtime/Shader Graph APV reader умножают индекс на 27. Формат .gepv
не меняется. Перезапекание/удаление объёмов уже входит в GI scene key.

Ограничения: Confidence — степень temporal convergence, не проверка
актуальности статического бейка. При отключённом накоплении C=1/8;
покрытые APV области в этом режиме преимущественно запечённые.
Флаги индивидуальной valid/dilation проб по-прежнему не передаются
на GPU (существующий APV использует восстановленные коэффициенты).
Новых SH-нормалей для forward/transparent или новых SG-ноды нет.
GiIndirect/GiRaw показывают гибридный вклад; раздельный debug — этап 9.
APV-only legacy BRDF оставлен прежним, E/π контракт выше — для гибрида.

Приёмка: `cargo run -p graphon_app --bin directional_sh_trace_smoke`.
20 численных GPU-кейсов hybrid (L2, трёхлинейность, overlap/edge,
black/invalid, confidence, no double count, E/π), 15 resolve-кейсов,
реальная сцена: второй APV-объём, рост атласа, смена цвета,
convergence, выключение/удаление APV и legacy APV-only.


## Directional SH GI — этап 8 (Shader Graph)

`gi_sh_gather.wgsl` общий для PBR resolve и late Shader Graph:
bilateral 2×2 реконструирует все четыре signed SH-коэффициента и confidence
с одним набором весов. PBR оценивает тот же E(n), граф может выбрать
другую world normal. `sg_directional_gi.wgsl` предоставляет Dynamic GI,
Dominant Direction, Directionality и Confidence; APV node использует
существующий APV L2 sampler. Формулы направления:
`m = vec3(luma(L1X), luma(L1Y), luma(L1Z))`, `dir = normalize(m)`,
`directionality = clamp(length(m)/(2/sqrt(3)*luma(L00)),0,1)`.
Нулевой момент возвращает нулевое направление.

Группа 3 существующего late custom_indirect дополнена b3..6 Filtered SH,
b7 geometry history, b8 final mask, b9 final normal. Parity SSR b1
сохраняется. Активные группы принадлежат allocation и пересоздаются
при resize/normal format/re-enable; legacy groups биндят существующие
gi/mask как placeholders, а frame.output.w=0 не допускает SH-чтений.
Нет новых текстур, буферов данных или стадий. Desktop sampled-texture
budget (32) используется и для late layout.
Выход по-прежнему replace `gi_applied` без feedback.
Контракт нод и ограничения: docs/SHADER_GRAPH.md.


## Directional SH GI — этап 9 (Quality / Debug)

В настройках редактора «Сглаживание и денойз» появился выбор GI:
Off / SSRTGI RGB / Directional SH L1 / ProbeVolume / Webray.
KeyG циклически проходит все пять; прежние ключи prefs/env сохранены.
`GRAPHON_GI_MODE=directional_sh` (или sh/sh_l1); старый экспериментальный
`GRAPHON_GI_DIRECTIONAL_SH=1` остаётся принудительным opt-in для SSRTGI.
`editor_settings.yaml` render.directional_gi хранит качество; старые
prefs получают defaults. Настройки редакторские, не меняют формат .ges.

- resolution_divisor: 8/4/2/1, default 4, от полного размера окна
  (независимо от internal/SSAA); обе оси floor, min 1. RGB compatibility
  MRT и history имеют тот же размер, что SH. При смене divisor существующий
  механизм rebuild render targets пересоздаёт RT и инвалидирует историю;
  при выключении SH возвращается 1/4 RGB, SH allocation освобождается.
- rays_per_texel: 1/2/4/8, default 1. Каждый луч получает собственный
  low-discrepancy offset в mixture PDF; SH/RGB среднее по valid rays.
  L00.a текущего SH = фактическое число лучей, temporal N = число
  эффективных сэмплов (cap 32), вес fresh = fresh_count / N, confidence
  = min(N/8,1). Смена расстояния/разрешения/лучей сбрасывает историю.
- Temporal GI: существующий gi_accum_enabled; off сохраняет fresh history
  и surface guide, без репроекции. Spatial Filtering: off пропускает
  spatial draw, Filtered уже содержит temporal scratch/resolve.
- hybrid_apv: default true; off пропускает APV lookup в PBR resolve,
  независимая нода Sample APV GI остаётся доступной.
- intensity: 0..8, default 1, множитель итогового diffuse hybrid PBR
  (не меняет SH/Shader Graph irradiance, direct/specular/emissive).
- trace_distance: 0.5..128 м, default 32. Масштабирует 14 шагов screen
  march и ограничивает proxy hit в directional mode; вне range sky.
  Legacy RGB сохраняет исходный march range и proxy path.
- Frame ABI не растёт: normals.yzw — rays, trace distance, intensity;
  debug_extra.w — disable hybrid. Все входы санитизируются на границе
  prefs/extract/renderer; auxiliary camera output.w=0, legacy unaffected.

DebugCategory::Gi, новые mode ID 52..61 (старые ID 0..51 неизменны):
L0 (RGB compressed HDR), L1 X/Y/Z (signed, 0→0.5),
Dominant Direction (world XYZ→RGB), Directionality (0..1),
Confidence (0..1), History (N/32), Fresh/Reprojected (red/green),
APV Blend (фактический вес APV). Fresh включает reset и temporal-off,
не только disocclusion. APV Blend чёрный при hybrid-off/zero coverage.
Диагностика читает тот же bilateral gather и выводит в gi_applied,
без late replace поверх debug. Переключение между Final и SH debug
не инвалидирует SH history. В RGB/Off/APV/Webray SH debug чёрный.
Новые стадии/текстуры отсутствуют; разрешение меняет размер существующих.

Стоимость SH-текстур = 128 байт/тексель, RGB pair дополнительно 16.
Для 1920×1080 при 1/8,1/4,1/2,1: ~3.95/15.82/63.28/253.13 МиБ
только SH; high-res multi-ray существенно дороже. Не считать FPS
проверенным без профайлера. Full/L2 не эквивалентны: динамический
SH остаётся L1, APV L2. Debug history показывает реальное N.

Приёмка: directional_sh_trace_smoke (все divisor/rays, spatial off,
intensity, trace distance, APV toggle, 10 debug views, mode release)
и тесты world prefs, debug IDs, UI layout.


## Directional SH GI — этап 10 (оптимизация и приёмка)

Оптимизации без дополнительных RT/стадий и без изменения единиц SH:

- `proxy_trace_id_bounded` ограничивает slab traversal и пересечения
  диапазоном луча до вычисления нормали/материала. Старый unbounded wrapper
  остаётся для RGB GI, SSR и PT. Исправлен адрес OBB inverse matrix в
  `hit_proxies_bounded`: индекс бокса = global ID − num_spheres.
  Back-facing солнечный вклад не запускает NEE shadow BVH.
- `trace_gi_ray`: sky вычисляется только на miss; GiRays debug не запускает
  transport. Screen hit, proxy hit, sky miss сохраняют прежний контракт.
- Temporal: сначала проверка L00 (не читаем остальные bands для invalid);
  `history_energy_scale` пропускает выборку четырёх соседей, если
  history_luma <= max(0.05, 2 * center_luma). Это точный early-out:
  полный upper bound не может быть ниже этой величины.
- Общий SH gather использует четыре явных vec3 аккумулятора вместо
  динамически индексируемого массива, одни веса для всех bands. Signed HDR
  и confidence/coverage сохраняются. GI apply читает scene пиксель через
  textureLoad (одинаковый internal extent), при intensity=0 пропускает
  diffuse gather. Первоначальные дополнительные ветки в full-res gather
  отклонены по A/B: ухудшали apply.
- RGB history copy не выполняется при gi_accum_enabled=false / gi_enabled=false;
  ключ сброса предотвращает чтение устаревшей истории после включения.
  SH temporal/geometry commit сохраняется, нужен spatial и downstream.
- В ключ GI добавлены ambient_sky, ambient_ground, sky env key и intensity.
  Движение камеры SH по-прежнему репроецируется. Изменение окружения
  сбрасывает историю, а не оставляет её старое освещение.

### Измерения

Headless DEBUG (dev profile optimized+debuginfo), RTX 4070 Ti / Vulkan,
1920×1080, render_scale=1, TAA off, temporal on, 12 warmup + 2
timestamp latency + 24 кадра. Камера Cornell фиксирована (0,2.1,6.8),
Sponza — камера загрузки сцены. Между кадрами wait для timestamp/readiness.
Одна выборка до (master 3d10ee6d) и финальная после; это не гарантия
интерактивного FPS, число может варьировать при изменении нагрузки/драйвера.

Сумма GPU timestamps четырёх GI-проходов (мс): trace + temporal + spatial
+ apply; не включает отдельные texture copies, остальные стадии и CPU.

| Quality (divisor/rays/spatial) | Cornell до | Cornell после | Sponza до | Sponza после |
|---|---:|---:|---:|---:|
| 8/1/on | 0.3715 | 0.3372 | 0.3710 | 0.3549 |
| 4/1/on | 0.4907 | 0.4536 | 0.4830 | 0.4652 |
| 4/1/off | 0.4622 | 0.4224 | 0.4536 | 0.4134 |
| 4/2/on | 0.5977 | 0.5587 | 0.5548 | 0.5075 |
| 2/1/on | 0.9431 | 0.9401 | 0.8743 | 0.8668 |

При 4/1/on temporal Cornell 0.0601→0.0506, Sponza 0.0564→0.0369.
Полный timed GPU frame Sponza 6.6495→6.8549 мс; синхронный wall
11.5937→12.4322 мс. Ускорение всего кадра НЕ доказано. Настройка
для целевых 120 FPS — 1/4 + 1 ray, но реальный интерактивный profiler
и CPU/GPU queue overlap определяют итог. Full-res GI не бенчмаркировался
на 1080p; функциональный Full/8 rays проверен при 320×192.

Повторяемый CSV benchmark (из корня репозитория):

```powershell
cargo run -p graphon_app --bin directional_gi_perf_smoke
cargo run -p graphon_app --bin directional_gi_perf_smoke -- assets/scenes/test_sponza.ges 1920 1080
```

Можно передать другую .ges и размеры окна. Benchmark использует
TIMESTAMP_QUERY; отсутствие поддержки или пропажа таймингов — fail,
не фиктивные нули. Frame wall включает submit/wait и не равен FPS редактора.

### Тестовые сцены и регрессии

`assets/scenes/directional_gi_cornell.ges`: открытая Cornell-style комната,
красная/зелёная стены, два блока, 6 см перегородка, точечный свет.
`directional_sh_trace_smoke` рендерит её с day/night reset, процедурной
brick-bevel normal map и normal+albedo decal (детерминированные
GPU readbacks). Отдельная mixed sphere/OBB fixture проверяет 8 случаев,
в том числе exact range, nearest, 6 см occluder и shadow visibility.
Существующие spatial/resolve fixtures проверяют no cross-ID/depth
bleed, signed bands, нормали, металлическую поверхность и coverage.
Движение камеры/объекта, disocclusion, APV overlapping/zero coverage,
SG 5 новых + legacy nodes, все quality и debug views проверяются тем же
smoke. Дополнительно `gi_accum_smoke`, `directional_sh_smoke`,
`directional_sh_targets_smoke`, `cargo test -p graphon_render --lib`,
DEBUG build, fmt, clippy.

Ограничения: L1 однобонсный screen/proxy transport, процедурное sky
fallback, baked APV статичен. Тест тонкой стены подтверждает proxy
intersection и фильтры, но не гарантирует отсутствие всех screen-space
light leaks. Количественный parity с эталонным path tracer не выполнен
(см. memory/gi-pt-topic.md, дефект CPU RNG). UI FPS пользовательской сцены
не измерялся; profiler остаётся следующим инструментом при оптимизации.


## Software Triangle BLAS / TLAS (experimental)

`GRAPHON_TRIANGLE_GI=1` selects the two-level triangle off-screen backend
for shared RGB/Directional SH GI transport. Screen-space tracing, SH/APV
units and temporal/spatial targets remain unchanged; actual triangle misses
sample the sky rather than approximate boxes. The renderer caches local
BLAS geometry, updates world-space TLAS bounds and uploads only the dynamic
region when the static layout is unchanged. The proxy mode remains the
compatibility default. The shared triangle queries now also serve SSR
fallback and Webray/PT. The editor persists the backend choice; the legacy
environment variable overrides it for tests. Hardware BLAS/TLAS queries
are validated in a separate experimental smoke, not yet in the live render
passes. See [RAY_TRACING.md](RAY_TRACING.md) for the arena, query API,
material evaluation, tests and remaining limitations.

### Experimental RT tessellation preparation

With Software triangles and `GRAPHON_RT_TESS=1`, pending raster tessellation
jobs are encoded after uploads and before triangle BLAS maintenance, only
when tessellated RT geometry is needed. The regular tessellate stage records
the completed jobs without dispatching a second time. No stage is removed
or reordered in the canonical list. RT transfer reads the same effective
vertex buffer used for drawing LOD0, including stage2, and refits the arena
before GI/SSR/PT/RTAO. Abort restores pending tessellation work.

### Screen-space Contact Shadows (этапы 1–2)

Внутри стадии `shadow_taa` после финального непрозрачного G-buffer создаётся отдельная R8Unorm маска видимости солнца. CSM blur выполняется независимо, после него маска объединяется через MIN с shadow_vis до штатного shadow TAA. Это сохраняет существующие зависимости render graph (чтение depth/normal и запись shadow history), включая параллельный энкод. См. [CONTACT_SHADOWS.md](CONTACT_SHADOWS.md).

Contact Shadows stages 3–4: separate padded MIN/MAX hierarchies in shadow_taa (opaque) and ssr (merged), independent of GTAO/occlusion MIN. Built-in deferred and SSS consume up to four per-pixel local-light visibility entries keyed by current light index; see [CONTACT_SHADOWS.md](CONTACT_SHADOWS.md).

Contact Shadows stages 5–6: shadow_taa traces half-resolution sun/local masks, resolves full-resolution geometry-aware spatial/temporal history, resolves CSM independently, then combines sun visibility via MIN. Deferred and opaque forward read final sun/local masks; capture cameras bind neutral local visibility. See [CONTACT_SHADOWS.md](CONTACT_SHADOWS.md).

Contact Shadows stages 7–8: resolved contact-only sun/local masks feed the surface late custom-lighting and forward variants. Optional hybrid triangle/native any-hit runs for unresolved screen-space rays using the shared RT scene; no duplicate tracing on screen hits. See CONTACT_SHADOWS.md.

## Variance-guided shadow statistics (stages 1–2)

Optional `settings.shadows.denoiser` runs an 8x8 compute subpass inside
`shadow_taa` after CSM march and before legacy blur/TAA. The graph exposes
`shadow_moments` with a previous-frame feedback edge; no stage order or
lighting consumer changes. See [SHADOW_DENOISER.md](SHADOW_DENOISER.md).

## VGSF temporal and spatial resolve (stages 3–4)

When enabled, `shadow_taa` runs CSM march → temporal moments and motion
reprojection → optional à-trous iterations → R8 CSM resolve → contact combine.
`shadow_moments` carries independent history and `shadow_filtered` is transient;
legacy blur/TAA is bypassed. See [SHADOW_DENOISER.md](SHADOW_DENOISER.md).

### Complementary alpha coverage (opt-in, stages 1–2)

`settings.shadows.dithering.complementary_alpha` selects the shared
complementary 64x64 rank tile for existing hashed-alpha raster and triangle
RT tests; phase comes from the same frame index for all camera/shadow passes.
The Frame uniform has an appended packed rank tile and phase configuration.
See [SHADOW_DENOISER.md](SHADOW_DENOISER.md) for mode semantics and limitations.

### Opt-in camera dithering guides and strict resolve

Within existing `gbuffer`, two coverage guide replays run after the regular
GBuffer draw; within `taa`, the strict camera resolve reads raw HDR history,
layer geometry and current color, writes the existing TAA target, and copies
raw HDR for the next frame. The stage ordering is unchanged. See
[SHADOW_DENOISER.md](SHADOW_DENOISER.md) for mode semantics.

The camera strict resolve now emits transient paired luminance/coverage and
HDR. A geometry-gated variance estimator, shared VGSF tile classifier and
0–5 adaptive HDR a-trous passes run inside the TAA stage. The previous raw
HDR copy remains independent of the filtered output.

Stage 7: strict camera mode assigns temporal ownership to the camera resolve.
Upstream built-in shadow, GI, SSR, fog and PT color histories are bypassed;
spatial denoising remains available. Auto exposure uses the current resolved
image. The legacy policies return when strict mode is disabled.

Stage 9: adaptive camera coverage and subsequent HDR spatial iterations use
GPU compacted tile lists with indirect compute dispatch. The first HDR pass
initializes the variance lane fullscreen. Each sparse destination starts
as a copy of the preceding spatial result, so inactive pixels are defined.
All passes remain on the existing graphics encoder; raw history ownership
and stage ordering are unchanged.

Camera dithering and its nonrecursive signal filters use the independent
`ShadowSettings::dithering` block; shadow VGSF uses `denoiser`.
The strict-camera upstream temporal restriction is computed without editing
stored shadow settings.

## Global Fog и Local Fog

- SceneData хранит независимые флаги; extract публикует их в RenderSnapshot. Для Global Fog используются плотность, высота, спад, tint, шум, ветер и активные Layer. Legacy River/Terrain и heightmap можно прочитать/пересохранить в старой сцене, но они больше не дают плотность и не загружаются в GPU.
- Local Fog включает эмиссивные сферы, Box, Baked Volume и независимый bounded Volume Shader Graph. Box/Baked используют affine world-to-UVW. Поддержаны поворот, масштаб, кромка, runtime tint и multiplier, R8Unorm/R16Float с trilinear и масштабом экстинкции. Shader Graph не дублируется в froxel-источниках.
- В prepare выбираются источники, пересекающие консервативный frustum общей сетки и её дальность; при превышении лимита порядок по persistent object ID. Для полей GPU-кэш ключуется UID + revision + размер + формат; повторные выпуски одного поля с общим идентификатором могут использовать общий слот. До 4 различных 3D-текстур, 32 МиБ на поле, 64 МиБ на выбранный резидентный набор; до 16 аналитических Box и всего 32 lit records (отдельно до 16 legacy-сфер). Невалидные данные пропускаются. Spare cache может оставить ранее видимые поля, пока позволяет бюджет; `Renderer::fog_field_stats` разделяет resident/accepted/invalid/over-budget и cumulative uploads.
- Froxel grid — ceil(width/16) × ceil(height/16) × 64; пара ping-pong 3D RGBA16F содержит radiance и extinction. Половина срезов покрывает ближайшую четверть диапазона, композиция считает длину участка в метрах вдоль луча. Ключ истории учитывает источники, transforms, параметры, revision, selection revision, размер, глубину и сброс камеры. Для Baked Volume вычисляются 8–16 подвыборок внутри пересечения луча с локальным боксом; внутренние полосы тоньше шага подвыборки могут теряться. Квадратичный профиль Sphere усредняется аналитически по отсечённой хорде.
- При обоих выключенных источниках нет scatter/SG Volume. Интегратор по-прежнему формирует HDR и mask, включая независимые небо/воздух/облака, затем distortion/transparent проходят существующими стадиями. Отдельная TAA-история не подменяет froxel history.

### Water P0 / Glass depth policy (28.12.2026)

Порядок стадий не меняется. Global Glass Depth и per-material Glass Depth
управляют независимой TransparentDepth (для CompositeDepth), не
прозрачным forward ZWrite. Настройки Glass ZWrite и ZTest наследуются
совместимо из графа. Hybrid/OIT используют прежний GPU-слоевой путь,
если depth state совместим; иначе весь кадр использует существующий
Sorted fallback. При активном ZWrite цвет и motion replay пишут
отдельные D32F-копии OpaqueDepth (суммарно 8 B/пиксель),
с одинаковым state/порядком, а оптические пробы и AO/SSR/GI читают
только неизменный opaque depth. См. [WATER_P0](WATER_P0.md) и
[RENDER_GRAPH](RENDER_GRAPH.md).

## Дождь

Капли проходят в общем ParticleFrame с сортировкой по глубине и мягким пересечением с геометрией. Для дождя используется premultiplied-композиция в particles_distortion после облаков и до стекла. Порядок стадий не меняется. [Weather](WEATHER.md)

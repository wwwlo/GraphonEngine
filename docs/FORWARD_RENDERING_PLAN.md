# GraphonEngine — план исправления Forward Rendering

Дата первоначального плана: 2026-12-11. Обновление реализации: 2026-12-14. Статус: **Forward Opaque Base/Resolve и связанные SSR/GI исправления интегрируются в master; остальные этапы остаются открытыми** (см. §0).
Связанная спецификация: [RENDER_PIPELINE.md](RENDER_PIPELINE.md).
Базовый снимок для планирования: `aacb8fe61d7fd23634da7a75c706f34b546495d4` (HEAD при подготовке документа).

## P0 обновление 14.12.2026 — новая архитектура глубины, стекла и проверок

**Статус: код опубликован в master; интеграционная проверка заблокирована ограничением Desktop Commander.** Введены отдельные `OpaqueDepth` / `TransparentDepth` / `CompositeDepth`, `composite_depth` и `composite_depth_late`, `forward_transparent` / `forward_refraction` / `forward_transparency_resolve`, собственный HDR-буфер стекла, тестовая .ges и Shader Graph Alpha/Additive, статические тесты ресурсных конфликтов и скрипт полного GPU A/B. Подробнее в [FORWARD_P0_VALIDATION.md](FORWARD_P0_VALIDATION.md).

**Пункты P0 не закрываются автоматически по наличию кода:** в отчёте ниже приведён исторический аудит **до** этих коммитов. Нужна повторная Debug-сборка, профильные/полные тесты, GPU validation и визуальное сравнение. Glass DepthOnly использует общую vertex-стадию, но пока не повторяет fragment alpha discard SG. Глобальная CPU back-to-front сортировка смешанных transparent-слоёв и Weighted Blended OIT для чистых Alpha/Additive реализованы; GPU sort, K-Buffer/layered OIT, multilayer refraction и полная Skinned/Morph/Cloth/Tear/LOD матрица остаются открытыми.

## Изменение кода 15.12.2026 — многослойная рефракция в master

**Реализовано в исходниках; полная GPU-приёмка этой ревизии пока не заявляется.**

- `forward_transparent` подготавливает отдельный HDR-буфер и исполняет чистый Weighted Blended OIT. При необходимости сортировки все Alpha/Additive/Replace материалы остаются в одном глобальном back-to-front списке, который исполняет `forward_refraction`.
- Перед каждым следующим рефракционным draw уже скомпозированный `transparency_color` копируется в `scene_color`; все mip-уровни сцены восстанавливаются до следующего sample. Команды копирования находятся строго *между* render passes, OpaqueDepth и общий GI/SSR-буфер не перезаписываются.
- Нере-фракционные соседние draw группируются в один render pass. Если все прозрачные материалы совместимы с Weighted OIT, многослойные копии вообще не выполняются. Первый рефракционный слой также не нуждается в повторном копировании.
- Shader Graph с достижимыми `ScreenProbe`/`SceneColor` (включая вызовы `.gsf`) и с не подключённым tint `GlassOutput` переводится с OIT на Sorted, даже при blend Alpha/Additive.
- При промахе трассировки по opaque depth преломлённый луч может сэмплировать короткую экранную проекцию из предыдущего прозрачного слоя; отражённый луч сохраняет прежний fallback.
- Добавлены модульные проверки группировки смешанных слоёв, зависимости Shader Graph и статического контракта Render Graph.

**Границы реализации:** это многослойная *экранная* композиция, а не физическая RT-трассировка через несколько замкнутых объёмов с вычислением толщин, поглощения и полного пути луча. Глобальный порядок определён по depth-ключу инстанса; пересекающиеся полигоны могут требовать per-pixel OIT/RT. Стоимость HDR-копирования и mip-даунсэмпла растёт с числом рефракционных слоёв. Обязательные критерии принятия: Debug-сборка и тесты, аппаратная GPU validation Vulkan/D3D12, изображения с несколькими перекрывающимися стеклянными поверхностями над opaque и sky, сравнение профилей и отсутствие temporal ghosting. Desktop Commander не был доступен для свежего GPU-прогона на момент записи.

## 0. Статус реализации — аудит 14.12.2026

**Важно:** это статус исходников на дату аудита, а не утверждение о полном завершении этапов.
Документальный baseline: `master@20080af08bc4bb063f7d6424196532b9b375ed32`.
Реализация порядка Forward: `feature/forward-pass-ordering@de0640047fc459f740cee01135f40edb4fc272eb`.
На момент исходного аудита feature-ветка была **впереди на 4 коммита, позади на 57**. Это исторический срез до интеграции локальных дополнительных исправлений.
[Исходники feature](https://github.com/wwwlo/GraphonEngine/tree/feature/forward-pass-ordering) ·
[Сравнение с master](https://github.com/wwwlo/GraphonEngine/compare/master...feature/forward-pass-ordering).

Статусы:
- **Код в feature** — обнаружена реализация основного механизма в отдельной ветке, *без признания тестовой приёмки*.
- **Частично** — есть существующий функционал или отдельные доработки, но критерий полного этапа не доказан.
- **Не подтверждено** — нет достаточного доказательства реализации нового требования в проверенном коде; это не утверждение о полном отсутствии функционала.
- Чекбоксы основного плана закрываются только после необходимых сборок, тестов и GPU-приёмки; слияние само по себе не означает выполнения всех 30 этапов.

| Этап | Статус на 14.12.2026 | Подтверждение и остающееся требование |
|---|---|---|
| 1 — Аудит зависимостей | Частично | Топология обновлена в `render_graph.rs`; полного протокола RAW/WAR/WAW и GPU-baseline нет. |
| 2 — Forward Geometry Prepass | Код в feature | `mesh_forward_fill.wgsl`: добавлены albedo/F0, metallic/shading model и прочие MRT-каналы; ещё нужны GPU parity для деформаций и всех материалов. |
| 3 — Forward Opaque Base | Код в feature | `stage/frame_data.rs`: `forward_opaque_base` до SSR; `passes/forward_lit.rs` пишет `light_buffer`. Нужны компиляция и GPU-подтверждение. |
| 4 — SSR | Частично | SSR читает общий HDR, в feature Forward Base формируется раньше. Не подтверждена полная матрица Deferred/Forward отражений и fallback. |
| 5 — GI | Частично | `shaders/gi_apply.wgsl` и полный GBuffer-contract расширены; не подтверждены все GI-режимы и отсутствие повторного вклада. |
| 6 — Forward Opaque Resolve | Код в feature | `forward_opaque_resolve` после `custom_indirect`; redraw только для screen-GI/SSR-зависимых Shader Graph. Нужна GPU-приёмка и проверка композиции. |
| 7 — Shared Lighting | Частично | Общие lighting/shading ресурсы присутствовали; полный паритет Deferred/Forward/Transparent не подтверждён. |
| 8 — Тени/VGSF | Частично | Forward и Shader Graph уже используют часть общей инфраструктуры теней/VGSF; прозрачные и все режимы не приняты. |
| 9 — SSS/спецматериалы | Частично | Есть отдельные модели/параметры, но полный набор SSS/clear coat/anisotropy и паритет не подтверждены. |
| 10 — Material Pass Injection Points | Частично | Есть pre-light/post-light/post-fog; полный перечень injection points не внедрён по плану. |
| 11 — Opaque/Transparent Depth | Не подтверждено | Сохраняется `glass_depth`/`depth_merged`; новый явный контракт всех пяти depth-ресурсов не подтверждён. |
| 12 — Разделение Transparent | Не подтверждено | `passes/forward.rs` остаётся стекольным проходом; отдельные pre-refraction/refraction/alpha/OIT стадии не подтверждены. |
| 13 — Глобальная сортировка | Код реализован, GPU-приёмка открыта | Смешанные Alpha/Additive/Replace кадры формируют единый per-instance stream и сортируются back-to-front по view depth; default PBR transparent больше не обходит сортировку через отдельный per-mesh indirect draw. |
| 14 — OIT | Weighted Blended OIT реализован, расширенные режимы открыты | Чистые Alpha/Additive кадры используют RGBA16F accum/reveal/additive и fullscreen resolve. K-Buffer/layered refraction и отдельная overflow policy для bounded layered OIT не реализованы. |
| 15 — Layered Refraction | Частично | Стекольные screen-space/refraction пробы есть; многослойная физическая композиция и RT fallback не приняты. |
| 16 — Transparent Volumetric Fog | Частично | Volumetric Fog есть, но выборка по глубине каждого прозрачного слоя не подтверждена. |
| 17 — Transparent Motion Vectors | Частично | Есть `deformable_gpu::draw_transparent_motion`; layer-aware композиция всех типов анимации не подтверждена. |
| 18 — Temporal Transparency | Частично | TAA и отдельные temporal механизмы присутствуют; полный контракт reactive/transparency/confidence и history не принят. |
| 19 — Автогенерация Shader Passes | Частично | В feature расширены ранний/поздний Forward-варианты и детектирование screen-GI/SSR-нод; полный список проходов не реализован по критериям. |
| 20 — Material Inspector | Частично | Render Path/hashed alpha уже доступны; полный набор OIT, queue, shadow/GI/SSR и temporal настроек не подтверждён. |
| 21 — Resource Scheduling | Частично | Есть статическая топология и encode schedule; автоматическая валидация всех hazards не принята. |
| 22 — Async Compute | Частично | Существуют async инфраструктура и зависимости; полный безопасный overlap SSR/GI/VGSF/OIT не подтверждён. |
| 23 — GPU-driven Forward | Частично | GPU culling и indirect Forward уже есть; глобальная GPU-сортировка/полный batching не подтверждены. |
| 24 — Memory Optimization | Частично | Есть переиспользование ресурсов; полноценный transient aliasing и метрики VRAM не подтверждены. |
| 25 — Adaptive Quality | Частично | Отдельные адаптивные механизмы имеются; системная A/B-приёмка всех перечисленных эффектов отсутствует. |
| 26 — Profiling | Частично | GPU timestamps/profiler присутствуют; полная разбивка Base/Resolve/OIT, queue waits и critical path не подтверждена. |
| 27 — Test Scene | Не подтверждено | `forward_rendering_test.ges` в проверенной ветке не обнаружена; нужна комплексная сцена из этапа. |
| 28 — Automated Tests | Частично | В feature изменены `resources/tests.rs`, `shader_graph/tests/lighting.rs`; тестовый исходник не равен доказательству успешного запуска. |
| 29 — GPU A/B | Не подтверждено | Нет подтверждённых в этом аудите свежих A/B-замеров новой feature-архитектуры. Цель 60 FPS не считается достигнутой. |
| 30 — Production Readiness | Не подтверждено | Нет подтверждённой полной Debug/Release, fmt/test и GPU-smoke приёмки feature-ветки. |

### Дополнение: проверенная история локальной feature-ветки

Исходный снимок таблицы выше сделан до слияния. На компьютере обнаружены дополнительные коммиты `6a974a806`–`f078ce7dd` поверх `de0640047` (всего семь новых коммитов). Слияние включает эти исправления, не меняя назначенного другой работе каталога `worker-05`.

- В `66eb4285` устранено несовпадение opaque depth и GBuffer для экранного шейдинга.
- `9a82854b` исправляет SSR R2 temporal sampling и sky mask; `052b2393` — invariant clip depth у deformable motion.
- В `599c3436` добавлены GPU-проверки матрицы Deferred/Forward SSR; в `8a8ef43b` — GI matrix и проверка SSRTGI convergence.
- `f078ce7dd` добавляет аудит ресурсов и GPU-профиль. Доказательства и измерения приведены в [FORWARD_RENDERING_AUDIT_20261213.md](FORWARD_RENDERING_AUDIT_20261213.md) и сохранённых логах; полный end-to-end A/B и приёмка всех 30 этапов остаются открытыми.
### Ближайшие обязательные действия

1. **Не считать фазу I закрытой** по наличию `forward_opaque_base` и `forward_opaque_resolve` в исходниках.
2. После слияния Forward-кода с master проверить согласованность зависимостей, отсутствие регрессий и актуальность ресурсных контрактов. Не изменять рабочий каталог worker-05 другого агента.
3. Через Desktop Commander на разрешённом, свободном рабочем каталоге выполнить `cargo fmt --check`, `cargo test`, Debug/Release сборки; затем GPU smoke и A/B для Deferred↔Forward SSR/GI, экранных SG нод и PathTrace.
4. Проверить, что `indirect_apply` после Base не вызывает двойного indirect, `gi_apply` работает с GBuffer Forward, а selective late redraw не стирает итоговый SSR/GI.
5. Только после подтверждения проверки отмечать чекбоксы этапов 1–6 и обновлять SHA/логи; далее начать P0 глубины/прозрачности (этапы 11–12), сохраняя зависимости этапов 7–10.
6. Не использовать `Workspaces/worker-05` без проверки его назначения: во время аудита он связан с `feature/forward-pass-ordering`. Этот отчёт **не меняет его файлы**.

**Выполненная проверка:** удалённое чтение GitHub исходников и сравнение веток; Desktop Commander использован только для чтения статуса локального master и списка рабочих деревьев. Функциональные/визуальные тесты и GPU-бенчмарки в рамках обновления документа не запускались.

---

### Этап 13 — сортировка прозрачных Shader Graph чанков

Индексы стекольных Shader Graph/секционных бакетов сортируются по глубине
в координатах камеры с детерминированным tie-break; каждый GraphDraw получает
ключ из своего чанка, а не первого инстанса всего бакета. Для planar-отражения
ключ берётся по самому дальнему инстансу чанка относительно зеркальной камеры.

**Ограничение:** это улучшение bucket sorting, не глобальная сортировка
GPU-indirect-пути и не полноценный OIT. Строгий порядок пересекающихся
полупрозрачных слоёв и независимая сортировка содержимого зеркальных чанков
остаются открытыми.

### Этап 21 — консервативная защита split/native async

`Topology::concurrent_hazards` классифицирует RAW/WAR/WAW между двумя
диапазонами GPU-очередей. `FrameSchedule::canonical` теперь отказывается
от split-расписания, если независимый `graphics_mid` конфликтует с
`compute_ssao` по документированному ресурсу. Физические очереди и
разделяемые mip-подресурсы по-прежнему требуют аппаратной проверки. Для
неизвестных таблице ресурсов этот тест не заменяет GPU-валидацию и полную
инвентаризацию этапа 21.

### Изменение планировщика 14.12.2026 — проверка Forward-зависимостей

`FrameSchedule::canonical` теперь принимает только точный канонический
список стадий, а не произвольную перестановку внутри сегментов. Это
исключает исполнение split/native async при нарушении порядка
`forward_opaque_base → SSR → GI` и
`forward_scene_color_pyramid → forward_transparent`.
`EncodePlan::from_ranges` также принудительно пропускает прозрачный draw,
если его HDR-пирамида пропущена вручную, отсутствует или стоит после
потребителя. Добавлены модульные тесты на перестановку и зависимый skip.

Это частичное устранение рисков этапа 21: полный анализ RAW/WAR/WAW,
настоящий автоматический планировщик и аппаратная проверка async
остаются открытыми.

### Изменение кода 14.12.2026 — отдельная HDR-пирамида прозрачности

В `master` выделена стадия `forward_scene_color_pyramid` перед
`forward_transparent`: она готовит `scene_color` и mip-цепочки
`scene_color` / `gi_applied` после тумана, distortion и material post-fog.
Прозрачный проход читает неизменный snapshot и больше не владеет его
подготовкой. Оба GPU-прохода пропускаются при отсутствии прозрачных
инстансов, выключенном стекле и в PathTrace. Обновлены статические
SameFrame-зависимости и регрессионные проверки порядка.

Это **часть этапа 12**, не полная реализация Pre-Refraction / OIT /
Layered Refraction: на текущем этапе рендер стекла по-прежнему использует
один снимок фона для всех прозрачных слоёв. Полную GPU-приёмку нельзя
считать выполненной, пока Desktop Commander не проведёт сборку и тесты.

## 1. Цель и исходное состояние

Hybrid Clustered Deferred + Forward Rendering: общий HDR-радианс, освещение, тени, SSR/GI и корректная композиция прозрачности без обязательного повторного шейдинга всей Forward-геометрии.

**Историческая архитектура master при первоначальном аудите 11.12.2026; отдельная feature-ветка уже меняет порядок (§0).**

По статическому аудиту: `stage/frame_data.rs::default_stages()` задаёт фиксированный порядок. `render_graph.rs` отражает топологию для диагностики, но не является самостоятельным планировщиком.
Текущий существенный порядок:

```text
Depth Prepass / Shadows -> GBuffer / Decals -> Glass Depth / Depth Pyramid
-> SSAO / SAO / Shadow TAA -> Deferred Light -> Indirect Apply / Sky
-> SSR -> SSR Accumulate -> GI Trace -> GI Apply -> Custom Indirect
-> Forward Lit -> Material Passes Post Light -> Particles -> Volumetric Fog
-> Particles Distortion -> Material Passes Post Fog -> Forward Transparent
-> Editor Overlays -> TAA -> HDR Post -> Tone Mapping
```

- `passes/forward_lit.rs` записывает поверх `gi_applied` после SSR/GI. Поэтому источник экранного радианса не содержит актуального цвета Forward-объектов, а поздняя замена цвета не сохраняет автоматически экранные вклады.
- `mesh_forward_fill.wgsl` уже формирует глубину, velocity, mask с MASK_BIT_FORWARD, нормали и roughness; необходим аудит остальных материальных каналов и вариантов.
- `passes/forward.rs` копирует fogged в scene_color, строит mip-цепочки и рисует стекло до TAA. Это правильная основа преломлений, но отдельные режимы обычной прозрачности, многослойной рефракции и сортировки требуют проверки/расширения.
- `glass_depth` объединяет непрозрачную и прозрачную глубину до SSR/GI, что может приводить к несовпадению глубины с G-Buffer.
- Прозрачная деформируемая геометрия уже имеет специальный вызов записи motion vectors; корректность многослойной композиции не подтверждена.
- Результаты основаны на статическом чтении исходников; GPU-поведение и полный паритет не подтверждены.

## 2. Правила реализации

- Работа непосредственно в master; не создавать worktree или дополнительные ветки. Сборка и тестирование на пользовательском ПК через Desktop Commander. Сохранять логи.
- Существующие сцены, материалы, Shader Graph, render path и PathTrace должны сохранять совместимость. Изменения форматов требуют миграции и fallback.
- Приоритет P0 — обязательные исправления корректности; P1 — расширения. Все чекбоксы ниже означают предстоящую работу, а не отсутствие любого ранее реализованного компонента.
- Каждый этап закрывается только после выполнения критериев, тестов и фиксации результатов. Статический анализ не заменяет GPU-проверку. Непроверенные backend/режимы обозначать явно.
- Не переносить forward_lit механически: он пишет gi_applied, создаваемый позднее. Разделить базовый радианс и позднюю композицию.
- Для графов, читающих SSR/GI текущего кадра, исключить циклическую зависимость: ранний proxy/base, поздний resolve; явно отличать историю предыдущего кадра. Не допускать двойного света.
- Не добавлять обязательный второй draw для обычных Forward-материалов. Сначала переиспользовать имеющиеся буферы и инфраструктуру.

## 3. Целевой порядок (логические стадии)

```text
Geometry Preparation / Culling / Deformation
Depth Prepass / Shadows
GBuffer / Forward Geometry Data / Decals
Opaque HiZ / AO / Clustered Lights / Probes
Deferred Lighting / Indirect Base / Sky
Forward Opaque Base -> light_buffer
SSR / RT Reflections -> SSR Accumulate
GI Trace / GI Apply
Custom Indirect / Forward Opaque Resolve (только необходимые варианты)
SSS / Material Passes Post Opaque
Volumetric Lighting / Fog
Forward Pre-Refraction
Scene Color Pyramid
Forward Refraction
Forward Transparent / OIT
Transparency / Velocity Resolve
Temporal Reconstruction
HDR Post Processing / Tone Mapping / UI / Present
```

Логическая схема: физическое расписание и место трассировки/resolve уточняются по ресурсным зависимостям. Частицы и distortion распределяются по точкам композиции согласно материалу. Прозрачный туман вычисляется на собственной глубине фрагмента; порядок не должен приводить к повторному затуманиванию.

## 4. Фаза I — Forward Opaque (этапы 1–6, P0)

### Этап 1. Аудит зависимостей конвейера
- [ ] Инвентаризировать чтения/записи light_buffer, gi_applied, ssr_acc, ssr_delta, depth_merged, G-Buffer и history. Проверить bind groups, форматы, usage, async queue/split schedule и debug/pathtrace gates.
- [ ] Классифицировать графы, требующие текущие SSR/GI; фиксировать исходные GPU-замеры, изображения и настройки.
- Критерий: карта зависимостей, список циклов/рисков и воспроизводимый baseline (либо явно зарегистрированный blocker).

### Этап 2. Forward Geometry Prepass

14.12.2026 — этап открыт. Исправлена потеря покрытия mesh blend у Forward
при нулевом cutoff и отсутствии Deferred. В `mesh_blend_smoke` режимы
`GRAPHON_MESH_BLEND_FORWARD_SG=1` и `all` проверяют Deferred и Forward пол,
маску R32Uint, сохранение ID, отключение mesh blend и принудительный prepass.
Режимы `late` и `limited` проверяют граф со смещением вершин и нодой SSR
при выключенном SSR, с нативным лимитом текстур и с лимитом 32.
Отдельно проверены статическая двусторонняя ткань и тесселяция
(`GRAPHON_FORWARD_OPAQUE_SMOKE=0/1` для `cloth_two_sided_smoke` и
`tess_smoke`), паритет фаз hashed alpha на листве. Остаётся GPU-проверка
анимированного skin/morph, динамической ткани и смены топологии.

- [ ] Гарантировать корректные depth, normal, roughness, metallic, albedo/F0, motion vectors, object ID/mask, material classification и параметры indirect для всех нужных потребителей; не требовать полного G-Buffer, если достаточно компактного контракта.
- [ ] Согласовать Alpha Test/Hash, LOD, Skinning, Morph, Cloth, Tessellation, Vertex Displacement и пользовательские vertex-варианты между depth/fill/shading/shadow.
- Критерий: достоверные данные Forward в SSR/GI/AO/temporal без ложных пикселей и расхождения покрытия.

### Этап 3. Forward Opaque Base
- [ ] Добавить forward_opaque_base после формирования базового Deferred/sky HDR, до SSR; писать light_buffer (Load/Store), использовать существующую read-only depth и корректное покрытие.
- [ ] Общий прямой свет, эмиссия и согласованный базовый indirect; явно исключить ошибочный Deferred-шейдинг Forward-пикселей и двойной IBL.
- Критерий: SSR-вход содержит правильный актуальный цвет обоих render paths; отсутствуют дырки и двойное освещение.

### Этап 4. SSR
- [ ] Поддержать Deferred->Forward, Forward->Deferred и Forward->Forward отражения; корректные normal/roughness/F0/BRDF, self-hit rejection и material mask.
- [ ] Согласовать SSR accumulation, RT/BVH fallback и Reflection Probes, применять отражение единожды.
- Критерий: тестовая матрица источников/приёмников отражений, актуальный HDR и корректный fallback.

### Этап 5. GI
- [ ] Включить актуальный Forward-радианс в gi_trace, включая эмиссию; корректно применять экранный GI/AO, Directional SH GI, согласовать RT GI/APV и IBL.
- [ ] Исключить двойной indirect, неверный albedo и циклические зависимости.
- Критерий: Forward передаёт и получает непрямой свет в пределах поддерживаемых алгоритмов, без двойного вклада.

### Этап 6. Forward Opaque Resolve
- [ ] Композиция SSR/GI после их расчёта; стандартные материалы используют общий экранный resolve при совместимом контракте.
- [ ] Поздний геометрический redraw только для Shader Graph/Custom Lighting, которым нужны результаты текущего кадра; сохранить корректный цвет и компоненты освещения.
- Критерий: gi_applied не теряет SSR/GI; нет обязательного удвоения draw для обычного Forward.

## 5. Фаза II — унификация освещения (этапы 7–10)

### Этап 7. Shared Lighting Infrastructure (P0)
- [ ] Общие Clustered Light Grid, BRDF/BSDF, Shadow Atlas, VGSF, GI, Reflection Probes, Contact Shadows, Volumetric Lighting; унифицировать shading contracts и bind groups без повторного построения списков света.
- Критерий: паритет стандартных материалов и переиспользование общих ресурсов.

### Этап 8. Тени и VGSF (P0)
- [ ] Shadow Attenuation, CSM, Point Shadows, Contact/RT Shadows, VGSF и temporal filtering для Forward Opaque; прозрачный Forward с собственной глубиной либо явным корректным fallback.
- Критерий: сопоставимое качество теней и отсутствие чтения чужой экранной маски глубины.

### Этап 9. SSS и специальные модели (P1)
- [ ] Screen-space SSS, отдельный diffuse contribution, translucency, Clear Coat, Anisotropic BRDF, Custom Lighting и emissive.
- Критерий: специальные материалы согласованы с HDR и без дублирования света.

### Этап 10. Многопроходные материалы (P1)
- [ ] Добавить/согласовать injection points PreLighting, PostOpaqueBase, PostSSR, PostGI, PostOpaqueResolve, PreRefraction, PostRefraction, PostTransparency, PreTemporal, PostTemporal.
- [ ] Валидировать доступность ресурсов, запрет read/write alias, историю и миграцию прежних pass lists.
- Критерий: предсказуемое исполнение и диагностируемые ошибки зависимостей.

## 6. Фаза III — прозрачность (этапы 11–16)

### Этап 11. Разделение глубины (P0)
- [ ] Развести OpaqueDepth/OpaqueHiZ, TransparentDepth/опциональный TransparentHiZ, CompositeDepth; корректно выбрать ресурс для SSR, GI, AO, culling, refraction и постэффектов.
- Критерий: нормали/материал и глубина принадлежат одной поверхности либо явно разделены; стекло не вызывает ложные непрозрачные окклюзии.

### Этап 12. Разделение Forward Transparent (P0)
- [ ] ForwardPreRefraction, SceneColorPyramid, ForwardRefraction, ForwardTransparent, TransparencyResolve. Стандартный alpha blend не использует принудительно стекольный BRDF.
- Критерий: независимые режимы материалов, корректные HDR snapshots и blending.

### Этап 13. Сортировка (P1)
- [x] Единый transparent draw stream для default PBR и Shader Graph; смешанные Alpha/Additive/Replace кадры разворачиваются до per-instance draw и глобально сортируются back-to-front по view depth со стабильным tie-breaker.
- [ ] Render queue / sort priority и GPU sort/indirect для очень больших наборов; текущий sorted stream ограничен общей ёмкостью `MAX_GRAPH_DRAWS` и явно логирует переполнение.
- Критерий: корректно сортируемые слои не зависят от регистрации мешей; пересечения используют OIT или явный fallback.

### Этап 14. Order-Independent Transparency (P1)
- [x] Weighted Blended OIT для чистых Shader Graph Alpha/Additive кадров: RGBA16F accumulation/revealage/additive, order-independent resolve поверх frozen HDR scene color.
- [x] Sorted Alpha fallback для любого кадра с Replace/refraction: все transparent материалы исполняются одним back-to-front stream, без фазового разрыва Alpha→Refraction.
- [ ] Layered OIT/K-Buffer, специализированная layered refraction, MSAA/backend quality matrix и bounded-layer overflow policy.
- Критерий: тесты порядка, пересекающихся слоёв и переполнения; документированная точность приближённых режимов.

### Этап 15. Многослойные преломления (P1)
- [ ] IOR, Thickness, Beer–Lambert Absorption, Rough Refraction, Total Internal Reflection, Chromatic Dispersion, взаимное преломление; RT Refraction при поддержке backend.
- [ ] Ограничить число слоёв/VRAM, адаптивное качество и безопасное переполнение.
- Критерий: согласованные физические параметры и тест нескольких слоёв с корректными ограничениями screen-space метода.

### Этап 16. Volumetric Fog (P1)
- [ ] Выборка интегрированного scattering/transmittance на глубине прозрачного фрагмента; стекло, вода, ткань, частицы, локальный туман, атмосфера.
- Критерий: корректная композиция без повторного применения тумана.

## 7. Фаза IV — временная реконструкция (этапы 17–18)

### Этап 17. Transparent Motion Vectors (P0)

**Реализация в текущем рабочем master (15.12.2026; Debug build и изолированные GPU-тесты DX12 пройдены):** единый прозрачный RGBA16F motion accumulator, прозрачные rigid-объекты и GPU-deformable геометрия получают скорость из current/previous ViewProjection, model и GPU-истории вершин. Слои накапливаются alpha-over в том же порядке и с тем же HDR snapshot, что и цвет; при OIT используется детерминированный отсортированный поток. Точное Shader Graph alpha/discard выполняется повторно на motion fragment. Топологический reset обнуляет скорость повреждённой геометрии, после чего выполняется один RG16F velocity resolve поверх opaque перед TAA.

**Границы контракта:** ветки Glass для skin/morph пока не реализуют самостоятельные skin/morph vertex transforms (их нельзя корректно учитывать только в velocity); при tessellation/LOD с несовместимой топологией предыдущая GPU-вершина не читается. Полноценные reactive mask, velocity confidence и temporal rejection относятся к этапу 18. Наличие кода не равно GPU-acceptance; Stage 17 нельзя считать полностью закрытым без этих проверок.

- [ ] Rigid, Skinned, Morph, Cloth, Vertex Displacement; alpha-weighted/layer-aware velocity, обработка разрыва ткани и смены топологии.
- [ ] Velocity confidence или отдельная история при неоднозначном движении; не считать усреднённую скорость точной для всех слоёв.
- Критерий: корректные motion vectors и rejection на динамических прозрачных объектах.

**Исправления от 15.12.2026:** taa.wgsl теперь использует накопленную premultiplied transparent motion/coverage при репроекции пикселей с opaque depth = 1 (стекло на фоне неба), смешивая motion прозрачной геометрии и motion открытого неба. Bind group обоих ping-pong TAA, layout и render-graph dependency синхронизированы. Motion accumulator очищается каждый кадр, включая кадры без прозрачных объектов; refractive fallback учитывает ошибки скомпилированного Shader Graph. Добавлен регрессионный тест контракта TAA. Weighted OIT теперь изолирует прозрачные инстансы для упорядоченного motion alpha-over. Исправлена регистрация transparent_motion в Render Graph. Проверено 17/17 тестов Render Graph и 2/2 GPU-теста DX12 (двойной прозрачный слой и создание motion pipelines), Debug-сборка успешна; полный прогон lib-тестов 978/978 успешен после исправления round-trip импортёра ScreenProbe (многошаговая эмиссия ray/hit/uv). Полная GPU visual acceptance сцены и не реализованные skin/morph glass-пути требуют самостоятельного завершения.
### Этап 18. Temporal Transparency Reconstruction (P1)
- [ ] Reactive/Transparency/Disocclusion masks, Velocity Confidence, History Rejection/Clamping, Dithering Reconstruction, Strict Two-Frame Resolve, Temporal Upscaling.
- Критерий: уменьшение ghosting и мерцания без чрезмерного размытия, без конфликтующего владения temporal history.

## 8. Фаза V — Shader Graph и редактор (этапы 19–20)

### Этап 19. Генерация Shader Passes (P0)
- [ ] Автоматические варианты DepthOnly, DepthNormals, ShadowCaster, GBuffer, ForwardOpaqueBase, ForwardOpaqueResolve, ForwardPreRefraction, ForwardRefraction, ForwardTransparent, ForwardOIT, TransparentDepth, MotionVectors, TransparentMotionVectors, Distortion, Volumetric.
- [ ] Семантический анализ зависимостей от screen-space ресурсов, late-pass classification, validation и кэширование вариантов; диагностировать несовместимые ноды вместо молчаливого упрощения.
- Критерий: компиляция и GPU-паритет всех поддерживаемых вариантов; сохранение совместимости прежних графов.

### Этап 20. Настройки (P1)
- [ ] Material Inspector: Render Path (Auto/Deferred/Forward), Surface Type, Transparency Mode, Render Queue, Sort Priority, Receive Shadows/GI/SSR, Motion Vectors, Volumetric Fog, Transparent Depth, Reactive Mask.
- [ ] Debug Views, визуализация pipeline, ошибки компиляции и миграция сериализации.
- Критерий: настройки реально меняют исполняемый pipeline и сохраняются при перезагрузке проекта.

## 9. Фаза VI — GPU-архитектура и оптимизация (этапы 21–26)

| Этап | Задачи | Критерий |
|---|---|---|
| 21 — Resource Scheduling | RAW/WAR/WAW, lifecycle, барьеры и синхронизация, актуализация render_graph и encode_plan | Нет stale/uninitialized reads и конфликтов; тесты расписаний |
| 22 — Async Compute | SSR/GI/VGSF/OIT Resolve только при допустимых зависимостях, queue ownership и fallback | GPU parity, измеренные queue waits и critical path |
| 23 — GPU-driven Forward | GPU culling, indirect draw, sort, batching, пустые стадии | Корректность draw-list/LOD и измерение CPU/GPU |
| 24 — Память | Transient resources, безопасный reuse/alias при поддержке API, компактные OIT buffers | Измерение VRAM и отсутствие alias hazards |
| 25 — Adaptive Quality | SSR/GI resolution, число слоёв OIT, adaptive dispatch | Стабильное качество/время, отсутствие temporal regressions |
| 26 — Profiling | GPU timestamps, bandwidth, overdraw, draw calls, queue waits, VRAM | Отдельные счётчики Base/Resolve/Transparency и воспроизводимый отчёт |

- [ ] Этап 21.
- [ ] Этап 22.
- [ ] Этап 23.
- [ ] Этап 24.
- [ ] Этап 25.
- [ ] Этап 26.

## 10. Фаза VII — тестирование (этапы 27–30)

### Этап 27. Комплексная сцена
- [ ] Создать forward_rendering_test.ges с парными Deferred/Forward PBR, всеми комбинациями отражений, эмиссией/GI, clustered point lights, CSM/VGSF/contact shadows, перекрывающимся стеклом, прозрачной тканью, частицами/дымом, анимацией, разрезаемой тканью, tessellation, custom lighting и multipass.
- Критерий: каждая область имеет проверяемые контрольные объекты/камеру/настройки.

### Этап 28. Автоматические тесты
- [ ] Порядок стадий, resource validity и отсутствие циклов same-frame; WGSL/Naga, depth/velocity parity, lighting composition, alpha/OIT, K-Buffer overflow, history/rejection, PathTrace, миграция материалов и сцен; async и обычное расписание.
- Критерий: тесты проверяют семантику, а не только наличие модулей; добавлять на каждом этапе, не откладывать до конца.

### Этап 29. Физический GPU и производительность
- [ ] RTX 4070 Ti, hardware_gpu=true; A/B при одинаковой сцене, разрешении, API, настройках и прогреве, записать драйвер/версию/коммит. Замерить FPS, median/p95/p99 frame times, CPU/GPU critical path, Forward Base/Resolve, SSR/GI/OIT, queue waits и VRAM.
- Цель: стабильные 60+ FPS (16,67 мс на кадр) на согласованной полной сцене; это проектный целевой бюджет, не измеренный результат. Фиксировать регрессии отдельно.
- Критерий: реальные GPU-логи и визуальная проверка; никакой декларации успеха без измерений.

### Этап 30. Production Readiness
- [ ] Debug/Release, cargo fmt, cargo test, GPU smoke, regression suite, документация и сохранённые логи; сборка через Desktop Commander, без worktree.
- Критерий: все обязательные проверки успешны или явно указаны незакрытые блокеры, никакого ложного статуса «выполнено».

## 11. Основные места изменений

| Файл/модуль | Назначение |
|---|---|
| crates/graphon_render/src/stage/frame_data.rs | default_stages и контракты кадра |
| crates/graphon_render/src/stage/encode_plan.rs | GPU scheduling |
| crates/graphon_render/src/stage/renderer_encode.rs | подготовка draw/queue и данные кадра |
| crates/graphon_render/src/passes/forward_lit.rs | Base/Resolve |
| crates/graphon_render/src/passes/forward.rs | Refraction/Transparency |
| crates/graphon_render/src/passes/gbuffer.rs | Forward geometry data |
| crates/graphon_render/src/render_graph.rs | topology/dependencies |
| crates/graphon_render/src/resources | targets, pipeline layouts и bind groups |
| shaders/mesh_forward.wgsl, shaders/mesh_forward_fill.wgsl | material/geometry contracts |
| shaders/ssr.wgsl, SSR/GI shaders и passes | radiance, resolve, history |
| graphon_render::deformable_gpu | transparent motion и cloth |
| Shader Graph / Material Pass System / editor | генерация вариантов, UI и миграция |

## 12. Очерёдность и контроль завершения

1. Этапы 1–6 — основной дефект Forward Opaque. Зависимости и необходимые варианты Shader Graph из этапа 19, тесты этапа 28 и профилирование этапа 26 вводить сразу, по мере реализации.
2. Этапы 7–10 — общий lighting и multipass.
3. Этапы 11–16 — корректная глубина и прозрачность.
4. Этапы 17–18 — temporal stability.
5. Этапы 19–20 — полная интеграция графов и редактора.
6. Этапы 21–26 — GPU scheduling и оптимизация; синхронизацию проверять при каждом изменении стадий.
7. Этапы 27–30 — итоговые комплексные проверки.

Для каждого этапа записывать commit SHA, изменённые файлы, команды/результаты тестов, GPU-логи, ограничения и оставшиеся пункты. При необходимости обновлять этот документ в том же коммите. Сначала корректность, затем оптимизация.

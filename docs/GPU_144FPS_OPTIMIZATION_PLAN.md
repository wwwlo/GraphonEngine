# GPU 1440p / 144 Hz — план оптимизации

> Для исполнения по этапам агентами: superpowers:subagent-driven-development либо superpowers:executing-plans. Каждая гипотеза проверяется независимо до принятия в production.

**Цель:** повысить стабильность рендера в `test_terrain.ges` при 2560×1440, Render Scale 1,0, камера №1, GI Off, без изменения качества, очереди и задержки вывода.

**Архитектура:** оптимизировать критический GPU-интервал, а не скрывать его при помощи лимита FPS, увеличения swapchain или отключения эффектов. Выигрыши отдельных проходов проверяются на полном кадре и по реально показанным кадрам.

**Стек:** Rust, WGSL, wgpu/Vulkan, RTX 4070 Ti, GraphonEngine.
**Исходные измерения:** `docs/FRAME_PACING_144HZ_DEADLINE.md`, `docs/WIN32_FENCE_FRAME_PACING.md`, `docs/GEOMETRY_OVERDRAW.md`, `docs/FRAME_PACING_GPU_QUEUE.md`.

## Бюджет и ограничения
- Диагностический нативный GPU end-to-end интервал p50/p95/p99: 8,390/8,620/8,745 мс.
- 140 FPS: период 7,143 мс; 144 Гц: 6,944 мс. Требуется около 1,48–1,68 мс по p95 и 1,60–1,80 мс по p99. Целевой запас: p95 ≤6,7 мс, p99 ≤6,94 мс.
- p50 размеченных проходов: G-buffer 1,470; Forward Lit 0,770; Fog Apply 0,724; SSR fallback 0,506 мс. Это не независимые гарантии выигрыша.
- Цели экономии ниже — инженерные гипотезы, не измеренные результаты; не складывать их как обещание.
- Работать в существующем master, без worktree; Debug, не более 8 задач сборки; аппаратные тесты на NVIDIA. Не возвращать GRAPHON_INSTANCE_CHANGE_CACHE.
- Сохранить Render Scale=1,0, качество/семантику эффектов, GI Off для основной приёмки, обычный startup, три изображения swapchain и latency 2. Не менять DWM, драйвер, частоту дисплея или пользовательские prefs/CSV. Проверять GI/динамику отдельными correctness fixtures.

## P0.1. Единый эталон GPU и пропуски в timeline
- [ ] Зафиксировать обычный полноэкранный запуск Immediate и 600 прогретых кадров, два повтора с обратным порядком пар.
- [ ] Разделить полное GPU-время и сумму размеченных проходов, отметить реальные интервалы/барьеры между pass, submit и завершением GPU, не считать остаток от медиан отдельным проходом.
- [ ] Получить отдельные GPU-метки G-buffer (PBR/SG/grass), Forward opaque, Fog scatter/filter/apply/volume, SSR bounds/march/zero/compact/fallback/accumulation, CSM/Shadow TAA. Счётчики shader invocations, indirect args, occupancy и pixel work только в инструментированных прогонах.
- [ ] Сохранять QPC, frame ID, viewport, timings valid/invalid, GPU queue markers, PresentMon displayed/drop. Приёмка throughput проводится с timestamp OFF.

## P0.2. SSR: GPU-driven fallback (гипотеза 0,15–0,30 мс)
Файлы: `crates/graphon_render/src/passes/ssr.rs`, `shaders/ssr_fallback.wgsl`, связанные buffers/bind groups/resources.
- [ ] RED: подтвердить реальные miss count и dispatch dimensions, включая 0 промахов, 1, нечётные размеры, все пиксели.
- [ ] После compaction сформировать GPU indirect args по фактическому счётчику промахов. Не читать счётчик на CPU. Учитывать device dispatch limits, 2D packing и overflow; нулевой список не запускает трассировку.
- [ ] Сохранить zero/reset, resource hazards, порядок SSR history, backend/typed textures и перезаполнение после resize. Сравнить raw reflection/miss/depth/final при static/cut; не уменьшать лучи/steps.
- [ ] Принять только при устойчивом выигрыше end-to-end. Если список почти всегда заполнен, задокументировать отрицательный результат и исследовать стоимость traversal отдельно.

## P0.3. G-buffer и Forward Lit (гипотеза 0,40–0,65 мс вместе)
Файлы: `crates/graphon_render/src/passes/gbuffer.rs`, `forward_lit.rs`, GPU visibility/draw membership, WGSL Surface/SG.
- [ ] Разделить PBR, Shader Graph, grass, alpha/hash, skin/deform, tessellated, MaterialPass и Forward. Посчитать FS/VS invocations, реальные пиксели, overdraw и использование атрибутов.
- [ ] Проверить, какие записи G-buffer обязательны для Depth/SSR/MV/fog/outline/MaterialPass. Не удалять Forward-специфичное заполнение без доказательства. Предыдущий патч уже устранил пустые fade draws и лишний Hi-Z.
- [ ] A/B раннего Z и стабильного front-to-back только для допустимых непрозрачных bucket; не менять результат equal-depth, alpha hash, прозрачных/рефракционных, custom WGSL. Сохранять shader-specific eligibility и GPU compaction.
- [ ] Рассмотреть устранение повторных вычислений/загрузок атрибутов между G-buffer и Forward только если одинаковые входы и семантика подтверждены; не превращать Forward в Deferred автоматически.
- [ ] Validation: byte-exact G-buffer/depth/velocity/material mask/final там, где алгоритм заявлен точным; SG, MaterialPass, transparency, grass, camera motion/cut, two-phase, hot reload, динамика.

## P0.4. Fog Apply (гипотеза 0,20–0,40 мс)
Файлы: `crates/graphon_render/src/passes/volumetric_fog.rs`, `shaders/fog_apply.wgsl`, froxel resources.
- [ ] Разделить scatter, filter, full-screen integration и SG Volume. Измерить число работоспособных срезов и depth/volume coverage; подтвердить расходы полного разрешения.
- [ ] Убрать доказуемо пустые участки, лишние загрузки и одинаковые вычисления; проверить GPU-resident prefix/integration reuse внутри кадра для froxel-колонок. Не менять шаги, jitter, плотность/экстинкцию, разрешение или форму освещения; никаких аппроксимаций без отдельного согласования.
- [ ] Для выключенного тумана отдельно проверить эквивалентный passthrough/zero mask без лишней GPU работы; это не считать выигрышем при включённом тумане.
- [ ] Проверить плотность, небо, глубину, локальные объёмы, движение камеры, прозрачность, SSAO/TAA reactive mask, half/odd extents, history invalidation, отсутствие RAW/WAR/WAW.

## P1.5. CSM/Shadow TAA и GPU-gaps (остаточный бюджет 0,25–0,50 мс, измерять)
- [ ] Только после P0 повторить baseline. Измерить стоимость каждого каскада, shadow cull и denoise; отделить реальную работу от барьеров/очередей.
- [ ] Консервативно обновлять каскад только с доказуемо идентичными snapped matrices, caster/alpha/material generations, displacement и animation; учесть частичное обновление atlas, history, движение света/камеры. Если выигрыш не воспроизводится, не включать кэш.
- [ ] Исследовать timeline gaps, необязательные clear/copy/barrier; сохранять зависимости Graph, очередность, RAW/WAR/WAW, async semantics. Не менять fence/очередь для косметического выигрыша.
- [ ] Отдельно изучить чистую CPU подготовку перед Acquire с поколением ресурсов, только если измерена задержка и сохраняется возраст снапшота; late-acquire не реализовать простой перестановкой.

## P0.6. Итоговая A/B приёмка
- [ ] Выполнять каждый принятый этап на одной сцене и камере, 600 stable frames × 2 обратных пары, GPU OFF плюс отдельный ON; фиксировать native image count, фактический PresentMode, average FPS, p50/p95/p99, 1% lows, p95 абсолютной разницы соседних интервалов, dropped/displayed, P→display p95.
- [ ] Запускать target regression tests, `cargo test --locked -j 8 -p graphon_render --lib`, необходимые Debug smoke и visual parity. Отдельно указывать уже известные baseline failures, не ослаблять assert.
- [ ] Приёмка 140+: ≥140 реальных показов/с на тестовом 144-Гц пути. Для практически ровных 144 Гц: 1-vblank cadence (≥99% интервалов), displayed p99 около 6,94 мс, без увеличения очереди и Present→display latency относительно исходного path. Даже ровные 140 FPS на 144 Гц не гарантируют один vblank на кадр.
- [ ] Не принимать изменение, которое выиграло microbenchmark, но ухудшило p95/p99 полного GPU, отображение, качество, VRAM/residency или latency. Документировать raw CSV и контрольные captures. По итогам предложить коммит только по запросу.

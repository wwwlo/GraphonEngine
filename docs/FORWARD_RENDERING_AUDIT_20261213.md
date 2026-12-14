# Forward Rendering — аудит ресурсных зависимостей (13.12.2026)

**Рабочая ветка:** `feature/forward-pass-ordering`, каталог `Workspaces/worker-05`.
**Проверенная ревизия до аудита:** `de064004`.
**Статус:** статический аудит и регрессионные проверки; визуальный и производительный baseline GPU отдельно.

## Фактическая последовательность

Источник порядка — `crates/graphon_render/src/stage/frame_data.rs::default_stages()`.
`render_graph.rs::Topology` представляет диагностическую двудольную модель, **не планировщик исполнения**. `encode_plan.rs` разбивает канонический порядок на непрерывные сегменты; multi-command-buffer отправка сохраняет порядок. Выделенная compute-очередь — отдельный opt-in путь с синхронизацией.

Критическая цепочка непрозрачного цвета:

```text
gbuffer / forward geometry fill
  → glass_depth → depth_pyramid → ssao / sao
  → shadow_taa → deferred_light → sky
  → forward_opaque_base (light_buffer, Load/Store)
  → indirect_apply (light_buffer)
  → ssr → ssr_accumulate (ssr_acc и ssr_delta)
  → gi_trace → gi_apply (gi_applied)
  → custom_indirect → forward_opaque_resolve (выборочный Shader Graph redraw)
  → material_passes_post_light → particles → fog → transparency → temporal
```

## Карта зависимостей

| Ресурс | Писатель текущего кадра | Читатели / инвариант |
|---|---|---|
| `light_buffer` | `gbuffer`/световые накопители, `deferred_light`, `sky`, `forward_opaque_base`, `indirect_apply` | `ssr` и `ssr_accumulate` должны видеть Forward HDR того же кадра; `gi_trace` также читает его. Аддитивные записи используют `LoadOp::Load`. |
| `gbuffer0/1/2` | `gbuffer`, Forward fill, `decals` | GBuffer normal/roughness/F0/metallic должны соответствовать одной поверхности с выбранной глубиной. |
| `depth` | depth prepass и GBuffer | Непрозрачная глубина нужна Forward depth test, temporal SSR, GI Apply, SG redraw; стекло не должно подменять её без согласования GBuffer. |
| `depth_merged` | `glass_depth` (копия opaque + глубина стекла) | `depth_pyramid`, `ssao`, `sao`, `ssr`, `gi_trace` потребляют её одновременно с непрозрачными атрибутами. Это выявленный P0-риск несогласованности. |
| `ssr_acc` | `ssr_accumulate` | `gi_trace`, `gi_apply` читают накопленный композит текущего кадра, не сырой `reflect`. |
| `ssr_delta` | `ssr_accumulate` | Внутри накопления читается **PrevFrame**; `custom_indirect` и `forward_opaque_resolve` читают SameFrame. Требуется ping-pong без alias текущей записи с историей. |
| `gi` | `gi_trace` | `gi_apply` и поздние Shader Graph потребители читают SameFrame. |
| `gi_applied` | `gi_apply`, `custom_indirect`, `forward_opaque_resolve`, поздние композиции | `forward_opaque_resolve` допустим только после `gi_apply`; стандартная Forward-геометрия не перерисовывается. |
| `velocity` и `mask` | GBuffer и Forward fill | Temporal-реконструкция, SSR accumulation и Shadow TAA должны получать согласованные идентификаторы и движение. |

## Выявленные риски и зависимости исправлений

1. **P0: смешение стеклянной глубины с opaque-GBuffer.** `glass_depth` исполняется перед SSR/GI/AO; normal, roughness, metallic, F0 при этом остаются от непрозрачной поверхности. Требуется разделить OpaqueDepth/HiZ и TransparentDepth/HiZ, а CompositeDepth использовать только для соответствующих потребителей (этап 11). Простая перестановка стадий недостаточна.
2. **P0: граф не выполняет валидацию RAW/WAR/WAW.** `Topology::same_frame_deps()` намеренно пропускает writer после reader, а `EncodePlan` использует фиксированный порядок. Общую проверку ресурсо-зависимостей и допуск async compute выполнить в этапе 21.
3. **P0: история SSR и GI.** `ssr_accumulate` должен считывать предыдущую `ssr_delta`, а текущую публиковать раздельно; чтение `ssr_acc` внутри `gi_trace` — только SameFrame. Добавлен отдельный регрессионный тест контрактов.
4. **P1: SG-материалы с экранными нодами.** Ветка уже имеет `forward_opaque_resolve` с выборочной поздней перерисовкой. Необходимо проверить на GPU пайплайны skinned/tessellated/alpha-test и отключённые SSR/GI (этапы 2, 4–6, 19).
5. **P1: прозрачность и temporal.** CompositeDepth, fog depth и multilayer velocity пока нельзя считать визуально подтверждёнными (этапы 12–18).

## Базовая платформа и проверки

- Доступный целевой GPU: **NVIDIA GeForce RTX 4070 Ti, 12282 MiB**, драйвер **581.80** (локальное `nvidia-smi`).
- Добавлен тест `render_graph::tests::forward_screen_space_resources_follow_producers` на порядок producers/consumers и разделение SameFrame/PrevFrame.
- Сборка `cargo test -p graphon_render --lib ...` на чистом кэше `worker-05` начата через Desktop Commander, лог: `logs/forward_stage1_baseline_20261213.log`. Результат и GPU A/B необходимо фиксировать отдельно, не считать тесты успешными до exit code 0.
- Реальные FPS, p95/p99, VRAM, GPU timestamps и скриншоты baseline этой ревизии **пока не измерены**. Без них этап 1 не закрывается полностью, даже если статические тесты проходят.

## Исправление контракта глубины (тот же день, незавершённый этап 11)

- В непрозрачных потребителях SSR/SSR fallback, GI Apply, GTAO/SAO, Opaque HiZ и AO-денойза `rt.depth_merged` заменена на `rt.depth` — теперь глубина соответствует GBuffer0/1/2.
- `glass_depth` продолжает формировать `rt.depth_merged`; она остаётся доступной DOF, flares, debug/composite и независимым эффектам прозрачности.
- Обновлены диагностические SameFrame-рёбра `render_graph.rs` и добавлен тест `opaque_screen_space_stages_read_opaque_depth`.
- Это **не завершение этапа 11**: отдельные TransparentDepth/TransparentHiZ, многослойные поверхности, режимы refraction и GPU A/B-проверки ещё требуются. Публиковать результат как полностью проверенный нельзя.

## SSR temporal: исправление и проверка на RTX 4070 Ti

- Исходный GPU smoke (`logs/forward_stage1_ssr_gpu_20261213.log`) выявил `E1=0.685`, `E64=0.317`, `E64/E1=0.46` и максимальную разницу «неба» 14.77. Анализ PNG показал, что прямоугольная маска верхних 45% включала яркий куб и ошибочно считала изменения SSR на нём артефактами неба.
- `ssr_temporal_smoke` теперь строит маску по **реальному DebugView::Depth** на точно той же позиции камеры, исключая соседние с геометрией пиксели и неполные блоки; порог `sky_diff <= 2.0` сохранён. Повторно измерено **327790 реальных пикселей неба, `sky_diff=0.77`** (`logs/forward_stage1_ssr_gpu_depthmask_20261213.log`).
- В `shaders/ssr.wgsl` комплементарная временная пара `0.618/0.382` заменена на 2D low-discrepancy **R2** `1/g`, `1/g²` (plastic constant). GPU smoke `logs/forward_stage4_ssr_r2_gpu_20261213.log`: `E1=0.705`, `E64=0.353`, округлённое `E64/E1=0.50`, проверка порога `>0.5` прошла; отражение `165.9` против `152.0` без SSR, шлейф к 64-му кадру `0.20`, небо `0.77`, **`СМОК OK` (exit 0)**.
- Эти smoke-проверки доказывают заявленные инварианты только на встроенной SSR-сцене. Визуальный паритет Deferred/Forward × все источники и приёмники, GPU A/B производительности и остальные 30 этапов **не подтверждены**.

## SSR: реальная матрица Deferred/Forward на RTX 4070 Ti

В `ssr_temporal_smoke` добавлены четыре варианта одной и той же сцены. Источник света, геометрия, материалы, камера и параметры SSR не меняются; выбирается только `SceneMaterial.forward` у пола (receiver) и куба (source). В этой фазе TAA/SSR temporal отключены для исключения прежней истории. Сохраняются PNG `artifacts/ssr_matrix_<receiver>_<source>_{on,off}.png`, которые можно сравнить вручную.

| Отражающая поверхность | Отражаемый объект | Средняя яркость SSR ON | SSR OFF | Вклад SSR |
|---|---|---:|---:|---:|
| Deferred | Deferred | 166.077 | 152.425 | 13.652 |
| Deferred | Forward | 165.848 | 152.412 | 13.437 |
| Forward | Deferred | 166.079 | 152.535 | 13.544 |
| Forward | Forward | 165.794 | 152.522 | 13.272 |

Лог `logs/forward_stage4_ssr_matrix_gpu_20261213.log`: **`SSR_MATRIX OK`, `СМОК OK`, exit 0**. Разброс вклада SSR — 2,8% между экстремумами в этой сцене. Контроль требует ненулевого заметного вклада (`>2`) и коридора `0.5–2.0` относительно Deferred→Deferred; это smoke, а не строгий image-diff. Проверка не доказывает полноценный RT fallback, roughness/material variants, прозрачное стекло или Path Tracing.

## Depth equality и deformable motion vectors (частичный этап 2)

- `deformable_gpu.rs` создаёт непрозрачный `deformable motion overlay` с `CompareFunction::Equal`. На целевой Vulkan-карте wgpu предупреждал об отсутствии `@invariant` у выходной clip-позиции VS: возможны расхождения глубины и пропуски velocity.
- Добавлен WGSL `@invariant` в `crates/graphon_render/shaders/deformable_motion.wgsl` и в геометрические `mesh.wgsl`, `mesh_forward.wgsl`, `mesh_forward_fill.wgsl`, чтобы глубина в цепочке prepass/GBuffer/Forward/motion была стабильной. Обновлены ровно три эталона WGSL Shader Graph, соответствующие изменённому контракту.
- Тест `deformable_gpu::tests::exact_depth_motion_pipeline_has_invariant_clip_position` гарантирует атрибут в этих четырёх источниках. Полный `cargo test -p graphon_render --lib` — **959 passed, 0 failed, 9 ignored** (`logs/forward_stage4_ssr_invariant_alltests_fixed_20261213.log`).
- Повторный физический GPU smoke (`logs/forward_stage4_ssr_r2_invariant_gpu_20261213.log`) — `СМОК OK`, **exit 0**, предупреждение wgpu про `CompareFunction::Equal` / отсутствие `@invariant` больше не возникает.
- Это устранение конкретной регрессии не означает выполнение всего этапа 2: Skinning/Morph/Cloth/Tessellation/Vertex Displacement/Alpha Test требуют проверки визуального совпадения покрытия и motion-vector parity в комплексной сцене.

## 14.12.2026 — SSRTGI, контрольные GPU-проверки

Исходный `gi_accum_smoke` (включены независимые SSR/TAA) завершался неуспешно: разница соседних кадров `0.993 → 0.848`. Это измерение смешивало истории разных подсистем и не изолировало дисперсию GI. Базовые `gi_scene_key` и copy `gi → gi_hist` проверены по коду: для статичной камеры/сцены ключ сохраняется, а история копируется после `gi_trace`.

В `crates/graphon_app/src/bin/gi_accum_smoke.rs`:
- Выделена конфигурация `configure_gi_only`: отключены SSR, SSR temporal, TAA, bloom, auto exposure; SSRTGI остаётся включённым, физические материалы и освещение сцены не заменены.
- Прогрев сокращён до 40 кадров (при лимите истории 32), измерение до 12 кадров. GPU `cargo run -p graphon_app --bin gi_accum_smoke`: **без накопления 1.787, с накоплением 0.040 (97.8% меньше), `СМОК OK`, exit 0**. Лог: `logs/forward_stage5_gi_convergence_gpu_final_20261214.log`.
- Добавлен opt-in GPU режим `GRAPHON_GI_MATRIX=1` — четыре реальные комбинации render path источника (куба) и приёмника (пола), A/B `GiMode::Ssrtgi` против `GiMode::Off`, одинаковая камера, освещение и материалы. История TAA/SSR выключена. Сохраняются PNG `artifacts/gi_matrix_<receiver>_<source>_{on,off}.png`.

| GI-приёмник | GI-источник | GI ON | GI OFF | Δ яркости |
|---|---|---:|---:|---:|
| Deferred | Deferred | 142.546 | 125.076 | 17.470 |
| Deferred | Forward | 140.818 | 125.075 | 15.743 |
| Forward | Deferred | 142.366 | 124.948 | 17.418 |
| Forward | Forward | 141.729 | 124.947 | 16.782 |

GPU лог: `logs/forward_stage5_gi_matrix_gpu_20261214.log`, результат **`GI_MATRIX OK`, `GI_MATRIX_GPU_EXIT=0`**. Принцип проверки: ненулевой вклад и отсутствие расхождения более чем вдвое относительно Deferred→Deferred; это smoke, не pixel-perfect image diff. Код проверен `cargo check -p graphon_app --bin gi_accum_smoke` (exit 0) и `rustfmt`.

Ограничение: проверены только экранный RGB SSRTGI и 12-кадровый A/B на одной сцене. Directional SH, APV, RT GI, emissive, GI+SSR+TAA в совместной композиции, динамические объекты, performance baseline и полная PBR-матрица по-прежнему требуют независимых GPU-тестов. **Этап 5 полностью не закрыт.**

## Порядок продолжения

Сначала устранить непрозрачные P0-регрессии Forward fill/base/SSR/GI/resolve (этапы 2–6) и подтвердить A/B на одной сцене. Затем унификация освещения (7–10); раздельный контракт глубины/прозрачности (11–16); temporal (17–18); Shader Graph/editor (19–20); планировщик и профилирование (21–26); полная тестовая матрица и production readiness (27–30).

## 14.12.2026 — контрольный замер перед исправлением покрытия Forward SG

Рендер ревизии `8a8ef43b`, Debug, Vulkan, RTX 4070 Ti. В PowerShell из корня worker-05:

```powershell
$env:GRAPHON_GI_PROFILE="1"
cargo run -p graphon_app --bin gi_accum_smoke
```

Встроенная сцена 1280×720, камера и материалы из `gi_accum_smoke`, SSRTGI с накоплением, без SSR, TAA, bloom и автоэкспозиции. В каждой паре сначала снимаются PNG on/off в `artifacts/gi_matrix_*.png`, затем идут 40 кадров прогрева и 120 измерений. Замер включает encode, submit и синхронное ожидание GPU. Extract, чтение изображения и present не входят. GPU — сумма измеренных пассов. Память — выделения аллокатора wgpu, резидентность в VRAM отдельно не измерялась.

| Приёмник / источник | Среднее, мс | p95 | p99 | Кадр/с | GPU, мс | Выделено, байт |
|---|---:|---:|---:|---:|---:|---:|
| Deferred / Deferred | 2,535 | 2,653 | 3,126 | 394,42 | 1,034 | 812944368 |
| Deferred / Forward | 2,562 | 2,674 | 2,768 | 390,31 | 1,025 | 812944368 |
| Forward / Deferred | 2,587 | 2,684 | 2,779 | 386,55 | 1,045 | 812944368 |
| Forward / Forward | 2,575 | 2,667 | 2,738 | 388,30 | 1,042 | 815041488 |

Лог `logs/forward_profile_20261214.log`, GI_MATRIX OK, exit 0. Во всех четырёх случаях обычные материалы обошлись без late redraw. Сравнение старого и нового конвейеров на полной сцене остаётся этапом 29.

### Уточнение карты ресурсов

- Оба late-прохода используют одну экранную группу. Помимо GI и SSR её входы включают направленные коэффициенты SH, историю геометрии, mask, GBuffer1 и контактные тени. Forward resolve повторно привязывает группу света с тенями, AO и пробами. Для стандартного Forward base нужен также depth_fade после fade_depth_copy.
- `light_buffer`, `ssr_hist_a/b` (логический ssr_acc) и mip-цепочка `gi_applied` используют light_buffer_format(). У ssr_delta_a/b всегда RGBA16Float для счётчика в alpha. GI_FORMAT используется для gi и gi_hist с COPY_SRC и COPY_DST соответственно. У depth_merged оба флага копирования и DEPTH_FORMAT. При native async совместное использование задано выборочно в render_targets.rs. Замер выше выполнен с обычным submit.
- `graph_requires_forward_late_resolve` учитывает достижимые GI/SSR и Directional GI через функции. Отдельные VGSF/contact и неподключённые ноды не требуют позднего draw. PathTrace и material override пропускают оба Forward-прохода. Замыкать зависимость через чтение записываемого mip gi_applied нельзя, сохранение прежних пикселей обеспечивает Load.

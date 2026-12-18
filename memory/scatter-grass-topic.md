---
name: scatter-grass-topic
description: Scatter/трава — CPU/GPU оптимизации, профильные результаты и открытые дефекты
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Scatter и трава

Сжато 2026-11-29; длинные benchmark-журналы заменены выводами. Артефакты остаются в `artifacts/scatter_perf/`.

## Реализованные оптимизации
- Этапы 0–3 `c1d1217`: persistent model/bounds cache, 2 m chunks, chunk reject→point test, normalized frustum planes. `camera_visibility` не фильтрует глобальный snapshot: shadows/GI/probes должны видеть offscreen casters. 8 m chunk-only отклонён — перерисовка и GPU хуже.
- Этап 5 `d00ec61`: fixed-slice записи в reusable buffers, меньше lookups; instance pack отделён от upload. Scoped 2/4 workers дали bit parity, но не p50/p95 win и удалены.
- Persistent StagingBelt `d00ec61` устранил главный Brave stall: per-write `StagingBuffer::new → DxgkQueryAdapterInfo → nvlddmkm`. Full encode p50 31.9–33.1→8.8–9.6 мс, no-scatter 26.2–27.0→3.6–3.7; large-direct=0, PNG/native async parity. Контракт — [[async-multithreading-roadmap]].
- Подробная telemetry: `GRAPHON_SCATTER_ENCODE_LOG=1/full`, OS diagnostics `GRAPHON_SCATTER_OS_LOG=1`. Win32 thread times квантованы 15.625 мс: выводы только по окнам ≥250 мс, не одиночному кадру.

## Открыто
- Transient LOD≥1 мусор в первые ~3–10 кадров: корень не найден, нужен PIX/wgpu capture (`scatter_camera_smoke`); закрытие не подтверждено.
- Per-surface materials scatter (кора+листва, surfaces=2; fail-open при `surface[0] > 1`).
- Биом-заполнение (biome fill) нет; world wind/vorticles и moving shadows, LOD/distance fade, prefab types, layer sg-params, color variation и fractional count не реализованы.
- PBR path cap `MAX_INSTANCES=4096` на `(mesh,lod)` slot: для indirect-пути лимит динамический (`list_capacity`, буфер растёт до лимитов устройства; 16 384 — только начальный резерв `INITIAL_INSTANCE_CAPACITY`).
- SpeedTree feet→meters fix и forced `SPEEDTREE_REIMPORT`; Wind weights в `.gem` требуют conv version bump и vertex layout change.
- Старые uncommitted записи scatter-v2/source/host materials/foliage transparency сверять с git, не повторять по памяти.
- План masks+biomes дважды отклонялся; при возврате предъявить новый UI plan. Вопрос stage sampling и выделение model в `graphon_scatter` не решён.

## Обновление 2026-12-18
- Shadows stage 4 сделан: динамические shadow caster lists без лимита 128, один список draw-пар на кадр, CPU-нормализованные плоскости, fused leaves-скеттер (docs/GRASS_RENDERING.md §2026-12-08, docs/CLUSTER_FOLIAGE_RENDERING.md stages 8–10; a318870e, 7be78a10).
- GPU procedural tiles: compute-генерация в канонический Object-буфер (9b667a64; `procedural_scatter.rs`, `shaders/scatter_generate.wgsl`); маски плотности, spacing-grid, slope-диапазон, весовые палитры и GPU density LOD реализованы. Биомов и vorticles нет.
- Вход GPU scatter — только тайлы (128 Б `ScatterTile`) и CPU-шаблоны; трансформы травы и видимость никогда не мапятся на CPU. Scatter на террейне работает через `test_terrain`.
- Tile-frustum culling: `GRAPHON_SCATTER_TILE_CULL` (default ON, читается один раз), консервативная сфера = тайл + максимальный template bound; нечитаемые варианты fail-open; на CSM/point-shadow membership не влияет (кастеры вне камеры остаются кандидатами).
- `FrameCommands.before_scene` — часть центрального submit, отдельного `queue.submit` нет.
- Instance DB: `InstanceId{slot,generation}`, free-list только через 3 кадра, инвалидация по scene_serial, журнал флагов CREATED/REMOVED/TRANSFORM/MATERIAL/MESH/VISIBILITY/BOUNDS; движение камеры не репакует записи; `GRAPHON_INSTANCE_DIRTY_UPLOAD=0` — только диагностический полный репак (docs/PERSISTENT_GPU_INSTANCE_DATABASE.md).
- Палитра: `GesScatterType.variants` + `variant_weights`. Кисть: мировой радиус в метрах, spacing-grid, `keep_apart_layers`, `soft_edge`, Single, mask density, re-roll/reseed.
- Foliage-иерархия: leaf 4 м/128 точек, parent 16 м, region 128 м; флаги `GRAPHON_FOLIAGE_GPU_CULL`, `GRAPHON_SCATTER_CULL`, `GRAPHON_FOLIAGE_GPU_STORAGE`, `GRAPHON_FOLIAGE_SHADOW_CULL`, `GRAPHON_FOLIAGE_SHADOW_FUSED`; shadow-иерархия включается автоматически только при ≥32 768 инстансов (`GRAPHON_FOLIAGE_SHADOW_MIN_INSTANCES`), fused-путь default.
- Density LOD: стабильный hash по 64-битному id, минимум 0.25, старт 4 px, slew 0.08/кадр; только главная камера, тени не трогает.
- Meshlet/procedural vertex pull (80 Б `ProceduralPlant`, ≤64 вершин/124 треугольника) — только source-заготовки, к passes/indirect/SG не подключены; `EXPERIMENTAL_MESH_SHADER` фиксируется лишь как adapter-advertised (docs/GPU_PROCEDURAL_GEOMETRY.md).
- Открыто: `Cull Data` p50 5.157 мс при бюджете ≤2.0 мс, основной вклад — `shadow_gpu_setup` ~3.7–4.3 мс и `forward_shadow_plan` ~0.85–1.12 мс; milestone GPU Visibility не принят (нет единой иерархии Region→Tile→Cluster→Instance, компактификация атомарным CAS вместо prefix-scan, нет именованных GPU-метрик и тестов forced-overflow/resize/teleport/point-shadow parity); `scatter_camera_smoke` падает на строгой static-flicker проверке ~1.5–1.6/255 при любом режиме culling; shadow-иерархия на 11.6k инстансов дороже fallback на ~0.04 мс.

## Проверки
A/B на одной debug сборке/сцене, warm-up и ≥100 измерений, full/no-scatter и одинаковые bookmarks. Сохранять PNG/hash, p50/p95 extract/prepare/encode/GPU и условия. Не использовать устаревший покадровый chunk count как доказательство утечки belt.

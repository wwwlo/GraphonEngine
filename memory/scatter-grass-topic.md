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
- Следующий профильный пункт — shadows stage 4: `shadow_draw_pairs` один раз, cull SG buckets по cascade frustum, дешёвый shadow LOD. Прежняя цель scatter-specific 3–4 мс не достигнута, но staging bottleneck закрыт.
- Transient LOD≥1 мусор в первые ~3–10 кадров: корень не найден, нужен PIX/wgpu capture (`scatter_camera_smoke`).
- Per-surface materials scatter (кора+листва, surfaces=2).
- Mask/biome fill, world wind/vorticles и moving shadows, LOD/distance fade, GPU-driven, prefab types, layer sg-params, color variation и fractional count.
- PBR path cap `MAX_INSTANCES=4096` на `(mesh,lod)` slot: большие поля переполнят `cs_cull` list.
- SpeedTree feet→meters fix и forced `SPEEDTREE_REIMPORT`; Wind weights в `.gem` требуют conv version bump и vertex layout change.
- Старые uncommitted записи scatter-v2/source/host materials/foliage transparency сверять с git, не повторять по памяти.
- План masks+biomes дважды отклонялся; при возврате предъявить новый UI plan. Вопрос stage sampling и выделение model в `graphon_scatter` не решён.

## Проверки
A/B на одной debug сборке/сцене, warm-up и ≥100 измерений, full/no-scatter и одинаковые bookmarks. Сохранять PNG/hash, p50/p95 extract/prepare/encode/GPU и условия. Не использовать устаревший покадровый chunk count как доказательство утечки belt.

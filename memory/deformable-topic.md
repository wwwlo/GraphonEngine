---
name: deformable-topic
description: graphon_deform — ткань/softbody/rod/hair, GPU dynamic topology, ассеты и открытые приёмки
metadata:
  node_type: memory
  type: project
---

# Деформируемая физика и ткань

Обновлено 2026-12-18 по `docs/DEFORMABLE_*.md`, `docs/GPU_DYNAMIC_TOPOLOGY.md`, `docs/TINYNEDO_CLOTH_SCENE.md`, крейту `graphon_deform`.

## Модель
- `graphon_deform` — отдельный крейт (gfx/physics/wgpu/glam). GPU-работа идёт на device/queue рендерера, второй device не создаётся.
- Backend по умолчанию `Disabled`; `fixed_dt` 1–100 мс, substeps 1–16, iterations 1–64.
- `DeformableWorld` владеет CPU-инстансами и общими immutable-ассетами; форматы `.gdf`, `.gdfm`, `.gtet`, `.gsdf` v1.
- Cloth, SoftBody, Rod и Hair имеют persistent render-thread владельцев в Play: main thread шлёт immutable frames, шаг фиксированные 60 Гц с bounded catch-up, публикация GPU-resident без vertex readback.
- Разрыв: `ElementDeactivation` и `DynamicVertexSplit`; при включённом tearing Play выбирает `GpuResidentCloth` + `GpuResidentRenderCage`.
- GPU topology commit-conditional: status 1 — invalid input, 2 — capacity; провал сохраняет прежнюю топологию и иерархию. Header word 11 — rest-exclusion radius², патчится в каждый substep.
- Параллельны CSR prefix scan, fine CSR, fan split, edge/hinge emission, incidence, детерминированные аллокации и component clustering; ordered BFS внутри компоненты и финализация rest-radius/draw-index остаются последовательными.
- Native neural V-cycle публикуется из committed GPU-иерархии (13 indirect records); fusion даёт 11 dispatches в production, тихие substeps — zero work.
- Visual cage: fixed preclipped layout и 4 GPU-kernel, точный previous-render stream (не legacy on-demand clipping).
- Stage 22: lineage дублирует атрибуты без readback; dynamic topology работает в GBuffer, Forward, Depth, shadows, planar, material и motion; прозрачность — weighted RGBA16F velocity; исходный render mesh должен быть un-LODed.
- Stage 10: software triangle BLAS refit и fail-open GPU bounds в `Object.bounds`; inter-object VT/EE читают GPU active counts. Это не hardware RT.
- Stage 23: attachment stiffness в (0,1) — физическая пружина, `BonePin.blend` — только visual blend; `CapsuleSet` ограничен 32; AnimationFrame несёт reset epoch.

## Открыто
- Финальная Play-приёмка cooperative clustering не записана: 19/19 относится к `5cb73c51`, дальше только частичные прогоны.
- FPS и large-mesh timings не измерены, цель 180 FPS не подтверждена; synthetic cadence не равен FPS.
- Физическая реконструкция не полностью параллельна; full rebuild вместо local-recluster trajectory parity.
- Visual cage ограничен finite-edge clipping: folded/overlapping rest-поверхности и crack tips через несколько simulation faces требуют arrangement.
- `docs/DEFORMABLE_PHYSICS.md` внутренне устарел: пишет, что `ElementDeactivation` не мигрирован и что radius берётся из initial prepared mesh.
- SDF: нет автоматической editor/scene-регистрации и eviction; GPU numerical/perf и large-mesh stress не выполнены.
- Stage 16: выбор rigid proxies — CPU linear scan с repack геометрии на снапшоте. Stage 20: нет joints, arbitrary mesh, convex и compound; scalar inverse inertia; hardware-валидация capsule/cylinder/cone не запускалась.
- Прозрачность сортируется по object/section, а не по треугольнику; fragment-specific SG transparency и resource-bound raw WGSL вне final-local пути не подтверждены.

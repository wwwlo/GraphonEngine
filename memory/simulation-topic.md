---
name: simulation-topic
description: graphon_simulation и graphon_simulation_gpu — Simulation LOD, каналы представлений, GPU-кандидаты
metadata:
  node_type: memory
  type: project
---

# Simulation LOD и GPU-кандидаты

Обновлено 2026-12-18 по `docs/SIMULATION_LOD_MIGRATION.md`, `docs/SIMULATION_GPU_CANDIDATES.md`, крейтам `graphon_simulation` и `graphon_simulation_gpu`.

## graphon_simulation
- Зависит только от serde. `PersistentEntityId`, `SimulationLod` = Full/Reduced/Abstract/Strategic (LOD4 удалён, старое `Event` читается как Strategic), профили бюджета 100k/200k/1M/10M мкс.
- `PersistentEntityRegistry`, `EntityRepresentationManager`, `SimulationEpoch`, `SimulationEntityStore`; рендер, физика и аудио — отдельные каналы представлений.
- Семь независимых каналов: Behavior, Navigation, Physics, Animation, Rendering, Perception, Audio. `SubsystemRepresentations` — очередь на канал с generation, sequence и `SimulationEpoch`; переход подтверждает хост, а не GPU.
- Mixed registry: шесть видов сущностей (NPC, vehicle, physical, interactive, dynamic, procedural), checkpoint v1/v2, явная регистрация; portal relocation сохраняет persistent ID.

## graphon_simulation_gpu
- `SpatialBatch` и `CandidateBatch`/`CandidateGpuExecutor`: 4096 сущностей, 4096 корзин, 64 записи, two-tick deadline, один in-flight slot.
- Источники результата: GpuCompute, CpuReference, CpuDeadline, CpuMapFailure. Используется обычный `wgpu::Queue`; backend выбирается флагом `GRAPHON_CANDIDATES_GPU_BACKEND=vulkan|dx12`.

## Открыто
- Этапы 11–27 `docs/SIMULATION_LOD_MIGRATION.md` не приняты; пункт 13b помечен «do not mark complete».
- Owner migration и качество Desired/Scheduled/Applied открыты; пороги 2/5/10 тестовые.
- Deformable pose-dependent объекты исключены из independent render suspension.
- GPU-кандидаты: потребитель только local navigation (perception, physics, visibility отдельно); один slot без backlog, overflow = incomplete; dedicated async queue и device loss не проверены.

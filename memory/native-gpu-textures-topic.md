---
name: native-gpu-textures-topic
description: Нативные физические GPU-пулы текстур и таблица дескрипторов — бюджет слотов, fallback, WIP
metadata:
  node_type: memory
  type: project
---

# Нативные GPU-текстуры

Обновлено 2026-12-18 по `docs/NATIVE_GPU_TEXTURE_SAMPLING.md`, `crates/graphon_render/src/resources/{physical_texture_pools,texture_descriptor_table,ensure}.rs`.

## Контракт
- `PhysicalTexturePools` + `GpuTextureDescriptorTable`; в WGSL — `native_sample`, `native_sample_level`, `native_sample_grad`. Fallback на legacy RGBA-массивы только при отсутствии native-дескриптора.
- Бюджет слотов: по умолчанию 24 на роль; `GRAPHON_NATIVE_POOL_SLOTS` (минимум 4); при ≥48 sampled текстур — `min((sampled-32)/4, (group_bindings-18)/2)`, иначе остаётся RGBA-путь.
- `PoolKey` включает `TextureRole`: Color — `Rgba8UnormSrgb`, Data — `Rgba8Unorm`; общий allocator больше не делится между ролями.
- Shrink пула при занятости ≤25 %: миграция через GPU copy, стабильные logical ID и layer, `view_revision` инвалидирует bind groups; `pending_shrink` срабатывает только после освобождения.
- Арбитраж слотов — по числу активных логических текстур; при равенстве — привязанный пул, затем меньший pool ID. Вакантные слоты — `VACANT_NATIVE_POOL` с dummy view.
- Legacy RGBA arrays и bindings обязательны: два служебных слоя, неполные mip, overflow бюджета, Post/Sky/Shadow, GPU с <48 sampled текстур. Снятие не объявлено.

## Состояние на 2026-12-18
- В `master` серия `a94f67bb`…`547f0262`: продвижение RGBA8 mip-цепочек в нативные пулы, приоритет слотов по material coverage, инкрементальное обновление дескрипторов и fallback-слоёв, масштабирование адресации к лимитам GPU.
- Незакоммиченный WIP (2026-12-18, идёт параллельно и растёт: `resources/ensure.rs`, `physical_texture_pools.rs`, `texture_descriptor_table.rs`, `getters.rs`): «Phase A» — metadata-only membership и арбитраж слотов (`plan`, `plan_slots`, `commit_selected`, `retire_unselected`, `acknowledge_unselected_retirement`, `plan_dirty`). Это чужая работа в рабочем дереве: не откатывать и не перезаписывать, состояние сверять `git status`/`git diff`.

## Открыто
- Двойная residency пулов вне native views; полное удаление legacy bindings не сделано.
- FPS и VRAM на `test_terrain` не измерены.
- BC6H signed, SNORM, cube, 3D и depth-текстуры не проверены.

# Simulation LOD Completion Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Реализовать все пункты 11–27 согласованного проекта.
**Architecture:** Независимое ядро хранит канонические сущности и переходы; World SimulationSession объединяет Navigation, host adapters и executors. A-Life становится потребителем. Форматы мигрируют с сохранением legacy чтения.
**Tech Stack:** Rust 2021, текущие wgpu 30/egui 0.36.2, serde_yaml_ng, std workers, OpenAL.
**Spec:** `docs/superpowers/specs/2026-12-12-simulation-lod-completion-design.md`

## Global Constraints

- Изменения непосредственно в master; без feature branches, force-push и потери чужих правок.
- Только Debug; зависимости и vendor-патчи сохраняются.
- World не передаётся в render/core/workers; GPU owner — render thread, OpenAL owner — main thread.
- Один канонический lifecycle/transform/allocator; Applied подтверждается host operation.
- Legacy save/config чтение сохраняется; default поля не сериализуются без необходимости.
- Выполнение inline; после согласования проекта повторное разрешение на каждый шаг не требуется.

## Review Focus

- Старый callback после load/Stop с теми же ID/generation/sequence: тест epoch isolation задачи 2.
- Два канала конкурируют за flight slots: тест per-channel capacity задачи 2.
- Неудачный commit поздней runtime секции сохраняет весь старый мир: fault injection задачи 5.
- Удаление общего ресурса при активном submission: fence/lease тест задачи 11.
- Save/LOD handoff повторяет side effect: счётчик эффектов и event cursor задачи 6/7.

## Tasks

### Task 1: Воспроизводимая базовая проверка (11, 25)

Files: `crates/graphon_app/src/bin/alife_scene_smoke.rs`, `bin/alife_scene_smoke/billboard_fixture.rs`, migration doc.
Produces: одноразовые PNG/GMAT/save fixtures; fixture UID регистрируется до создания World.
- [x] Воспроизвести исходный scene smoke failure на отсутствующей speedtree_smoke texture.
- [x] Заменить зависимость теста на собственный alpha-tested fixture; сохранить production assets.
- [x] Проверить final smoke и неизменность существующего log-save, clippy, app alife tests.
- [ ] Зафиксировать результаты и commit только файлов задачи.

### Task 2: Безопасные переходы независимых представлений (14, 17)

Files: `crates/graphon_simulation/src/subsystem.rs`, новый `epoch.rs`, `lib.rs`; app host dispatch в `world/alife.rs` и канальных адаптерах.
Consumes: SubsystemKey/Operation/Completion, existing channel enum.
Produces: `SimulationEpoch::allocate()`; epoch-bearing SubsystemToken; `SubsystemBudget`; `set_budget(channel,budget)`, `begin_frame(frame)`, existing dispatch/complete API with enforced limits.
- [x] RED: completion из прежнего manager при совпадающем key/generation/sequence отклоняется как Stale.
- [x] GREEN: уникальный runtime epoch в токене и manager, без сериализации device identity.
- [x] RED/GREEN: per-channel pending/in-flight/attach/detach limits; failed work всё равно расходует frame work; чужой канал не блокируется.
- [ ] Интегрировать frame reset и host budgets; проверить app+core, fmt/clippy; commit.

### Task 3: Общий реестр и канонические заголовки (13)

Files: `graphon_simulation/src/entity_registry.rs`, новый `system.rs`, `graphon_alife/src/registry.rs`, `model.rs`, `runtime.rs`.
Produces: SimulationSystem canonical headers/indexes/allocator; NPC payload отдельно; legacy AgentRecord boundary projection.
- [ ] RED: NPC-free mixed world register/update/transfer/destroy/checkpoint, ID collision/overflow/stale generation.
- [ ] Перенести canonical state и операции без второй изменяемой копии; сохранить serde fixtures.
- [ ] Проверить core/alife registry/runtime tests и compile consumers; commit.

### Task 4: World SimulationSession как владелец (24)

Files: новый `graphon_app/src/world/simulation.rs`, `world.rs`, `world/alife.rs` и host adapters; `graphon_alife/src/living_world.rs`.
Consumes: задачи 2/3. Produces: World.simulation_session, core + Navigation + host caches; A-Life gameplay state с borrowed service interfaces.
- [ ] RED: standalone NPC-free world имеет navigation/streaming/representations независимо от A-Life.
- [ ] Перенести владельцев; удалить AlifeSession после миграции вызовов, сохранив совместимые public gameplay методы.
- [ ] Scene/headless/save/Play-Stop parity, dependency graph без обратных зависимостей; commit.

### Task 5: Полная транзакционная загрузка (12)

Files: `world/save_data.rs`, новый `world/save_transaction.rs`, SimulationSession checkpoint/restore, `docs/SAVES.md`.
Produces: PreparedSaveTransaction::prepare(world,save), commit(world); new epoch on commit.
- [ ] RED: fault injection на каждой runtime stage не меняет старый capture_save/Play stop snapshot.
- [ ] Stage all content/runtime/resources без внешних эффектов; commit на границе кадра.
- [ ] Legacy outer/schema fixtures, seven-channel pending/failed restore, dormant regions/portal queues, stale ack; commit.

### Task 6: Переносимый Behavior и cognition (21)

Files: `graphon_behavior/src/registry.rs`, `runtime.rs`, `portable_action.rs`, `save.rs`; cognition modules.
Produces: явная execution policy/codec для каждого stock kind; nested fresh/persistent RunGraph continuation.
- [ ] RED: While/For/Delay/Wait/nested RunGraph и переменные переживают save/LOD без повтора эффектов.
- [ ] Сохранить continuations/local state, deferred physical-required requests, error branch и graph revision validation.
- [ ] Registry coverage test, reference Full replay; commit.

### Task 7: Physics/Animation/Perception adapters (17, 22)

Files: World channel adapters, `graphon_physics`, `graphon_jolt`, animator/BG sensor code; профильные docs.
Produces: actual applied state/ack и dependency pins для island/rig/morph/sensor.
- [ ] RED: active CCD/joints/ragdoll/vehicle cannot detach; root-motion/events exactly once; moving/deleted target invalidates LOS/tag caches.
- [ ] Реализовать таблицу уровней из Spec, codecs и rollback всех задействованных ресурсов.
- [ ] Сравнить с Full в детерминированных сценариях и объявленных допусках; commit.

### Task 8: Rendering integration (15)

Files: snapshot/render extraction, culling, bounds, shadows, materials, ray cache, residency и motion-vector modules.
Produces: coherent instance revision для выбранной geometry/material/shadow/bounds/history/residency.
- [ ] RED: instancing/frustum/occlusion используют подтверждённую geometry; stale bounds/culling не скрывают новую.
- [ ] Authored shadow/material/impostor варианты, BLAS/TLAS invalidation и temporal history reset.
- [ ] WGSL parse/examples + dedicated readback/A-B smoke каждого пути, hardware RT отдельно; commit.

### Task 9: Audio voice virtualization (16)

Files: `graphon_audio/src/system.rs`, `world/audio_frame` и SimulationSession audio adapter, `docs/AUDIO.md`.
Produces: logical voice IDs/sample cursors + bounded AL source allocation and acknowledgements.
- [ ] RED: virtualize/resume не повторяет one-shot и сохраняет loop/pause/pitch cursor.
- [ ] Priority/aging, source/memory budgets и adaptive spatial updates; resource failures остаются Failed/Pending.
- [ ] Backend-free logic tests + real-device lifecycle/region/device-loss smoke; commit.

### Task 10: CPU scheduler (18)

Files: core scheduler/job modules, app background executor, `alife_executor.rs`, cognition execution.
Produces: read/write access sets, dependency DAG, chunk jobs и deterministic command commit.
- [ ] RED: RAW/WAR/WAW hazards, cycles, worker panic, starvation и serial/parallel checkpoint parity.
- [ ] Work stealing, adaptive execution и parallel cognition через существующий pool; reusable buffers/dirty snapshots.
- [ ] Allocation counter после warm-up и workload benchmarks; commit.

### Task 11: GPU candidates и streaming resources (19, 20)

Files: `graphon_simulation_gpu/src`, native compute integration, core streaming/residency, World resource/region adapters.
Produces: epoch/generation/revision-bearing entity candidates; resource leases and bounded reservations.
- [ ] RED: CPU/GPU spatial/hash/broadphase/neighbor/perception/visibility/navigation parity, overflow и stale readback.
- [ ] Persistent buffers, nonblocking deadlines/fallback, actual subsystem consumption и native async queue capability reporting.
- [ ] RED/GREEN: priority/prefetch/cancel/backpressure, incremental attach/detach, CPU/GPU/upload budgets; shared-resource fence retirement.
- [ ] 100 region reload cycles, peak old+staged memory и failure recovery; commit.

### Task 12: Editor и финальная приёмка (23, 25–27)

Files: existing simulation panel/overview/debug rendering, relevant docs, benchmark artifacts.
Produces: canonical profile editor, overrides, zones, queues/history/entity timeline/DAG и actual metrics.
- [ ] RED/GREEN: serde/property undo, dock+floating visibility below fold, invalid input/Play-Stop/keyboard feedback.
- [ ] Все targeted suites + Debug build + all app targets + GPU/audio/editor integration.
- [ ] Full/adaptive/CPU/GPU matrix 100/1k/10k/100k; seed42, 300 warm-up/3000 measured frames, 3 repeats.
- [ ] Публиковать FPS/P50/P95/P99/CPU/GPU/RAM/VRAM/debt/queues/streaming/readback с условиями и недоступными метриками.
- [ ] Whole-branch review, устранить замечания, обновить migration doc построчно, объявлять готовность только при выполненных воротах.

## Execution ledger

- Design approved by user. Inline execution; master explicitly required by project instructions.
- Ruling: сначала ввести epoch/канальные лимиты, затем переносить registry/World owner. Это prerequisite безопасных load/Stop callbacks, а не второй владелец.
- Baseline: core/alife/behavior 273 passed, 2 ignored; scene smoke with generated texture passed; all-targets cargo check passed after targeted graphon_alife cache rebuild.
- 13 декабря. Повторный smoke с временным сейвом и чтением метаданных прошёл. Восстановление World перенесено до commit. Проверены отложенный Rendering и отклонение устаревшего поколения, повторяемость 1/2/4 workers и 100 циклов региона.
- В ядро перенесены индекс узлов и операции с объектами. Владелец World ещё не перенесён. Перечень оставшихся проверок ведётся в docs/SIMULATION_LOD_MIGRATION.md.

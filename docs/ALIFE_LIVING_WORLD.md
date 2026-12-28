# A-Life — симуляция мира, этапы 6–10

Ветка: feature/alife-world-simulation-20261209.
План: [ALIFE_IMPLEMENTATION_PLAN.md](ALIFE_IMPLEMENTATION_PLAN.md).
Дата: 2026-12-09. Код расширен после первоначального headless-варианта.

## Реализовано в коде

| Этап | Результат |
|---|---|
| 6 | Global NavigationGraph и hierarchical endpoint routing дополнены `NavigationDiagnostics`: directed disconnected pairs и blocked portals вычисляются тем же router, что runtime travel. |
| 7 | OfflineTravel дополнен per-agent `speed_permille`; Online и Offline используют один speed/load/health scaling, сохраняя nominal travel profile при LOD switch. Replan/waiting/unreachable и local/crossing progress сохранены. |
| 8 | ResidencyRegistry дополнен `ResidencyDiagnostics` и явной проверкой bidirectional ownership invariants; generation tokens, pins, rollback, dormant runtime state и asset reclamation сохранены. |
| 9 | LOD0–4 дополнен `LodAssessment`: причины Visible/Audible/Hysteresis/Dwell/Budget/ChangeBudget диагностируются и для suppressed transitions. Camera gate ограничен тем же distance/cone, поэтому дальняя полусфера не держит агента online. |
| 10 | OnlineBridge получил revision-safe `AgentHandoffState` для target/task/claim/inventory/intent. Опциональный Behavior packet содержит base revision; stale packet не может затереть новый persistent state. Stable AgentId может зеркалироваться строковой переменной. Health/animation/corpse/loot ownership сохранены. |

## Игровая интеграция

World::start_play → alife_start; World::update → alife_frame до Frame Behavior; после игровой фазы → alife_after_gameplay до save/load; World::stop_play освобождает сессию. При disabled (default) старый проект не запускает A-Life. RuntimeSave.alife содержит logical checkpoint, региональное владение, agent bindings, corpse ownership, authoring policy и animation cache. При restore не создаются дубли активных NPC: существующие entity IDs проверяются и привязываются к AgentId. Восстановление logical checkpoint выполняется до замены мира. Полная транзакционность всей .gesave загрузки относится к этапу 28.

### Авторинг

В project.gproj включить:
```yaml
alife:
  enabled: true
  seed: 42
```

В каталоге project.gproj создать alife_world.yaml. Числа ниже **пример схемы, не реальные UID репозитория**: region.scene и agent.prefab должны быть UID существующих .ges/.gesp из AssetRegistry. primary обозначает уже загруженную сцену. Портальные координаты и AABB регионов задаются в общей системе координат additive World.

```yaml
primary: 1
regions:
  - {id: 1, scene: 1001}
  - {id: 2, scene: 1002}
portals:
  - id: 1
    from: 1
    to: 2
    exit: [40.0, 0.0, 0.0]
    entry: [60.0, 0.0, 0.0]
    travel_ticks: 20
    allowed_classes: 1
    danger_cost: 0
    open: true
agents:
  - id: 1
    prefab: 2001
    region: 1
    position: [10.0, 0.0, 0.0]
    max_health: 100.0
    destination: 2
    presentation:
      root_height: 0.9
      speed_mps: 2.0
      health_variable: hp
      route_goal_variable: travel_goal
      route_active_variable: travelling
      route_speed_variable: travel_speed
      agent_id_variable: alife_agent_id
      handoff_variable: alife_state
streaming:
  - region: 2
    min: [50.0, -20.0, -50.0]
    max: [150.0, 50.0, 50.0]
    load_distance: 100.0
    unload_distance: 150.0
```

NavMesh каждого региона должен быть доступен через scene.navmesh_rel. Portal bake выполняется при старте, либо подаётся заранее как local_bakes. World::alife_request_region / alife_unload_region / alife_pin_region / alife_unpin_region позволяют управлять residency без EditorSession. World::alife_agent_for_entity, alife_handoff_state и alife_set_handoff_state дают typed revision-guarded доступ к target/task/claim/inventory/intent; alife_inventory и alife_intent остаются узкими convenience API.

## Что остаётся незакрытым

- Этапы 6–10 завершены по коду. В этой доработке тесты/сборка намеренно не запускались по прямому указанию пользователя, поэтому успешная runtime/CI верификация не заявляется.
- Additive backend расширен: mesh/group/light/camera/decal/audio/particle/post-volume, вложенные префабы региона, physics joints, ragdoll. SceneData и NavMesh готовятся асинхронно; фактическое построение World/декод остальных ассетов выполняется на owner thread. Региональные UI/Canvas, APV, Fog Volume и Reflection Probe теперь входят в streamed payload; глобальные параметры рендера остаются у базовой сцены. Mesh и texture slots освобождаются с учётом прямых и типизированных shader/material/particle/fog зависимостей; непрозрачный WGSL/CustomExpr и сохранённые asset definitions консервативно удерживают ресурсы. Опциональная выгрузка базового региона реализована через `stream_primary`. Отдельные region-local transforms, полное освобождение всех косвенных зависимостей и декод ассетов вне owner thread ещё не закрыты.
- Старый destructive Load Scene во время A-Life сессии блокируется, чтобы не потерять persistent registry. Добавлены авторские portal markers по устойчивым entity IDs и явный player portal adapter. Основной регион по умолчанию закреплён; `stream_primary: true` разрешает выгрузку его контента после ухода игрока. Связанные dynamic/kinematic тела и joints перемещаются общим rigid transform с yaw по авторским маркерам. Отдельная редакторская панель и перенос статических anchors/активных ragdoll не реализованы.
- Local paths имеют nominal 2 м/с и per-agent speed profile; Online/Offline используют общий speed/load/health scaling. Для graph-driven locomotion `route_goal_variable` и `route_speed_variable` обязательны парой, поэтому Behavior получает ту же canonical speed. Физические препятствия Jolt остаются реальной причиной online-задержки. Generic pending async/action execution относится к этапу 16.
- Inventory/intent/task/claim/target имеют revision-safe handoff; полноценная система торговли/pickup/drop остаётся этапами 20/22. Corpse visual retains existing body in loaded region; после unload не создаётся новый corpse prefab; для авторского ragdoll активируется физическая кукла; отдельный persistent LootRecord не зависит от corpse/region residency, графическое представление лута через отдельный prefab или процедурный объект добавлено, интерфейс инвентаря/торговли относится к следующим этапам. Animation cache сохраняет совместимые clips/NLA/machine, не всю физическую позу.
- Event/Strategic cadence и travel deadlines реализованы; squad-level aggregation, economy and autonomous AI decisions отсутствуют до следующих очередей плана. Default World evaluator пока Action::None. LOD classification не заменяет эти подсистемы.
- Нет живого Windows gameplay smoke и замеров latency. Все результаты ниже — написанные тесты, не успешные выполнения.

## Проверки

```sh
cargo test --locked -p graphon_alife
cargo test --locked -p graphon_app --lib world::alife::tests
cargo test --locked -p graphon_app --lib alife_executor::tests
cargo test --locked -p graphon_render --lib alife_residency_tests
```

Core: three-region Dijkstra/closure/disconnected island, local movement, exact deadline and save/resume, 30/60/144 FPS, in-flight closure, 100 residency cycles and rollback, 100 online/offline cycles with health/task/inventory/intent retention, duplicate item owner, LOD hysteresis. App: actual WorldRegionBackend attach/detach regression. CI extended with app integration test. Добавлен тест 100 реальных циклов materialization/dematerialization через WorldAgentBackend с проверкой числа физических тел, уникальных EntityId и сохранения здоровья. Тесты и save/restore gameplay smoke ещё не выполнены.

**Статус:** этапы 6–10 завершены по реализации. Проверки в этой задаче пропущены по указанию пользователя; ограничения более поздних этапов перечислены выше.

## Дополнение: пропускная способность порталов и pins

- `portal_capacity` задаёт лимит завершённых проходов через каждый портал на логический тик. При достижении лимита агент сохраняет прогресс и переходит в Waiting. Старые ожидающие агенты имеют приоритет, далее стабильный AgentId.
- Лимиты и внешние pins (игрок, квест, переход, взаимодействие) сериализуются в LivingWorldCheckpoint. Agent pins восстанавливаются по привязкам. Pin не позволяет автоматическому стримингу отменить загрузку региона.
- Добавлен API `alife_cancel_region_load` с отказом для pinned региона. Добавлен тест конкуренции двух агентов и восстановления очереди через YAML.

## Дополнительные доработки

- Save restore: подготовленный World и все A-Life bindings/ownership проверяются до замены текущей сцены. Повторный запуск авторского A-Life при загрузке сохранения отключён; corpse graphs отключаются после старта. Ошибочные привязки не уничтожают старую сессию.
- Streamed ragdoll и physics joints создаются через существующий backend движка; при удалении reindex ragdoll, removal bone bodies и сброс particle pool. Просроченный async NavMesh completion для удалённого агента игнорируется.
- Материализация: cache префабов на сессию, snap + capsule overlap + проверка занятости, отказ при недоступном месте; физические ошибки спавна откатывают созданные сущности.
- LOD: сохранение ручных override, диагностика решения/результата перехода, cooldown неуспешной материализации, чтобы агент с заблокированной позицией не занимал весь transition budget каждый кадр.

## Независимый лут погибших

`LootRecord` владеет ItemInstanceId после смерти, отдельно от AgentRecord и физического corpse. Сейв хранит stash даже после выгрузки региона. `take_loot_item` выполняет передачу с revision guards, проверкой близости 2 м и единственности владельца. Старые checkpoint с инвентарём на Dead tombstone мигрируются. В World доступны `alife_loot`, `alife_loot_for_corpse`, `alife_take_loot`. Тесты расширены на сохранение, передачу и повторный запрос. Отдельная визуальная модель dropped loot реализована; UI инвентаря остаётся следующим этапом.

## Портальные маркеры и переход игрока

`portal_markers: [{portal: 1, exit_entity: 123, entry_entity: 456}]` (пример IDs) разрешает позиции в соответствующих сценах по стабильным ID, включая иерархию; координаты затем используются при bake из .genav. `alife_transition_player` переносит независимый root и целую принадлежащую иерархию между уже загруженными регионами, проверяет класс/открытие портала, близость выхода, NavMesh и свободную капсулу, переводит ownership и Player pin. Сохраняет текущий регион игрока. Многотельные jointed player prefabs переносятся целой сборкой; статические anchors, ragdoll и независимо принадлежащие NPC отклоняются до мутации. Базовая сцена по умолчанию Session-pinned; с `stream_primary: true` выгружается, сохраняя глобальные настройки и dormant snapshot. Добавлен тест 100 переносов region ownership.

## Runtime streaming, assemblies, loot and asset eviction

- Region-owned Fog Volume/Reflection Probe entities, APV bricks with qualified names, regional UI documents in `@region/<id>/` namespace. Region UI/APV ownership is persisted, removed on unload, and rebuilt on restore; primary global render settings remain primary-owned.
- Portal transfer closes over descendants, joints and complete prefabs. Cooked collider overlap queries at the destination precede mutation; joint-connected dynamic/kinematic assemblies preserve relative poses, velocities, and joint handles. Static anchors, independently owned NPCs and ragdolls are rejected. Yaw is derived from the +Z heading of exit/entry markers, preserving world up and rotating linear/angular velocities and camera. Explicit coordinate-only portals retain identity rotation.
- Loot visuals: optional authored `loot_prefab` UID, default procedural stash, one presentation per persistent LootRecord, region ownership, save/restore, lookup by entity; visual removal does not destroy authoritative items. No item UI or full player economy beyond the established A-Life agent pickup API.
- Mesh and direct texture slots: primary asset names protected, live runtime handles traced, unused slots retired/reused without changing surviving IDs; tail trimming permits GPU cache reduction and texture array shrink. Typed material/graph/function/particle/fog dependencies are traced; opaque shaders and loaded asset definitions conservatively retain layers. Unreferenced decoded SG environments are reclaimed, and shader identity caches invalidated. Audio PCM and OpenAL cache retirement implemented; complete automatic discovery of arbitrary numeric WGSL accesses is not possible, so explicit shader leases or conservative retention are used. GPU memory profiling still requires execution. Scatter variant mesh/material and height map remapping corrected.
- New tests cover stable slot reuse, actual joint/velocity preservation and unique loot presentation. Compilation/runtime execution remain unverified.

## Dormant region persistence and oriented portals

- `stream_primary: true` opts into initial-region content eviction, without replacing session-global settings. Captured region snapshots preserve current owned entities, full prefab membership, authored joints, APV references, physical body transforms/velocities, Behavior runtime saves, animator/NLA/machine state and particle emission clocks. A moved player or destroyed entity is not restored from the source file. Dormant ID reservations survive save/restore; foreign ownership, split prefabs, external hierarchy/joints and in-flight Behavior tasks block unsafe unloading. Corpse/loot presentation stays transient; persistent LootRecord survives. Live particle slots and complete authored ragdoll bone state are included. Solver warm-start state and arbitrary runtime handles are reconstructed, not serialized. In-flight async work must finish before unload; arbitrary worker closures are not serialized.
- Portal +Z vectors specify the intended direction of movement; their horizontal heading difference rotates the whole assembly around the root, plus exact collider queries at the rotated destination. The yaw map is saved; coordinate-only portals remain translation-only. Pitch/roll are deliberately not applied to maintain gravity alignment.
- Regression tests added: oriented assembly, marker up-axis, typed texture collection, dormant snapshot excluding moved/deleted entities, runtime foreign-ID rejection, decoded environment retirement. These tests are written, not confirmed executed. Last observed Actions run `48316286644` failed; desktop unavailable and no local Rust compiler.

## Additional closure of runtime residency gaps

- `RegionalRagdollState`: per-bone transforms and velocities, skeleton name compatibility, physics weights, active/blend and recovery state; recreated joints and bodies checked before publish. `ParticlePoolSave`: live slot indices, particle position/velocity/age/lifetime/size/rotation/color/RNG input; clocks retained by existing runtime save. Render history resets at reload, not simulation state. Dormant non-A-Life objects freeze while unloaded; A-Life agents continue using logical simulation.
- Unload and ordinary saves defer/reject pending nonserializable Behavior async jobs; NPC despawn also rejects in-flight jobs. Delay deadlines are rebased by remaining duration on reload. No silent loss of running worker results during those transitions.
- Decoded PCM follows live emitters, loops, queued sounds, and project surface references. Procedural assets remain resident. Runtime requests lazily load released audio. OpenAL retirement waits for all attached sources, including preview and one-shots. Unique library generations avoid stale cross-library buffers.
- `opaque_shader_leases` is an optional map keyed by source fingerprint (inspect via `alife_opaque_shader_fingerprints`). `color`, `data` and `environment` maps declare slot-to-asset-name dependencies, including every slot reachable through dynamic indices. Unknown shader, source change or slot mismatch disables eviction rather than risking a wrong texture. Numeric environment slots preserve their fixed prefix. No arbitrary WGSL static-analysis completeness is claimed.
- Gameplay spawned meshes/lights/prefabs now immediately receive region ownership; expired FX are excluded from dormant snapshots. Default region selection is containing loaded region by stable ID, otherwise current player region.
- New tests: 100 real World dormant unload/reload iterations with stable ID/body pose/velocity; physical partial ragdoll restore; live pool round-trip and duplicate rejection; audio PCM eviction; opaque lease validation. CI includes these tests. No successful compile or runtime execution confirmed.

## Сезон календаря сцены

У правила `PopulationSpawner` есть дополнительное необязательное поле `calendar_season`. Старые правила без поля работают как раньше. Пример двух **одновременно обязательных** условий в теле `rule`:

```yaml
season_days: [2, 5, 7]   # по прежним игровым дням, диапазон [2, 5) в цикле из 7
calendar_season: winter  # по местной гражданской дате сцены и выбранному полушарию
```

Варианты: `spring`, `summer`, `autumn`, `winter`. Правило с календарным условием не создаёт агентов при отсутствии календарных данных или отключённых сезонах; отсутствие поля не накладывает новых условий. Это фильтр новых появлений, а не удаление существующих агентов при смене сезона.

World передаёт сезон в `LivingWorld::advance_with_calendar` отдельно для каждого **подтверждённого** тика, включая catch-up и одиночный отладочный шаг. Для одного тика применяется та же локальная дата, смещение и полушарие, что и у Behavior Graph. Календарь не создаёт второго источника тиков. Фильтр не меняет age, cooldown, лимиты популяции или их восстановление; после загрузки на следующем тике сезон берётся из восстановленных часов сцены, не из устаревшей копии.

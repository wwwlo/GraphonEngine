# A-Life — этап 1: аудит и архитектурные контракты

Дата: 2026-12-09.
Аудированная ревизия: [42c9194911338b42137a339a1b4c338e1edbeaa7](https://github.com/wwwlo/GraphonEngine/tree/42c9194911338b42137a339a1b4c338e1edbeaa7).
Основной план: [ALIFE_IMPLEMENTATION_PLAN.md](ALIFE_IMPLEMENTATION_PLAN.md).
Статус: этап 1 закрыт. Статический аудит, проектные контракты и измеряемый CPU/RAM/tick baseline готовы. Результаты: [ALIFE_BASELINE.md](ALIFE_BASELINE.md). Это не реализация runtime и не подтверждение производительности будущей A-Life.

## 1. Карта существующих контрактов

Номера строк относятся только к аудированной ревизии. Пути ниже относительно корня workspace.

| Подсистема | Фактически найдено в исходниках | Ограничение для A-Life |
|---|---|---|
| World update | `crates/graphon_app/src/world/play.rs:132,625–666`: World::update(dt), frame Behavior, physics, foot placement, camera/finish, sequence | Нельзя вставить глобальную симуляцию в camera или физический solver; нужен один координирующий tick |
| Fixed time | `world.rs:26`, `world/play.rs:697+`: PLAY_FIXED_DT=1/60, accumulator min(FIXED*4), early return без physics, FixedPre до solver, Fixed после solver | При перегрузе время физики отбрасывается; A-Life не должна зависеть от количества физических шагов или наличия тела |
| Play lifecycle | `world/play.rs:2080,2189,2365`: start_play/stop_play, play_time_s=0, очистка очередей | Нельзя автоматически создавать новую глобальную сессию при каждом start_play после загрузки сцены |
| Behavior host | `crates/graphon_behavior/src/host.rs:399+`: BgHost, u64 entity IDs, submit_async, events, navigation, world actions; `world.rs:3122`: spawn_prefab(path,position), 0 при ошибке | Нет stable AgentId, общего transactional ActionSpec и authoritative A-Life facts; entity handles не являются persistent IDs |
| Behavior runtime | `graphon_behavior/src/runtime.rs:194+`: BgRuntime, local state, async pending/cancel; `world/play.rs:2454,2481,2582,2699–2835,2836+`: schedule, world snapshot, deferred commands, stable batch replay | Граф — локальное исполнение. Нельзя запускать все .geb для выгруженных NPC; существующие команды не являются глобальными транзакциями |
| Worker pool | `graphon_app/src/background.rs:128,175,491,566,581`: BackgroundExecutor, latest-task API, BatchExecutor, run_jobs_into_mode, typed jobs и reuse buffers, shared/steal modes; `world/play.rs:3148–3177`: изменение worker count только вне Play | BatchExecutor синхронно возвращает результаты, поэтому его время входит в main-thread wall budget. Не создавать второй пул и не запускать вложенные batches |
| Навигация | `world.rs:2102`: один Option<Arc<NavMeshData>>; `world/navmesh.rs:151–185`: load/set/find_path/partial; `world/play.rs:3216+`: budget, очередь, async completions; `nav/asset.rs:24,112,157`: off-mesh links, .genav | Нет графа регионов, per-region navmesh registry, безопасного межрегионального перехода; partial path не означает arrival |
| Локальное перемещение | `behavior_graph/nav.rs:33,419,611,630`: MoveToPathState, waypoint stepping, save/load, exec | Привязка к загруженной геометрии и временным сущностям; offline route progress хранится отдельно |
| Восприятие | `behavior_graph/perception.rs:31,187,206`: FindTargetState, memory, save/load; тесты LOS, FOV и памяти | Нельзя подставлять глобальную истину в знание NPC; нужен persistent observation/knowledge model |
| Бой | `behavior_graph/combat.rs:85–118`: deal_damage читает/пишет f32-переменную графа, публикует Damage/Death; собственные переменные могут читаться напрямую через cx.rt | Для opt-in агентов все пути изменения здоровья и смерти надо перенаправить в единую authority; простой опрос hp в конце кадра недостаточен |
| Scene streaming | `world/multiscene.rs:19,177–237`: adopt_scene_additive и remove_entities_by_ids; `editor/scenes.rs:19+`: LoadedScene принадлежит EditorSession | Bulk remove перестраивает аниматоры, не гарантирует полный cleanup Play-physics/Behavior/audio/nav. Это редакторские примитивы, не готовый runtime streaming |
| Gameplay destruction | `world/play.rs:4601–4695`: bg_forget_entity удаляет часть ссылок/claims/nav; remove_gameplay_object удаляет mesh/light/group, удаляет физическое тело mesh, переносит детей | Не универсальный despawn префаба: часть типов не поддержана, потомки остаются. Нужен lifecycle adapter со списком всех принадлежащих сущностей и проверяемым cleanup |
| Ассеты | `asset_ids.rs:46,112,509,1109–1256`: MetaKind, AssetRegistry, uid/path lookup, merge; `asset_db.rs:33+`: индекс; `scene/author.rs:1414`: author_object | UID ассета идентифицирует шаблон, не runtime instance. Требуются новые типы authoring assets и валидация ссылок |
| Save/load | `world/save_data.rs:14,45,385–486,669–776`: GESAVE_VERSION=1, RuntimeSave, capture, apply, load_play_scene; запись std::fs::write | Текущая запись не атомарна; apply_save и load_play_scene пересоздают World и запускают start_play. Нужны preflight, session preservation, reconciliation и atomic write |
| Save/scene barrier | `world/play.rs:3492–3596`: camera phase, Destroy, UI binding, save, load, scene switch | Save выполняется до sequence_update(dt) в update. Для A-Life состояние должно быть committed до capture; нельзя публиковать новый глобальный tick посреди load |
| UI / рендер | В документации ARCHITECTURE, BEHAVIOR_GRAPHS: World/RenderSnapshot separation, UI bindings; `world/navmesh.rs:16–149`: AiDebugSnapshot | Debug snapshot read-only; не переносить simulation state в graphon_render / GPU |

Пути с сокращением world/, behavior_graph/, nav/ в таблице относятся к crates/graphon_app/src/. Исходники X-Ray не включаются.

## 2. Зависимости и границы

Новый `graphon_alife` — чистое CPU-ядро, Rust 2021, MIT, workspace conventions. На этапе 2 допускаются std и только реально необходимые уже используемые workspace-зависимости (например serde для versioned data). Не вводить зависимости на graphon_app, graphon_behavior, graphon_physics, graphon_jolt, graphon_gfx, graphon_render, graphon_ui, egui. Не импортировать World в core. Не менять существующие направления зависимостей.

```text
graphon_app
  PlaySession coordinator -> graphon_alife::SimulationRuntime
  World adapter           -> graphon_alife::Observation / Command / Result
  Executor adapter        -> graphon_app::background::BatchExecutor
  Asset / save adapters   -> existing AssetRegistry / SceneData / SaveFile
  BgHost adapter          -> graphon_behavior (existing dependency)
  Local nav/physics/audio -> existing services
graphon_alife -> std + minimal pure data dependencies
```

Runtime A-Life принадлежит **логической Play-сессии**, а не конкретному набору loaded entities. Первоначально допустимо поле-обёртка в World только с явным take/restore при replace_with_scene; не хранить state в EditorSession и не создавать второй независимый World. На этапе 8 выбрать конкретную точку владения после реализации session boundary tests; при рефакторинге внешнее поведение не меняется.

Не расширять BgValue произвольными raw u64 для AgentId: Entity по-прежнему означает временную сущность, 0 — sentinel текущего host. Для будущих доменных нод определить типизированное opaque представление/порт либо явно версионированное строковое представление ID без преобразования через f32. Старые .geb не меняют типы и поведение.

## 3. Идентификаторы, единицы и состояние

- Persistent typed nonzero u64 IDs: AgentId, RegionId, PortalId, TerrainId, TaskId, SquadId, FactionId, EventId, ItemInstanceId. Раздельные пространства типов; asset UID отдельный тип. Для runtime ID монотонный allocator с сериализацией next_id; переполнение — ошибка, повторное использование запрещено. Авторские регион/terrain IDs стабильны после переименования. Коллизии authoring ID не исправлять молча.
- Entity binding: AgentId -> {root EntityId, owned entities, generation, region, activation state}; обратный индекс EntityId -> AgentId. В runtime handles сохранять generation token, в сейв — логическую привязку для reconciliation, не доверять старому указателю/индексу.
- Game clock: u64 SimulationTick и целочисленная длительность тика в микросекундах (проектный default 100 000 мкс = 10 Гц). Внешний dt в секундах, finite/nonnegative; преобразование с сохранением дробного остатка, отсутствие silent time loss; event deadlines в ticks. Для FPS parity тестов вводить одинаковое суммарное время (точный duration) и одинаковые tick-indexed входы, не требовать равенства при разных реально поступивших dt.
- Позиция: метры, Vec3/данные [f32;3], Y up, локальный forward -Z, углы core в радианах, перевод в degree API адаптера. Скорость м/с; distance и edge travel time явно раздельны. Region-local coordinates и portal mapping вместо предположения о единой глобальной геометрии.
- Здоровье: finite [0,max_hp], max_hp>0. Needs/utility normalized [0,1] с явным clamp и запрещёнными NaN/Inf. Инвентарь — целое количество/instance; деньги — целое число минимальных единиц, checked arithmetic. Статусы и причины отказа — enum, не текстовые теги.
- RNG: явный seed и versioned алгоритм; отдельный stream per agent/system либо counter-based key (seed, tick, agent, purpose, sequence). Не использовать thread-local RNG или случайный порядок HashMap для принятия решений. Stable ordering по IDs; ограниченный одинаковый replay в одной версии/конфигурации CPU.

### Матрица authority

| Факт | Full / Reduced | Abstract / Strategic / Event | Переход |
|---|---|---|---|
| AgentId, archetype, faction, squad, life state | core | core | Не меняются при смене LOD |
| Health/death, inventory, деньги, needs, reputation | core; локальные запросы через commit API | core | Не копировать из устаревшей .geb переменной |
| Поза, скорость, локальный collider | World/Jolt, core получает observation | core route/pose | Снять актуальную позу на barrier; новую позу подтвердить после spawn |
| Active goal, plan cursor, task/claim | core; .geb выполняет действие | core | Один active executor, action token сохраняется или отменяется |
| Навигационный path и промежуточный waypoint | World local nav | core global graph | Replan по региону/порталу, invalidation |
| Локальные анимации, звук, physics handles | World | нет | Восстановить presentation, не сохранять живые handles |
| Факты мира vs знания | core truth; World observations | core knowledge/abstract observations | Не передавать omniscient facts как perception |
| Region residency, active binding | app; core получает подтверждённое состояние | app status + core logical region | commit только после успешной транзакции |
| Quest constraints и deadlines | core, authored by app/scripts | core | Проверять в обоих исполнителях |
| Debug/UI | immutable snapshot | immutable snapshot | Только read, команды через coordinator |

Для старых не-A-Life NPC текущий боевой слой и графовые переменные остаются authority; для opt-in NPC зеркальные hp/vars read-only либо маршрутизируются через core. До этапа 16 нельзя подключать legacy damage nodes к новым агентам как если бы authority уже существовала. Точный adapter требует аудита всех путей записи, включая direct local vars.

## 4. Tick contract и место интеграции

Существующий World::update: pause gate -> animation/прочие world updates -> Frame Behavior -> FixedPre/physics/Fixed -> camera/finish (Destroy, save/load, scene travel) -> sequence -> hierarchy/extract.

Предлагаемые hooks (имена проектные):
1. `alife_begin_frame(dt)` после Play/pause gate, до Frame Behavior, один раз за World::update. Ingest предыдущие завершённые observations, advance clock, назначить due jobs, evaluate immutable snapshot, stable commit глобальных фактов и intent, применить допустимые materialization requests на main thread до тиков графов. Не вызывать из play_physics_step или camera graph; headless core принимает exact duration напрямую.
2. Frame/FixedPre/Fixed/Camera Behavior исполняют полученные intents. Gameplay actions для opt-in фактов используют единый synchronous command/ack API на main thread там, где старым нодам нужен результат немедленно; не откладывать legacy return value молча. Pure A-Life batches закрываются до этой фазы.
3. `alife_end_gameplay_frame()` в camera/finish после локальных graph actions и Destroy reconciliation, до save/load requests. Collect authoritative observations, закрыть action outcomes, отметить допустимые transitions, сформировать immutable committed snapshot. Не создавать и не удалять entity внутри physics solver или во время обхода графов.
4. Save/load/travel на существующем barrier. Sequence идёт после него; его поздние наблюдения попадут в следующий tick. Если сериализуется новый тип sequence-owned gameplay facts, согласовать общий barrier до подключения, не сохранять частичный tick. Render extract не ждёт workers A-Life.
5. Если Play выключен — никаких A-Life ticks/спавнов. При paused && step_frames==0 — clock freeze. При разрешённом step-frame — один явный simulation time advance на переданный dt, не auto catch-up по wall clock. dt от реального World::update не гарантирует FPS parity физического боя; измерять отдельно.

Clock: накопление логического времени с debt, fixed steps, ограниченный work budget и max catch-up per frame, backlog metric. Логические deadlines не сдвигаются из-за FPS. Для перегруза не отбрасывать тики как physics accumulator; far aggregate/coalesce разрешён только при доказанной эквивалентности. Ограничения предотвращают зависание кадра, backlog при устойчивом превышении нагрузки явно диагностируется.

## 5. Scheduler и транзакции

Предлагаемые контракты интерфейсов (не существующий Rust API):
- SimulationRuntime::advance(duration, observations, executor) -> TickReport + requests.
- Snapshot: read-only owned/Arc с world_revision, tick и отсортированными hot records. Dirty snapshots/reuse только после измерения; begin с простой копией.
- Job: {tick, system_phase, subject_id, input_revision, job_seq}; result: Result<IntentBatch, JobError>. Все jobs pure, не читают глобальное wall time, не меняют World/registry.
- Command: {CommandId=(session_epoch,tick,system_phase,subject_id,seq), expected_revision(s), action_token, typed payload}. Commit key фиксирован по phase, priority class, stable subject ID, local sequence; глобальные ресурсные conflicts требуют explicit policy, а не случайного порядка завершения.
- Main thread проверяет preconditions, life/ownership, revision и capacity; all-or-nothing для transfers/claims/kill+loot; duplicate -> already applied, stale -> rejected + reason, failed -> retry/replan policy. Не публиковать эффект до commit.
- Events: {event_id,tick,sequence,cause_command,subject,region,payload}, порядок после commit, delivery cursor, bounded history. Для critical effects нужен retained delivery/ack либо явное отклонение новых noncritical запросов при заполнении; overflow не silently drops.
- Phases: time/expiry -> observations/lifecycle -> needs/knowledge -> goal/plan -> routing/tasks -> combat/economy/territory -> commit/notifications. Независимые jobs параллельны; зависимые phases barrier; cross-resource reads/writes revalidate. Стратегическое расписание не меняет правила индивидуальной identity.
- Executor adapter использует existing BatchExecutor::run_jobs_into_mode; serial path тот же pure evaluator и commit, без force_workers в обычном режиме. Поскольку API join-blocking, планировать ограниченные партии, не ждать неограниченный asynchronous result. BackgroundExecutor latest-task подходит лишь заменяемым запросам (например preview/path preparation), не критическим мутациям.
- При worker panic/error не commit неполные команды; оставить исходный record, release временные reservations, retry serial либо явная ошибка. Generation tokens и session epoch запрещают старым async результатам изменять новый мир.

## 6. Residency, navigation и lifecycle

- RegionRegistry: definitions отдельно от residency state Unloaded/Loading/Loaded/Unloading/Failed; каждый запрос имеет generation. Прежде чем adopt: parse/validate asset UID, entity IDs, navmesh refs, portal transforms, memory budget и owner set; main-thread transactional attach, rollback при failure. Удалять только принадлежащие региону entities; pin игрока, камеры, possession, боя, квеста.
- Runtime nav registry: RegionId -> Arc<NavMeshData> + revision. Адаптер должен принимать RegionId; legacy World::navmesh API сохраняется для существующих сцен. Global directed graph: edges с cost/time, capabilities, closures/revision; route planner не требует loaded mesh. Off-mesh links .genav — локальны; global portal — отдельное авторское соединение двух регионов.
- Lifecycle: Unmaterialized -> Activating -> Active -> Deactivating -> Unmaterialized, Dead и Removed терминальны для данного live AgentId. Тело/лут — отдельная сущность/record; respawn выдаёт новый ID. Активный executor единственный; generation меняется при handoff. На failure отменить transition и сохранить прежнюю authority.
- Materialize: проверить alive, region loaded, capacity, visibility/pins, валидную точку local nav/collision, prefab UID; подготовить ownership; spawn с suppress-start/rehydrate contract; создать все bindings/graphs/bodies, передать state, затем enable action executor. Текущий spawn_prefab(path,position)->u64 недостаточен для атомарного handoff (нет typed outcome/owned set в host API).
- Dematerialize: stop issuing new local actions, cancel pending jobs, reconcile committed facts, capture pose/action, cleanup всех принадлежащих дочерних сущностей, physics/audio/UI/anim/graph/nav refs, release transient claims; только после success переключить abstract executor. Если cleanup не гарантирован, не использовать текущий bulk remove как готовое решение.
- Region transition различает travel (сохранить сессию) и legacy scene replacement (для A-Life disabled — без изменений); не допускать reset play clock/registry при travel. Reentry проверяет identity/ownership, не повторяет OnStart effects.
- LOD зависит от player-relevant observers/possession, visibility/hearing, distance, route relevance, quest and combat pins, residency and budget. Camera debug не должен случайно материализовать мир как игрок, если не включён override. Hysteresis/dwell и bounded transitions. Нет готовой системы runtime LOD4 — проектная возможность.

## 7. Persistence, authoring, совместимость

- .ges: authoring descriptors + stable asset/region references; не хранить глобальные runtime records в авторской сцене. Session state в .gesave A-Life секции, независимая версия. При появлении семантически несовместимых saves повысить outer GESAVE_VERSION, чтобы старый executable не проигнорировал critical section. Новая версия должна читать v1 как disabled/empty.
- Snapshot только на commit barrier: config/world definition UID+schema fingerprint, clock/debt, ID allocator, canonical agent/faction/squad/claims/inventory/event data, pending scheduled events, RNG state/version, region states, action token/revisions and reconciliation table. Не сериализовать thread pools, raw handles, render cache, in-flight jobs; восстановить/reissue только идемпотентные задачи.
- Existing SaveFile::save_to_file использует std::fs::write, не atomic. Этап 28: temp в том же каталоге, flush/sync, platform-aware atomic replacement на Windows; старый файл сохраняется при failure. Не обещать atomic replacement без Windows test.
- Load preflight: parse/migrate/validate IDs, versions, mods and asset refs, topology and ownership до мутации World; prepare runtime, затем commit swap. Rebuild local bindings from saved .ges content, не spawn повторно. При ошибке сохранить прежний playable state. Existing apply_save не считать transactional для A-Life.
- Play start нового run создаёт registry; scene travel переносит registry; load заменяет registry валидированным snapshot; Stop отменяет async generations и освобождает session state, редакторский снимок откатывается как раньше. Disabled config default; старые assets/saves/graphs работают без A-Life.
- Authoring UID: использовать существующий AssetRegistry; runtime ID allocator не заменять new_uid(). Новые MetaKind/extensions, project config, mod mounting/packaging и migration fixtures — этап 27. Никаких обязательных имён .ges/.geb, hardcoded IDs и тегов. Если definition refs невалидны — explicit validation report before Play.

## 8. Реестр недостающих API и порядок реализации

Все имена ниже проектные. Никакой API ещё не добавлен этим документом.

| API/контракт | Этап |
|---|---:|
| SimulationConfig, SimulationTick, typed IDs, error types, WorldClock | 2 |
| PersistentRegistry, canonical state, ID allocation, lifecycle revision | 3 |
| due jobs, elapsed/debt, replay input, bounded tick budget | 4 |
| pure jobs, snapshot/command/ack, adapter BatchExecutor | 5 |
| GlobalGraph, RegionId/PortalId, route revision | 6 |
| edge progress, arrival and failure events | 7 |
| PlaySession scope, region ownership, per-region nav, transactional attach/detach | 8 |
| SimulationLODController and pins/budget | 9 |
| Prefab spawn-owned set + suppress-start, materialization mapping, cleanup/handoff | 10 |
| SmartObject claims, terrain jobs, needs, Utility, GOAP | 11–15 |
| BgHost domain bridge, authority-aware action/health path and action tokens | 16 |
| persistent observations and knowledge | 17 |
| squads, factions, combat ownership, minimal transfers, strategic state | 18–25 |
| Quest constraints, authoring UID schemas | 26–27 |
| atomic save, preflight migrations, reconciliation | 28 |
| Editor/debug/performance report | 29–34 |

## 9. Исходный baseline

### 9.1 Подтверждённые статические параметры

Это значения и ожидаемые assertions из кода, не результаты выполнения тестов.

| Параметр | Значение / источник |
|---|---|
| Physics fixed step | 1/60 с; аккумулятор ограничен 4 шагами, play.rs:697+ |
| Behavior schedules | Frame, FixedPre, Fixed; play.rs:697+,2454+ |
| Worker dispatch threshold | 120 000 ns оценочной работы партии; неизвестный граф оценивается 25 000 ns; play.rs:2699+ |
| Worker count | Настройка auto (0) или 1–32, изменение только вне Play; play.rs:3154+ |
| Local nav | Один NavMesh; sync queue budget configurable, async completions; play.rs:3216+ |
| Existing AI smoke | world/ai_perf_tests.rs:39–118, 64 преследователя, 4 пути/кадр в fixture, ожидается пустая очередь после 16 кадров обработки и движение >=48/64 к 120-му тику |
| Existing smoke metrics | artifacts/ai_64_agents_perf.csv: agents,budget,queue_after_16,moved_after_120,wall_ms. wall_ms включает создание World/bake/setup/120 ticks, не чистый p95 AI frame |
| A-Life current runtime | отсутствует в Cargo workspace; 0 новых simulation jobs. Не интерпретировать как измеренный нулевой CPU/RAM overhead |

### 9.2 Измерения (Windows, 2026-12-09)

Подробная конфигурация, все сырые результаты и метод: [ALIFE_BASELINE.md](ALIFE_BASELINE.md).

- Ryzen 7 5800X, 8/16, RAM 63.91 GiB, Windows 10 Pro 19045, Rust 1.95.0.
- Исходный smoke упал (65 графов вместо 64); исправлена изоляция fixture и добавлены замеры tick latency, без изменений runtime.
- Debug test build: exit 0. Прогрев и 5 измеряемых запусков: все exit 0, 64/64 moved, очереди 0.
- Медианы: p50/p95/p99 tick 0.200/0.216/0.232 ms; CPU time 93.75 ms; peak working set 22.87 MiB, max 23.03 MiB; sampled private memory 14.78 MiB.
- Behavior MT enabled, 8 workers, но 0 parallel jobs в этой нагрузке. Отдельный controlled A/B на worker-eligible jobs — этап 5.
- Не экстраполировать baseline на будущую A-Life или полный игровой кадр.

### 9.3 Воспроизводимый протокол повторного измерения

1. На доступном Windows PC использовать отдельный чистый checkout аудированной ревизии (не переключать и не очищать рабочую копию пользователя). Зафиксировать commit SHA, OS, CPU/logical cores, RAM, Rust/Cargo versions, profile Debug, worker count, nav async mode. Не обновлять зависимости.
2. Скомпилировать только существующий профильный тест: `cargo test -p graphon_app --lib --locked --no-run --message-format=json`. Из compiler-artifact взять executable тестового target graphon_app; сохранить build log и exit code.
3. Запустить найденный exe с фильтром `ai_64_agents_budget_and_movement_smoke --nocapture --test-threads=1` из корня checkout. Один warm-up и 5 измеряемых запусков; каждый запуск должен сообщать ровно один выполненный тест. Сохранять отдельные копии CSV, stdout/stderr и exit code. При падении не записывать ложный baseline.
4. Измерять **тестовый процесс**, а не cargo/компиляцию: wall time, TotalProcessorTime, PeakWorkingSet64 и выборку PrivateMemorySize64 (пиковая выборка, не точный OS peak); фиксировать метод и интервал измерения. На Windows допустим Process/Performance Counters. Не смешивать RSS и private bytes.
5. Для p95 frame cost использовать минимальный временный harness с тем же fixture, отдельно измеряющий 120+ ticks после warm-up; по умолчанию тест измеряет только суммарный wall_ms. Отдельно записать sync/async navigation и serial/parallel режимы, если harness их переключает. Не выдавать total wall_ms/120 за p95. Если harness ещё не готов, явно оставить эту строку незаполненной и ввести instrumentation на этапе 5 до сравнения.
6. Сохранить артефакты и краткую таблицу результатов в docs/ALIFE_BASELINE.md (CSV/log в artifacts/ согласно правилам проекта, без личных путей и лишних данных). Замерить позже тот же fixture с A-Life disabled и enabled, с одинаковыми setup и seed. Цель этапа 33 из плана — предварительная, не измеренный факт.

## 10. Проверяемые gates для дальнейшей реализации

- Stage 2: opt-in disabled by default, typed ID separation, finite input checks, no World dependency.
- Stage 3–5: canonical replay на одинаковом time/input stream, duplicate/stale rejection, scheduler fairness, serial/parallel parity, bounded queues and allocations telemetry.
- Stage 6–10: disconnected graph, closure/replan, no physics requirement for offline, repeated region and LOD handoff, rollback and generation mismatch.
- Stage 11–25: exclusive claims, bounded GOAP, no duplicate damage/loot, inventory conservation, knowledge not omniscient, stable squad/agent identity.
- Stage 26–34: protected quests, save/load all transition phases, old v1 saves, legacy scene/Behavior unchanged when disabled, Windows live smoke, performance comparisons.

Существующие подходящие тесты (прочитаны; запущен только ai_64_agents_budget_and_movement_smoke): ai_64_agents_budget_and_movement_smoke; background.rs typed_batch_reuses_buffers_and_preserves_order, typed_batch_isolates_panics_and_failed_chunks, batch_results_preserve_submission_order; nav.rs delayed_path_does_not_return_to_request_start и offmesh_jump_moves_capsule_and_survives_save; perception.rs memory_holds_target_after_los_loss; nav/asset.rs genav_round_trip; save_data.rs save_round_trip_preserves_state, future_version_rejected, apply_during_play_keeps_playing, save_preserves_behavior_runtime, save_preserves_group_vars_and_slots; asset_ids.rs ensure_uid_is_stable и merge_uids_keeps_base_uid_and_adds_mod_uid; editor/scenes.rs scene_of_entity_finds_owner.

## 11. Статус этапа 1

- [x] Изучены профильные исходники World/Play, BgHost/Behavior scheduling, worker pool, NavMesh, local combat/perception, multiscene, asset UID и save pipeline.
- [x] Зафиксированы карта зависимостей, ownership, единицы, compatibility, точки интеграции и отсутствующие API.
- [x] Определён минимальный путь расширения без изменений solver/renderer, статические baseline параметры и воспроизводимый протокол измерений.
- [x] Получены фактические CPU/RAM/tick baseline и результаты профильного smoke на эталонной машине — [ALIFE_BASELINE.md](ALIFE_BASELINE.md).
- [x] Критерии этапа 1 выполнены: аудит, контракты, измеренный baseline и открытые API. Отдельный MT A/B — этап 5.

Контракты — принятые проектные предложения для последующих этапов, а не подтверждённые реализованные интерфейсы. Численный quantum, порядок phases, ID strategy и точные hook signatures выбраны предварительно в рамках этого аудита; изменения фиксировать в документе до реализации соответствующего API. Профильная Debug test-сборка выполнена успешно после изоляции тестовой нагрузки; все шесть исправленных прогонов прошли. Полный suite не запускался. Runtime-код не изменён.

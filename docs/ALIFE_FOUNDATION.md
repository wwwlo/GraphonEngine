# A-Life — Foundation (этапы 3–5)

Ветка: feature/alife-world-simulation-20261209.
План: [ALIFE_IMPLEMENTATION_PLAN.md](ALIFE_IMPLEMENTATION_PLAN.md).
Контракты: [ALIFE_ARCHITECTURE_CONTRACTS.md](ALIFE_ARCHITECTURE_CONTRACTS.md).

## Статус

Headless foundation этапов 3–5 завершён по коду. В текущей доработке тесты намеренно не запускались по прямому указанию пользователя. Это не является заявлением о зелёной CI-приёмке. Scheduler теперь выбирает bounded top-K без сортировки всего backlog, а immutable evaluation snapshot после первого полного снимка синхронизируется только по изменившимся AgentRecord; при удержанном внешнем Arc выполняется безопасный полный rebuild.

## Этап 3 — persistent registry

- model.rs: AgentRecord, LifeState, ClaimKey, TransitionToken; стабильные ID отдельно от EntityId. Region-local pose, health, faction/squad, target, task, exclusive claim. Runtime-поля needs, inventory, route, plan и прочие доменные подсистемы добавляются на их собственных этапах.
- registry.rs: BTreeMap canonical ID order, живые индексы region/faction/squad, обратные target references, exclusive slot owner. Владелец состояния изменяет записи только через проверяемые операции. Не выдаются mutable AgentRecord.
- Монотонный allocator; Removed и Dead остаются в реестре. Максимальный u64 зарезервирован как exhausted cursor. Без переиспользования ID и без slot handles.
- Death/removal: preflight revisions, снятие claims/tasks, очистка входящих agent-target references с повышением revision, снятие из индексов. Не уничтожает World entity: materialization bridge будет на этапе 10.
- Lifecycle: Unmaterialized → Activating → Active → Deactivating → Unmaterialized; begin выдаёт generation token, finish подтверждает или откатывает; поздний token, смерть, неверная фаза отклоняются.
- RegistryCheckpoint v1: records + next_id. Restore валидирует nonzero IDs, duplicate IDs, high-water cursor, finite health/pose, life state, target references и exclusive claims, перестраивает производные индексы. Region/Faction/Squad/Task/Asset/SmartObject IDs типизированы, но проверка существования их авторских definitions отложена до этапов соответствующих подсистем. Снимок активных/переходных состояний логический; привязка физических entity к нему не реализована.

## Этап 4 — clock/scheduler

- Сохранён WorldClock и существующий диапазон tick_micros 1000..=60000000. ClockCheckpoint v1 хранит logical tick, pending microseconds + submicro remainder и дробный остаток. RuntimeCheckpoint v1 включает clock, registry, config, scheduled jobs, pause, scale и carry.
- SimulationRuntime::advance_into принимает exact Duration; integer scale (parts per million, 0..=16_000_000), 0 замораживает часы; disabled/paused также замораживают время и долг. Ненулевой scale сохраняет дробный carry. Длинный dt не отбрасывается, max_catch_up_ticks ограничивает работу, остаток остаётся долгом. В случае переполнения вход отклоняется. Для production frame adapter требуется преобразование f32/f64 dt с сохранением дробного остатка.
- Scheduler: due queue BTreeMap<(tick, AgentId), job>; один recurring/one-shot cursor на агента. Stable ordering: descending priority + ageing, ascending due tick, ascending AgentId. В каждом simulation tick выполняется до max_work_per_tick заданий. Отложенное recurring задание сохраняет исходную cadence, не перескакивает на текущий tick. Повторный запуск в том же tick не происходит; если поступление превышает пропускную способность, backlog растёт. Recurrence, выходящая за u64 tick range, не имеет достижимого следующего срока.
- RNG v1: counter-based mix(seed, agent, scheduled tick, purpose, sequence), независим от CPU timing, FPS и worker order.
- Сохранение и replay: YAML round-trip тесты, 30/60/144 FPS с равным integer Duration, сравнение полного лога и FNV-1a хэша сериализованного checkpoint. Хэш служит тестовой проверкой, не криптографическим или межверсионным форматом.

## Этап 5 — execution и commit

```text
due queue → selected jobs → immutable Arc<SimulationSnapshot>
          → JobExecutor (serial / shared BatchExecutor)
          → ordered typed Action → Command(actor, expected_revision)
          → stable owner-thread commit → TickReport + checkpoint
```

- JobExecutor принимает owned jobs и возвращает один результат на job в submission order. SerialExecutor изолирует panic. graphon_app::alife_executor::AlifeBatchExecutor заимствует existing BatchExecutor, использует run_jobs_into_mode (chunking, persistent workers, ordered outputs). Не создаёт отдельный pool, не вызывается из его worker или с render thread. Малые batch и один worker → serial; force_workers для A/B. Это адаптер, ещё не подключён к World::update / Play session, поэтому включение alife в project.gproj пока не запускает симуляцию игры.
- RAW/WAR: все решения одного tick читают один pre-commit snapshot (snapshot isolation), mutations только после окончания evaluation. Это не general serializable transaction/read-set engine. WAW: revisions источника и изменяемой цели Kill, live checks, atomic claims. Stable priority/age/due/ID commit разрешает конкуренцию; проигравшая команда получает RegistryError. Death инвалидирует target references, stale commands и будущие jobs. Произвольные многосущностные read/write transactions будут расширены при реализации экономики/боёв.
- На job сейчас ровно одна типизированная Action (или None). TickReport содержит ordered results, logical scheduled tick и commit tick, sequence внутри тика. Полноценная EventId bus и persistent event journal — позднее. Owner commands используют тот же API, но пока не попадают в TickReport.
- Evaluation failure: весь текущий tick не применяется, queue cursors и clock не продвигаются, уже завершённые reports сохраняются у вызывающей стороны; retry с Duration::ZERO, чтобы не начислять dt повторно.
- Scratch reuse: snapshot Vec, selected, jobs, action results, command Vec и adapter scratch. Scheduler selection использует bounded max-heap: полный due backlog сканируется один раз, но сортируется только top-K в пределах max_work_per_tick. Immutable snapshot после warm-up обновляет только registry records из отдельного snapshot_dirty; полный clone нужен только для первого снимка или если evaluator удержал старый Arc. Metrics: queue_depth, due/deferred/evaluated, oldest_due_age, pending_ticks, selection/snapshot/evaluation/commit wall nanoseconds, snapshot_records_copied и scratch capacity growth. Capacity growth — proxy, не глобальный allocator counter. TickReport и index updates продолжают выделять память. BatchExecutor синхронный: caller ожидает completion, поэтому его wall входит в main-thread budget. Не блокирует render напрямую; фактические frame latency не заявляются без измерений.

## Проверки

```sh
cargo test --locked -p graphon_alife
cargo test --locked -p graphon_app --lib alife_executor::tests
cargo test --locked -p graphon_app --lib alife_parallel_ab_measurement -- --ignored --nocapture
```

Foundation tests: 10 000 records, YAML restore, tombstones and indices, invalid checkpoint links/claims/health/cursor, generation rollback and stale revisions, 30/60/144 FPS event/hash parity under work budget, time scale/pause/debt/save-resume, claims/death conflicts, panic rollback and retry. В этой задаче они не запускались по указанию пользователя.

App tests: serial vs forced shared worker pool (4 workers, 1024 agents, 10 ticks), mixed claims and death; separate ignored A/B harness (1024 worker-eligible agents, 1 warmup + 20 measured ticks, deterministic CPU workload, parity on each tick). The benchmark compares evaluation wall time only, not rendering or whole-frame speed. No speedup claimed without actual run.

No new runtime dependencies, no changes to renderer/physics/legacy Behavior, no modifications to master.

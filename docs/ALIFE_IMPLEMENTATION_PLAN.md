# A-Life — план реализации автономной симуляции мира

Дата проверки: 2026-12-11. Этапы 1-34 представлены кодом; интеграция в master и целевые тесты выполнены. Подробные результаты и открытые критерии: ALIFE_PRODUCTION_READINESS.md. Production Readiness не подтверждена.
Ветка: master (интеграция feature/alife-world-simulation-20261209).

## 1. Цель и границы

Создать универсальную, настраиваемую A-Life для GraphonEngine по мотивам оригинальной трилогии S.T.A.L.K.E.R., без копирования исходного кода X-Ray, игровых ресурсов или сценариев. Мир живёт независимо от присутствия игрока: агенты перемещаются между регионами, выполняют задачи, удовлетворяют потребности, взаимодействуют, воюют, торгуют и изменяют территории. При приближении игрока абстрактное состояние непрерывно переходит в полноценный игровой объект. Сюжет и дизайнерские ограничения имеют явный контракт с симуляцией.

Не ограничивать систему сталкерами, оружием, аномалиями или конкретными группировками. Все такие сущности задаются контентом. Не требовать GPU, сетевого сервера, обучения нейросетей или внешних сервисов. На первом этапе single-player; multiplayer и детерминизм между разными архитектурами CPU не обещаются.

## 2. Основание в текущем движке

План составлен по Cargo.toml, README.md, AGENTS.md, memory/PROJECT_MEMORY.md, memory/ai-topic.md, memory/multiscene-topic.md и docs/BEHAVIOR_GRAPHS.md, docs/ARCHITECTURE.md, docs/SAVES.md в master. Перед кодированием уточнить актуальные сигнатуры и тесты в исходниках (этап 1).

| Имеется по документации | Переиспользование / необходимое расширение |
|---|---|
| graphon_behavior, BgHost, .geb, Frame/Fixed, tick_interval, lod_distance/lod_interval | Локальное выполнение действий; текущий throttling не заменяет симуляцию выгруженных агентов |
| graphon_app/src/behavior_graph/{nav,perception,combat}.rs | Адаптеры локальной навигации, восприятия и боя |
| NavMesh, off-mesh links, .genav | Локальные пути и bake связей глобального графа |
| Групповой blackboard, claims/slots | Тактическая координация online; отдельное постоянное состояние отряда |
| graphon_physics / graphon_jolt | Физика и запросы только материализованных агентов |
| Single World, additive scene primitives | Runtime residency регионов, владение сущностями, выгрузка без потери persistent state; не переносить editor-only LoadedScene в ядро |
| .ges, UID ассетов, префабы, теги | Авторинг агентов, территорий, порталов и шаблонов |
| .gesave, runtime sections, Play/Stop rollback | Версионированное состояние A-Life и восстановление без дублей |
| .geseq, события Behavior, игровой UI | Сюжетные ограничения, задания, телеметрия и отладка |

Не считать навигацию между выгруженными сценами, runtime streaming, полноценный scheduler A-Life и управление экономикой готовыми только на основании существующих примитивов. Ветку и документ не считать реализацией кода.

## 3. Архитектура и инварианты

Предлагаемый новый крейт crates/graphon_alife — чистое CPU-ядро без зависимостей от graphon_app, egui, wgpu, физического мира и живых entity handles. graphon_app владеет SimulationRuntime и адаптерами; graphon_behavior взаимодействует с ним через BgHost / доменные ноды, без циклических зависимостей. Не вводить обязательных новых сторонних зависимостей без необходимости. Предлагаемые модули: model, registry, clock, scheduler, navigation, residency, smart_objects, smart_terrain, needs, utility, planner, squads, factions, combat, economy, population, events, quests, persistence, diagnostics.

```mermaid
flowchart TD
    A[World authoring assets] --> B[Persistent agent registry]
    B --> C[Simulation scheduler]
    C --> D[Needs / Utility / GOAP]
    C --> E[Global navigation / Smart Terrain]
    C --> F[Squads / factions / economy]
    D --> G[Intent and command buffers]
    E --> G
    F --> G
    G --> H[Deterministic commit]
    H --> B
    H --> I[Residency bridge]
    I --> J[World / Behavior / Jolt / Animation]
    J --> K[Observations and action results]
    K --> C
    H --> L[Save / events / diagnostics]
```

- Persistent AgentId, SquadId, FactionId, RegionId, TerrainId, TaskId, EventId и item instance ID не равны временным EntityId. Стабильные ссылки на ассеты через UID; генерация ID и коллизии валидируются. Никогда не опираться на захардкоженные ID сцены.
- AgentRecord: identity, archetype, faction, life state, region/portal/edge progress, pose, health, needs, inventory, intent, plan cursor, task/claim, RNG, time, revision. Холодные данные отдельно от горячих; хранить только необходимое для восстановления.
- Единственный источник истины для глобальных фактов — persistent state. В Full/Reduced локальный World владеет физической позой и исполнением действий, публикует результаты через мост; абстрактный исполнитель выключен. Для здоровья/инвентаря/смерти единый commit API во всех LOD. Таблица ownership для каждого поля обязательна.
- Lifecycle: Unmaterialized -> Activating -> Active -> Deactivating -> Unmaterialized; Dead/Removed — явные переходы. Транзакция materialize/dematerialize с резервированием ID, generation token, rollback при ошибке. Не более одного живого представления агента.
- Snapshot -> parallel pure evaluate -> typed commands -> stable sorted commit -> events. Никаких мутаций World из worker. Конфликты ресурсов, целей, мест и предметов разрешаются при commit, не порядком потоков.
- События имеют tick, sequence, ID и причину; команды с precondition revision идемпотентны, просроченные отклоняются. Очереди ограничены, критические события не теряются.
- Симуляция opt-in, Play-only; пауза замораживает часы; Stop восстанавливает исходное состояние, старые проекты работают как раньше.
- Никаких видимых телепортов, респавна погибшего агента или исчезновения квестовых объектов из-за LOD. При невозможности корректной активации откладывать переход, логировать причину.

### 3.1 Уровни симуляции (настраиваемые исходные ориентиры)

| Уровень | Частота принятия решений | Исполнение |
|---|---|---|
| LOD0 Full | 10–30 Гц / события | Полная локомоция, Jolt, анимация, восприятие; физика по штатному Fixed |
| LOD1 Reduced | 5–10 Гц | Материализованное упрощённое поведение, движение без рывков, физика по необходимости |
| LOD2 Abstract | 0.5–1 Гц | Индивидуальные записи, маршруты, потребности и абстрактный бой |
| LOD3 Strategic | раз в 10–60 игровых секунд | Группы, ресурсы, территории, агрегированные расчёты; сохранение индивидуальных идентичностей |
| LOD4 Event | по расписанию событий | Дальние регионы без постоянного polling; аналитическое продвижение времени |

Порог расстояния — лишь один сигнал: residency, видимость/слышимость, прогноз пути игрока, квест, бой, possession, бюджет и ручной override. Два порога и dwell time исключают дребезг. Критичные агенты получают pin; если Full недоступен, не создавать представление в выгруженной сцене. Числа не измерены и подлежат настройке на эталонной машине. LOD3/4 не должны разрушать непрерывность времени, инвентаря и личности. Отдельно ограничить MaxActiveAgents, MaxWorkPerTick, MaxCatchUpTicks, MaxMaterializationsPerFrame.

## 4. Очередь I — фундамент

### Этап 1. Аудит и контракты

Результат: [ALIFE_ARCHITECTURE_CONTRACTS.md](ALIFE_ARCHITECTURE_CONTRACTS.md). Статический аудит и проектные контракты зафиксированы; CPU/RAM и tick baseline измерены на Windows: [ALIFE_BASELINE.md](ALIFE_BASELINE.md). Профильная Debug test-сборка и 5/5 измеряемых прогонов успешны. Этап закрыт; отдельный parallel A/B на worker-eligible workload — этап 5.
- Изучить исходники World/Play, BgHost, behavior scheduling, NavMesh, multiscene, asset UID, prefab, save_data и реальные возможности потоков.
- Зафиксировать baseline CPU/memory, ownership, карту зависимостей, единицы измерения, правила совместимости и точки интеграции.
- Выбрать минимальные места расширения, не менять рендер и физический solver.
**Критерий:** утверждённые контракты и baseline; отсутствующие API перечислены, а не представлены готовыми.

### Этап 2. Core и конфигурация

Результат: [ALIFE_CORE.md](ALIFE_CORE.md). Реализованы независимый крейт, типизированные ID, валидируемая конфигурация, часы и project opt-in. Код этапа завершён; тестовый прогон в текущей задаче пропущен по указанию пользователя.
- Добавить graphon_alife в workspace, типизированные ID, валидируемый SimulationConfig, WorldClock, seed, диагностические ошибки.
- Разделить immutable authoring definitions и mutable runtime.
- Включение через проект/сцену; разумные defaults, валидация NaN/inf, отрицательных/предельных значений.
**Критерий:** headless unit tests, старый проект без настройки не меняет поведение.

### Этап 3. Persistent registry и lifecycle
Результат: [ALIFE_FOUNDATION.md](ALIFE_FOUNDATION.md). Реестр, lifecycle, tombstones, индексы, независимый snapshot-dirty tracking и round-trip fixture 10 000 записей реализованы. Код этапа завершён; тестовый прогон в текущей задаче пропущен.
- AgentRecord, индекс по региону/фракции/отряду, регистрация, создание, удаление, смерть, tombstone, revisions.
- Разрешение ссылок и очистка claims/tasks при смерти; проверка ID при загрузке.
- Индексы и генерации безопасны при переиспользовании слотов.
**Критерий:** round-trip 10 000 записей, нет повторов ID и висячих ссылок.

### Этап 4. Clock и Scheduler
Результат: [ALIFE_FOUNDATION.md](ALIFE_FOUNDATION.md). Реализованы scheduler, time scale, pause, debt, RNG и checkpoint. Scheduler выбирает top-K в пределах work budget без сортировки всего due backlog. Код этапа завершён; тестовый прогон в текущей задаче пропущен.
- Фиксированный simulation tick, независимый от FPS, time scale, пауза, budget, min/max dt.
- Очередь due jobs, приоритеты, ageing, catch-up, детерминированный RNG по агенту/тику; сериализация курсоров.
- Не пропускать семантически важные тики при перегрузке; coalesce только математически эквивалентные обновления.
**Критерий:** одинаковый лог событий и итоговый хэш при 30/60/144 FPS для одного seed и входов.

### Этап 5. Многопоточное ядро
Результат: [ALIFE_FOUNDATION.md](ALIFE_FOUNDATION.md). Реализованы snapshot/command/commit, адаптер существующего BatchExecutor, serial fallback и A/B harness. Immutable snapshot после первого полного снимка обновляется по dirty records и сохраняет общий pre-commit view для произвольных reads. Добавлены отдельные selection/snapshot метрики. Код этапа завершён; тестовый прогон и A/B-замеры в текущей задаче пропущены.
- Chunk-based jobs, immutable snapshot, reuse buffers, typed command buffer, стабильное разрешение RAW/WAR/WAW и конфликтов.
- Интеграция с существующим планировщиком только после аудита, без вложенных thread pools и блокировки рендер-потока.
- Serial fallback и лимит работы; метрики очереди, задержки и allocations.
**Критерий:** эквивалентность serial/parallel для одинаковых входов; стресс конкурентных claims и смерти.

## 5. Очередь II — мир, перемещение и AI LOD

### Этап 6. Global Navigation Graph
Реализация: [ALIFE_LIVING_WORLD.md](ALIFE_LIVING_WORLD.md). Код этапа завершён: hierarchical routing, bake/cache invalidation и disconnected/blocked diagnostics. Тестовый прогон пропущен.
- Region/Portal/GraphNode/Edge, направленные связи, стоимость по типу агента, время пути, ограничения и закрытия.
- A* с допустимой эвристикой или Dijkstra; иерархические маршруты, cache invalidation по topology revision.
- Bake порталов из авторских маркеров и .genav; не связывать сцены по их именам или случайным ID.
**Критерий:** маршрут между тремя регионами, перестроение после закрытия ребра, диагностика disconnected graph.

### Этап 7. Offline Movement
Реализация: [ALIFE_LIVING_WORLD.md](ALIFE_LIVING_WORLD.md). Код этапа завершён: deadlines, replan/waiting/unreachable и единый per-agent speed/load/health profile Online/Offline. Тестовый прогон пропущен.
- Прогресс по ребру, скорость/стоимость движения, время прибытия, очередь ожидающих переход, точки остановки.
- Агенты продолжают путь при выгрузке сцены, учитывают ранения, переносимый груз, опасность и закрытие маршрута.
- Согласовать локальную точку выхода/входа и остаточный путь.
**Критерий:** время пути не зависит от FPS и переходов LOD; недостижимый маршрут завершает задачу явной ошибкой.

### Этап 8. Runtime Region Residency
Реализация: [ALIFE_LIVING_WORLD.md](ALIFE_LIVING_WORLD.md). Код этапа завершён: generation-token residency, ownership/pins/rollback, dormant runtime state, reclamation и invariant diagnostics. Тестовый прогон пропущен.
- Runtime реестр загруженных регионов и ownership сущностей; адаптировать additive primitives без зависимости от EditorSession.
- Асинхронно подготовить данные, на main thread атомарно добавить/удалить мир, обновить NavMesh/физику/ассеты.
- Pin для игрока, квестов, переходов и активных взаимодействий; отмена загрузки и rollback.
**Критерий:** многократное A->B->A, без дублей, утечки handles и потери глобального состояния.

### Этап 9. Simulation LOD Controller
Реализация: [ALIFE_LIVING_WORLD.md](ALIFE_LIVING_WORLD.md). Код этапа завершён: LOD0–4, hysteresis/dwell, spatial candidates, budgets, staged transition и assessment diagnostics. Тестовый прогон пропущен.
- Реализовать классификацию LOD0–4, гистерезис, dwell, budgets, приоритеты, override и диагностику причин.
- Пространственный индекс вместо полного сканирования каждый кадр; не понижать критических агентов при перегрузке.
- Плавная смена частоты decision tick без рывков локомоции; staged promotion/demotion.
**Критерий:** проход игрока по границе не вызывает постоянных переключений; при дефиците бюджета сохраняются жизненно важные события.

### Этап 10. Online/Offline Bridge
Реализация: [ALIFE_LIVING_WORLD.md](ALIFE_LIVING_WORLD.md). Код этапа завершён: transactional lifecycle, placement/visibility, health/animation/corpse/loot и revision-safe target/task/claim/inventory/intent handoff. Тестовый прогон пропущен.
- Materialize из префаба по AgentId, resolve refs, восстановить позу, здоровье, инвентарь, intent и animation-compatible state.
- Dematerialize: остановить графы/физику, забрать факты и прогресс, снять локальные ссылки, переключить ownership.
- Защита от видимой материализации/дематериализации; безопасная точка на NavMesh, резервирование слота и rollback.
- Живой агент, тело погибшего и лут — разные lifecycle; не возрождать через повторный spawn.
**Критерий:** 100 циклов переключения в тесте без дублей, потери предметов, здоровья, задач и накопления тел.

## 6. Очередь III — автономное индивидуальное поведение

### Этап 11. Smart Objects
- Универсальные интерактивные объекты и slots: кровать, костёр, рабочее место, дверь, контейнер, торговый прилавок.
- Affordances, условия использования, вместимость, время, очередь, claim TTL, owner token, release при отмене.
- Online исполняет взаимодействие, Offline моделирует результат по тому же контракту.
**Критерий:** конкуренция нескольких агентов за один slot не даёт двойного владельца.

### Этап 12. Smart Terrain
- Территория, job definitions, capacity, priority, допустимые archetypes/factions, вход/выход, расписание, доступность.
- Динамическое распределение работ (охрана, отдых, патруль, работа, логово) и альтернативы; lease/reservation.
- Дизайнерские jobs и свободные цели совместимы: terrain не превращается в обязательный источник мотивации.
**Критерий:** агенты занимают свободные работы, уходят при угрозе, заменяют погибших согласно политике.

### Этап 13. Needs и индивидуальность
- Голод, жажда, сон, безопасность, здоровье, социальность и стремление к ресурсам — opt-in данные архетипа.
- Скорости, пороги, clamps, traits, time integration, статусные эффекты и причины выбора.
- Возможность полностью отключить конкретную потребность; Offline обновление по elapsed game time.
**Критерий:** при дефиците еды агент самостоятельно ищет источник, после насыщения возвращается к другой цели.

### Этап 14. Utility AI
- Data-driven scoring goals: кривые, контекст, weights, hard constraints, normalized inputs, cooldown и inertia.
- Детерминированный tie-break; переоценка по событиям, аварийное прерывание, fallback при отсутствии доступных целей.
- Debug score breakdown; предотвращение постоянного переключения целей.
**Критерий:** разные traits дают объяснимо разные приоритеты, угрозы прерывают отдых.

### Этап 15. GOAP Planner
- Типизированные facts, action preconditions/effects/cost, ограниченный A*/best-first search.
- Лимиты depth/nodes/time, кеш по world revision; partial plans, invalidation, retry/backoff.
- Общий ActionSpec с online/offline исполнителями, failure reason, cancel и компенсацией reservations.
**Критерий:** цепочки получить ресурс -> добраться -> использовать; при блокировке строится альтернативный план без зависания.

### Этап 16. Behavior Bridge
- .geb отвечает за локальное исполнение действий; A-Life выбирает цели и владеет стратегическим состоянием.
- Доменные ноды: AgentId, GetNeed, GetIntent, RequestGoal, ClaimJob, ResolveTarget, CompleteAction, FailAction, EmitWorldEvent.
- Типизированные handles/ссылки, BgHost адаптер; async completion с token и отменой; события materialized/dematerialized.
- Повторная загрузка не повторяет уже committed эффекты on-start. Existing graphs не меняются без opt-in.
**Критерий:** одно действие имеет одинаковые логические эффекты online и offline, старый .geb продолжает работать.

### Этап 17. Perception, Memory и Knowledge
- Online — адаптер зрения/слуха/локальных запросов; Offline — вероятностные наблюдения по общему пространству/событиям.
- Last known position, timestamp, confidence, decay, источник сведений; различать истину мира и знание агента.
- Обмен информацией при встречах, через отряд, сообщения и слухи; не выдавать всеведение AI.
**Критерий:** скрытая цель не обнаруживается мгновенно, устаревшие сведения теряют достоверность.

## 7. Очередь IV — группы, конфликты и экосистема

### Этап 18. Squad System
- Persistent SquadId, лидер, состав, роли, formation, rally point, коллективная цель и индивидуальные overrides.
- Переизбирать лидера, объединять/делить отряды без потери AgentId; мост в существующий групповой blackboard.
- Движение и приказы в Abstract/Strategic, локальная координация в Full.
**Критерий:** отряд пересекает границы сцен, сохраняет состав, корректно действует после гибели лидера.

### Этап 19. Factions и отношения
- Дипломатическая матрица, репутация персонажей, изменяемые отношения, союз/нейтралитет/вражда.
- Отделить общую политику фракции от индивидуальной памяти; data-driven правила изменения.
- Отряды получают приказы, но могут отказаться согласно политике, состоянию и ограничениям.
**Критерий:** смена отношений влияет на торговлю, угрозы и выбор маршрута без жёстких имён фракций.

### Этап 20. Abstract Combat Resolver
- Вход: участники, наблюдения, экипировка/боезапас, здоровье, прикрытие, мораль, численность, расстояние и время.
- Seeded resolution коротких интервалов, ранения, расход, отступление, смерть и лут; не моделировать физические пули offline.
- Транзакция combat ownership: при материализации закрыть предыдущий абстрактный интервал, передать актуальные факты.
- Калибровка статистического соответствия online бою, не обещать покадровое совпадение.
**Критерий:** нет двойного урона/лутирования при переходе в бой; воспроизводимые результаты для одинакового seed.

### Этап 21. Territory Control и стратегия
- Граф территорий, ценность, supply, гарнизоны, разведданные, capture/defend/reinforce, cooldown.
- Планирование ресурсов и целей на уровне фракций; предел экспансии и конфигурируемый баланс.
- Возможность сценария без войны, без захвата сюжетных зон, с динамическими фронтами.
**Критерий:** две группировки автономно меняют контроль и реагируют на потерю снабжения.

### Этап 22. Inventory и торговля
- Типизированные ItemId/ItemInstanceId, stack, capacity, ownership, durability, валюта и transfer API.
- Купить/продать/обменять, резервировать ресурсы, отменять операции при смерти/переключении LOD.
- Online инвентарь использует те же факты, а не вторую независимую копию.
**Критерий:** консервация количества предметов и денег за исключением явно зарегистрированных source/sink.

### Этап 23. Economy и логистика
- Источники и потребители, производство, переработка, запасы, транспортировка, спрос/предложение, ограниченные цены.
- Дефицит порождает задачи покупки, доставки, поиска и охраны; граф снабжения и резервирование грузов.
- Разреженные обновления регионов, защита от бесконечной генерации денег и тупиков экономики.
**Критерий:** разрыв торгового пути создаёт измеримый дефицит, доставка восстанавливает supply.

### Этап 24. Population и экосистема
- Archetype rules, spawner capacity, миграция, смертность, восстановление популяций, resource limits.
- Выбор места рождения/появления вне видимости, cooldown, лимиты по региону; новые агенты получают новые ID.
- Хищник/добыча, опасные зоны, сезон/день-ночь как конфигурируемые правила.
**Критерий:** 7 игровых суток без неконтролируемого роста, исчезновения защищённых популяций и возрождения конкретных погибших.

### Этап 25. World Events и расписания
- Типизированные события: погода, опасность, изменение маршрута, нападение, смерть, торговля, слух, сюжет.
- Подписки по региону/фракции/агенту, TTL, bounded history, дедупликация, persistent event scheduling.
- Дневной распорядок и глобальные опасности (например, выброс) через правила контента; убежища имеют capacity и claims.
**Критерий:** событие влияет на удалённые регионы и доступные задачи, не требуя загруженных сцен.

## 8. Очередь V — сюжет, сохранения и авторинг

### Этап 26. Quest Constraints и Dynamic Tasks
- Hard/soft constraints: protected actor, stay region, reserve item/slot, no combat, schedule lock, allow dynamic consequences.
- Явные конфликтующие правила, приоритеты и диагностика; lock lease/owner и освобождение по окончании задания.
- Генерация второстепенных заданий из реальных потребностей мира с предусловиями, сроками и альтернативами при провале.
- Сюжетные .geb/.geseq через события и адаптеры; NPC не может завершить обязательную сюжетную цель вместо игрока без разрешения дизайнера.
**Критерий:** случайная симуляция не ломает обязательную сюжетную цепочку, но разрешённые последствия сохраняются.

### Этап 27. Scene Components и Asset System
- Предлагаемые компоненты: AlifeAgent, AlifeRegion, AlifePortal, SmartTerrain, SmartObject, PopulationSpawner, QuestConstraint.
- Предлагаемые отдельные asset types: AgentArchetype, ActionSet, NeedsProfile, FactionDefinition, EconomyRules, WorldSimulationDefinition; расширения выбрать после аудита registry.
- .ges хранит authoring и UID refs, не живые runtime records; validate missing UID, version, duplicate ID, tags и graph connectivity.
- Обновить Content Browser, prefab/scene serialization, упаковку и mod loading без hardcoded paths.
**Критерий:** новые данные round-trip, старые .ges читаются, ссылки валидируются до Play.

### Этап 28. Persistence и миграции
- Версионированная секция A-Life в .gesave: clock, registry, inventory, needs, plans/claims, scheduler, RNG, squads, factions, economy, event queue, region/LOD ownership.
- Сохранение на commit barrier; незавершённые команды либо committed, либо не сохранены. Atomic write через существующий save pipeline.
- Restore сначала persistent state и schema migrations, затем регионы, reconciliation активных entity bindings, runtime rehydration; не спавнить повторно объекты из .ges snapshot.
- Старые saves default disabled/empty; будущие версии отклонять без частичного изменения мира. Моды/удалённые UID: явно задокументированная политика ошибок и fallback.
- Stop/Play reset, scene travel и game load разделены.
**Критерий:** save/load во время пути, боя, торговли и перехода LOD продолжает состояние без дублей; сравнение с непрерывным replay.

### Этап 29. Editor Authoring
- Панель A-Life: регионы/порталы, граф связей, Smart Terrain jobs/slots, profiles, factions, policies.
- Gizmos, inspector, ссылки на ассеты, проверка достижимости и конфликтов, preview без изменения авторских данных.
- Undo/redo, multiscene ownership, opt-in per project; настройки бюджета и debug controls.
**Критерий:** тестовый мир создаётся в редакторе без ручного изменения ID и файлов; UI layout guard.

### Этап 30. Simulation Debugger и telemetry
- World map/overlay, LOD цвет, trajectories, current goal/plan, utility scores, knowledge, claims, event log, faction/economy state.
- Pause/step simulation, seed, select AgentId, pin, trace ring buffer; debug команды через безопасный runtime API.
- Метрики p50/p95/p99 по стадиям, worker utilisation, due-job backlog, transition cost, allocations, bytes/agent, active counts, save size.
**Критерий:** можно объяснить причину выбора действия, перехода LOD и конфликта без чтения исходников.

## 9. Очередь VI — проверка и production readiness

### Этап 31. Вертикальный срез и демонстрационная сцена
- Новый тестовый мир (предлагается assets/scenes/locations/cordon.ges и связанные регионы) с тремя регионами, лагерями, базами, порталом, торговцем, убежищем, двумя фракциями и нейтральными агентами.
- Показать переходы LOD, работу, отдых, патруль, бой, торговлю, поставки, опасность, сюжетную защиту; игрок может наблюдать, вмешаться, уйти и вернуться.
- Headless сценарий на тех же definitions; не использовать сцены пользователя как разрушаемые тестовые fixtures.
**Критерий:** end-to-end прохождение, состояние мира изменяется без игрока, результат виден после возвращения.

### Этап 32. Conformance, replay и fault injection
- Unit/property/integration: clock, routes, claims, inventory conservation, RNG, plans, event order, ownership, death, save migration.
- Сравнить разные FPS, serial/parallel, непрерывную симуляцию и save/load; статистически проверить online/offline outcomes на наборе seeds.
- Ошибки: отсутствующий prefab, сломанная ссылка, неудачная загрузка региона, переполнение бюджета, устаревшая команда, уничтожение цели, повреждённый save.
- Долгий headless прогон (1/7/30 игровых суток), воспроизводимые отчёты и хэши canonical state; не требовать равенства floating-point на разных CPU без отдельной спецификации.
**Критерий:** нет panic, invalid refs, двойных entity, потерянных критических событий, отрицательных запасов и неконтролируемого роста памяти.

### Этап 33. Производительность
- Benchmarks 100 / 1 000 / 10 000 / 100 000 persistent agents и разные доли Full/Reduced; 100k — стресс-цель, не обещание поддержки.
- SoA hot state, компактные индексы, due queue, spatial partition, batching, dirty snapshots, bounded caches, pool commands; оптимизировать только измеренные узкие места.
- Адаптивный budget и деградация далёких LOD; fairness/ageing, не ограничивать обязательные события молча.
- Предварительный ориентир на выбранном эталонном ПК: 1 000 persistent agents при 30–50 активных, p95 main-thread A-Life <= 2 ms на кадр и без устойчивого backlog; 10k исследовать отдельно. Не включать в этот бюджет стоимость всего рендера и физики; публиковать их отдельные метрики. Зафиксировать CPU, конфиг, seed, сборку, длительность и активные агенты.
**Критерий:** сравнение с baseline, отчёт о latency/memory/throughput; если цели не достигнуты — конкретный bottleneck и открытый статус, не скрывать результат.

### Этап 34. Production Readiness и документация
- Публичные API, versioning, schema migrations, validation, authoring guide, troubleshooting, ограничения.
- Проверить .geb backward compatibility, Play/Stop, packaging/runtime player, mod loading, debug build, релевантные unit/integration suites и live smoke.
- CI headless replay и короткий performance smoke, длинный benchmark отдельно; логи в artifacts/, код выхода сохранять.
- Code review и исправление находок по каждому этапу. Не добавлять релизную сборку без явной просьбы.
**Критерий:** документированное соответствие всем обязательным критериям, тесты и smoke с фактическими результатами, никаких незакрытых критических дефектов.

## 10. Порядок поставки и контрольные точки

| Поставка | Этапы | Результат |
|---|---|---|
| M1 Headless core | 1–5 | Persistent registry, clock и scheduler |
| M2 Living world | 6–10 | Межрегиональное перемещение и безопасный Online/Offline |
| M3 Autonomous NPC | 11–17 | Smart Terrain, потребности, планирование, Behavior |
| M4 World dynamics | 18–25 | Отряды, фракции, абстрактный бой, экономика, популяции |
| M5 Game integration | 26–30 | Сюжет, ассеты, сейвы, редактор, debugger |
| M6 Production | 31–34 | Демо, conformance, профилирование и готовность |

Этапы 1–10 — обязательный фундамент. Ранний минимальный вертикальный smoke вводить уже с этапов 7–10, расширять при каждой поставке, финальное демо на 31. Этапы 22–23 зависят от единого inventory API: минимальные item transfers, необходимые для 20, вводятся на 20 и расширяются на 22. Минимальный save/restore тест ядра появляется на 3–4, полноценная .gesave интеграция на 28. Минимальные schema fixtures и adapter tests добавляются по мере реализации, полноценный авторинг на 27–29.

## 11. Риски и нецели

| Риск | Решение |
|---|---|
| NPC портит сюжет | Явные constraints, leases и управляемые последствия |
| Видимый teleport, дубль агента | Residency/visibility gates, ID mapping, atomic transition |
| Расхождение боя между LOD | Общие факты и эффекты, ownership handoff, статистическая калибровка |
| Непредсказуемая многопоточность | Snapshot, typed commands, stable commit, replay |
| Взрыв GOAP/экономики | Ограниченный поиск, sparse schedules, caps, telemetry |
| Утечки при streaming | Region ownership, generation tokens, release handles, стресс-тест |
| Save/load ломает состояние | Versioned transactional snapshot и reconciliation |
| Лишняя сложность | M1/M2 сначала; подсистемы opt-in и data-driven |

Не переносить ограничения X-Ray как обязательные правила: Smart Terrain не заменяет все индивидуальные потребности; сюжетная безопасность не требует замораживания всего мира; дальние NPC не обязаны исчезать. Одновременно не обещать полную физическую симуляцию всех агентов, бесконечные популяции или идеальное соответствие online/offline. Сначала измерить, затем повышать fidelity.

## 12. Источники и статус

Вдохновение: концепция Online/Offline A-Life, глобальная навигация, Smart Terrain и отряды оригинальной трилогии S.T.A.L.K.E.R. Архитектура здесь самостоятельная, под GraphonEngine и MIT workspace. Исходный код и контент X-Ray не включаются.

Связанные документы: [ARCHITECTURE.md](ARCHITECTURE.md), [BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md), [SAVES.md](SAVES.md), [ASSETS.md](ASSETS.md), [THREADING.md](THREADING.md), [PHYSICS.md](PHYSICS.md).

Текущий статус на 2026-12-09: исходный код подсистем этапов 1–34 поэтапно добавлен в feature/alife-world-simulation-20261209. Для M6 (31–34) поставлены три сцены A-Life, headless fixture/replay/conformance, пространственный broadphase боя, ограниченный отбор cognition jobs, пакетная синхронизация реестра, адаптивный budget, телеметрия, ручной CI и документы. Это статус реализации кода, **не подтверждение выполнения критериев приёмки**. По прямому указанию пользователя тесты, сборка, A/B и Play smoke текущих доработок не выполнялись. Production Readiness остаётся **OPEN / NOT RELEASE APPROVED** до фактической проверки всех обязательных gate-ов. Детали и отсутствующие измерения: [ALIFE_PRODUCTION_READINESS.md](ALIFE_PRODUCTION_READINESS.md). Сценарий: [docs/SIMULATION_LOD_MIGRATION.md](SIMULATION_LOD_MIGRATION.md).

# Переход к Simulation LOD

## Зафиксированная структура

Четыре уровня: LOD 0 (Full), LOD 1 (Reduced), LOD 2 (Abstract/Logical), LOD 3 (Strategic/Aggregated). LOD 4 удаляется. События остаются механизмом пробуждения на любом уровне, а не самостоятельным LOD. Старое значение Event в YAML сохранений читается как Strategic; старое поле event игнорируется.

Глобальный NavigationGraph между сценами сохраняется. Порталы, региональные NavMesh, streaming и постоянные идентификаторы сцен не заменяются системой LOD.

Основной project.gproj, стартовая сцена main_menu.ges. Локации зарегистрированы в списке сцен:
- assets/scenes/locations/cordon.ges — Кордон (UID 7000101);
- assets/scenes/locations/garbage.ges — Свалка (UID 7000102);
- assets/scenes/locations/dark_valley.ges — Тёмная долина (UID 7000103).

Кордон ↔ Свалка ↔ Тёмная долина, четыре направленных портала. Старые NavMesh и UID сохранены. Геометрия перенесена из прежней тестовой сцены, не является законченной игровой картой. Конфигурации alife_*.yaml временно размещены рядом с project.gproj; отдельный примеровый проект удалён. Play в зарегистрированной локации выбирает её главным загруженным регионом, не запускает этот мир в посторонней сцене.

## Дальнейшие этапы (план, не статус реализации)

1. Выделить независимый Simulation LOD Core, единый постоянный ID сущности и профиль симуляции.
2. Разделить постоянное состояние и представления (физика, анимация, рендер), сохранить четыре уровня LOD.
3. Сделать многоканальные LOD и адаптивные бюджеты, гистерезис, приоритеты.
4. Интегрировать Behavior Graph с логическими и физическими режимами исполнения и единым состоянием.
5. Сохранить и выделить межсценовый NavigationGraph, региональные NavMesh, порталы, локальное избегание и очередь переходов в общую Navigation System.
6. Интегрировать Physics, Animation, Perception LOD; общие системы действий, здоровья, инвентаря.
7. Добавить пакетный CPU/GPU планировщик и независимый стриминг представлений.
8. Перенести глобальный граф и отладчик в Simulation LOD UI.
9. Миграция сохранений и конфигураций, функциональный паритет.
10. Удалить AlifeSession как владельца жизненного цикла только после проверок.

## Проверки

`cargo run --locked -p graphon_app --bin alife_scene_smoke`

`cargo run --locked -p graphon_app --bin alife_headless -- --fixture . --seed 42 --ticks 300 --roundtrip`

## Этап 1 — Simulation LOD Core

Независимый crate graphon_simulation содержит PersistentEntityId (ненулевой
64-битный ID), SimulationLod (Full, Reduced, Abstract, Strategic),
SimulationProfile, SimulationLodManager и сериализуемое состояние переходов.
Он зависит только от serde, не от graphon_alife, World, физики или рендера.
AgentId теперь является псевдонимом PersistentEntityId; остальные домены ID
(регионы, порталы, ассеты) остаются отдельными типами.

SimulationLodManager вычисляет решения без побочных эффектов и фиксирует
переход только после подтверждения вызывающей подсистемой. Старый LodController
делегирует ядру политику и хранение состояния; поля старого LodState и YAML
остаются совместимыми. Event по-прежнему читается как Strategic.

SimulationProfile задаёт ненулевые интервалы логических обновлений в микросекундах:
full_micros=100000, reduced_micros=200000, abstract_micros=1000000,
strategic_micros=10000000. AgentRecord хранит индивидуальный профиль;
старые записи без поля получают прежние значения. Профиль применяется при
первичном планировании, переходах LOD и логическом перемещении.
Это не частота кадров рендера или физики. Настройка профиля через общий
редактор и реестр всех типов объектов относится к последующим этапам.

Глобальная навигация, стриминг, сцены и механизм событий не перенесены
и не изменены на данном этапе. Полное разделение жизненного цикла
и представления относится к этапу 2.
Профиль можно задавать в alife_world.yaml для элемента agents:

    simulation_profile:
      abstract_micros: 300000
      strategic_micros: 700000

Неуказанные поля используют значения по умолчанию. Авторинг сцены без
явного профиля сохраняет старое поведение. CI alife-core проверяет оба crate.

## Этап 2 — постоянная сущность и представление

EntityLifecycle разделяет PersistentLife (Alive, Dead, Removed) и RepresentationPhase
(Absent, Attaching, Attached, Detaching). Переходы контролируются поколением,
откат не уничтожает постоянные данные. Старое поле life сериализуется без изменения.
AgentRegistry использует PersistentEntityRegistry<AgentRecord>; доменные индексы,
инвентарь, ревизии и ссылки остаются в адаптере A-Life.
OnlineBridge использует EntityRepresentationManager<RegionId>; проверка уникальности
временных handles и поколений выполняется в общем ядре. Физические объекты и
графические ресурсы остаются у WorldAgentBackend, глобальный граф не изменён.
Общий реестр и менеджер не требуют наличия NPC; тест использует запись транспорта.
Фактические адаптеры остальных типов объектов и отдельных подсистем добавляются
на последующих этапах.
## Этап 3 — независимые каналы и бюджеты

ChannelLodManager управляет Behavior, Navigation, Physics, Animation, Rendering,
Perception и Audio отдельно от материализации. Для каждого канала задаются
пороги дистанции, гистерезис, dwell_ticks, max_online (слоты Full/Reduced),
max_changes (на логический тик), burst и full_burst_at. Бюджет расширяется
пропорционально логической задолженности, затем сокращается до базового.
Критичность, индивидуальный priority, override_lod, видимость/слышимость и
расстояние определяют порядок; равные кандидаты упорядочены по постоянному ID.
При сокращении бюджета освобождение слотов предшествует повышению LOD.
Проверка фактической вместимости при подтверждении защищает от неудачных
понижений. Требование резидентности задаётся отдельно для каждого канала.

Настройка в alife_world.yaml: channel_lod: { behavior: {...}, navigation: {...} }.
Индивидуальные параметры агента: channel_preferences: { behavior: { priority: 10, override_lod: Full } }.
Отсутствие конфигурации сохраняет прежний одноканальный режим.
В тестовом мире включены два логических канала; Behavior меняет период
фонового задания без сброса срока, Navigation — период логического движения
без изменения топологии и порталов. Настройки и подтверждённые состояния
каналов сохраняются в LivingWorldCheckpoint. Остальные каналы формируют
запросы через ChannelPlan; их физическое применение не подтверждается.
Интеграция онлайн Behavior Graph — этап 4; физики, анимации и восприятия —
этап 6, отдельные runtime-адаптеры рендера и аудио требуют реализации.

## Этап 4 — единый контракт исполнения Behavior Graph

Behavior LOD применяется независимо от представления. Full/Reduced при
материализации используют World-host; Abstract/Strategic и нематериализованные
агенты используют логический исполнитель. Интервалы принятия решений учитывают
SimulationProfile. Сроки и курсор действия измеряются логическими тиками.

ActionTicket.work_id сохраняет идентичность действия при смене режима.
ActionToken.generation меняется при передаче или повторной привязке физического
исполнителя. Старые callbacks отвергаются. AgentRecord.intent хранит действие
и монотонный курсор; цель, задача, claim, deadline и эффекты GOAP не создаются
заново при переходе. Физически обязательные online_only действия при потере
доступа к физическому исполнителю прерываются, а не завершаются фиктивно.

Общий реестр узлов доступен в graphon_behavior::simulation_nodes.
PortableActionPlan компилирует .geb через штатный BehaviorGraph и выполняет
его с ограниченным логическим host без World. На данном этапе переносимое
подмножество — timed action, чтение состояния, команда продвижения действия,
OnStart, Sequence, Branch, While, For и безопасные операции с переменными графа
(scalar/vec3), арифметикой и логическими условиями. Произвольные узлы физики,
движения и внешних ресурсов не допускаются. Delay и Wait входят в переносимое
подмножество, как и возобновляемые fresh-вызовы RunGraph. Граф без переносимой конфигурации
использует прежний data-driven логический исполнитель. Физический граф может
сообщать курсор, успех или ошибку через токен. Узлы alife-execution-state,
alife-set-action-progress, alife-advance-action и on-alife-action-cancelled
добавлены в общий набор. Существующие порты сохранены.

В alife_cognition.yaml logical_graphs связывает archetype с относительным .geb.
Три демонстрационных NPC-префаба используют assets/behaviors/simulation_action.geb
и в физическом, и в логическом режиме. Сохранение содержит определения
логических графов и состояние действия; при восстановлении планы компилируются
и проверяются. Глобальный навигационный граф не изменён.

Persistent Execution Context: CognitionRuntime хранит отдельный BgRuntime по
постоянному AgentId, а не по ID физической сущности. Переменные и флаг OnStart
переносятся между логическим и физическим владельцем совпадающего графа в
границах тика. CognitionCheckpoint сохраняет контексты; старые сохранения без
этого поля загружаются с пустой таблицей. Контекст проверяется на совместимость
с графом, при смене определения графа сбрасывается, при удалении агента очищается.
Физическое представление не запускает этот граф, пока исполнителем владеет
логический режим. Состояние отложенных задач, произвольный стек вызовов,
непрозрачные локальные данные узлов пока не переносятся. Состояние переносимых
Delay/Wait и fresh-вызовов RunGraph сохраняется отдельно в BgContinuation.

Resumable Execution: для валидированного переносимого подмножества обе стороны
используют один пошаговый исполнитель. BgContinuation хранит LIFO-очередь
точных ID оставшихся exec-нод, отложенную команду продвижения действия и ID
invocation (work). BG_PORTABLE_SLICE=32 ограничивает работу за один проход;
OnStart/OnUpdate не активируются повторно, пока есть продолжение. Sequence
сохраняет порядок ветвей. При смене режима и загрузке checkpoint стек и
переменные восстанавливаются вместе; замена invocation отменяет старый стек,
но сохраняет уже записанные переменные. При физическом исполнении pending
будит граф независимо от интервала LOD. В логическом режиме Pending будит
планировщик на следующем тике и не считается ошибкой действия. Прямолинейный
граф валидируется по двум активациям с ограничением числа slices; граф с циклами
проверяется статически, без ограничения числа итераций на компиляции.
Для предотвращения повторного продвижения alife-advance-action должен быть
терминальной exec-нодой и исполняется один раз после опустошения стека с
актуальным токеном. Автономный persistent-режим RunGraph и узлы с непрозрачным
локальным состоянием остаются за пределами переносимого подмножества.

While / For: While проверяет условие после полного выполнения тела, включая
вложенные циклы. Нода For имеет exec-вход, scalar-входы start/end/step
(по умолчанию 0/10/1), exec-выходы body/completed и scalar-выход index
(порт 2, доступен во время тела). Конец исключающий; допускается отрицательный
шаг. Границы вычисляются один раз при входе в For. Целочисленные значения
должны быть точно представимы в F32 (диапазон -16777216..16777216), шаг не
может быть нулём. Пустой диапазон сразу выполняет completed. Активные For
хранятся в BgContinuation.for_frames (ID ноды, позиция в стеке, индекс, конец,
шаг); старые сохранения без поля загружаются с пустым стеком For. При yield
состояние итераций и локальные переменные сохраняются вместе. Вложенность
ограничена общим размером стека 256; лимит 32 относится к одному проходу,
а не к полному циклу. Лимит времени действия NPC (deadline) не изменён.
Бесконечный While уступает управление планировщику, а не блокирует кадр.
Тело цикла не может вызывать terminal alife-advance-action; статическая
проверка требует ровно одну команду в каждом завершающемся пути OnUpdate.
Неструктурированные обратные exec-рёбра и data-циклы не разрешены.
Обычные непереносимые графы используют прежний рекурсивный интерпретатор;
For в нём работает синхронно с общим предохранителем BG_STEP_LIMIT.

Break / Continue: новые ноды потока с одним exec-входом и без выходов.
Break отбрасывает оставшееся тело ближайшего активного While/For, снимает
его кадр и выполняет выход completed. Continue отбрасывает только остаток
тела, оставляя маркер перепроверки While или инкремента For. Вложенность
определяется позицией маркера в LIFO-стеке; внешние циклы и их индексы
не затрагиваются. BgContinuation.while_frames сохраняет маркеры While,
проверяемые при восстановлении вместе с for_frames. Компилятор проверяет
область действия по всем достижимым exec-путям: тело While/For вводит новую
область, completed наследует внешнюю; переход вне цикла отклоняется.
В обычных синхронных графах сигнал Break/Continue распространяется вверх
по рекурсивному walk и поглощается ближайшим циклом. Непереносимые графы
не получают кооперативного yield; переход из отложенной ветви Delay
не считается переходом из активного синхронного цикла.

Delay / Wait: в переносимом режиме обе ноды приостанавливают всю текущую
активацию вместе со стеком циклов и оставшимися ветвями Sequence. Delay
использует существующий параметр seconds, Wait — scalar-вход seconds
(по умолчанию 1). Длительность вычисляется один раз при входе; после
округления до микросекунд срок пробуждения равен текущему тику плюс
ceil(duration/tick_micros), минимум один тик. Отрицательные значения
приравниваются к нулю; нечисловые и переполнение отклоняются.
BgContinuation.wait хранит ID ноды, абсолютный тик пробуждения и длительность
тика. Физический и логический BgHost используют один WorldClock; время
рендера и wall clock для срока пробуждения не применяются. При загрузке
ожидание переносится без повторного вычисления длительности. Несовпадение
кванта времени отклоняется. При смене invocation старое ожидание отменяется.
Логический планировщик просыпается не позднее deadline действия, а до срока
задержки не выполняет граф повторно. Физический граф может опрашиваться
покадрово, но ожидающий граф не исполняет тело до срока. Непереносимые
Delay/Wait сохраняют прежнюю семантику отложенного exec-выхода. Общий
deadline действия NPC не продлевается автоматически. Полная унификация
Time/DeltaTime и момента старта логической активации остаётся отдельной задачей.

RunGraph: PortableActionPlan компилирует корневой граф и транзитивный набор
зависимостей (до 64 .geb, глубина до 8), проверяет сигнатуры и отсутствие
рекурсивных вызовов. World загружает зависимости при конфигурации, а
CognitionCheckpoint.logical_dependencies сохраняет их вместе с корневым
графом. Оба хоста используют один проверенный набор планов. Fresh-вызов
создаёт независимые слоты переменных подграфа, копирует аргументы один раз
при входе, затем сохраняет BgCallFrame (ID вызывающей ноды, путь, снимок
рантайма подграфа) в BgContinuation.call. Вложенные вызовы, циклы, ожидания
и выходы подграфов сохраняются рекурсивно. Все кадры делят один бюджет
BG_PORTABLE_SLICE; ожидающий вложенный вызов передаёт срок пробуждения
корневому планировщику. По завершении выходы сохраняются в call_outputs
до конца текущей активации, включая последующие ожидания вызывающего графа.
Поддерживаются сигнатурные порты и legacy-слоты f32/bool/vec3; физические
Entity-значения не переносятся. Компилятор GetVar/SetVar учитывает неявные
слоты сигнатуры. Подграфы не могут отправлять alife-advance-action:
команда завершения остаётся ответственностью корневого графа. Некорректное
вложенное исполнение завершает переносимую активацию ошибкой; порт failure
RunGraph, автономный restart=persistent, рекурсия и отдельная трассировка/
брейкпоинты внутри подграфов не входят в этот этап. Обычные непереносимые
RunGraph используют старую семантику. Горячая замена зависимостей в Play
не подтверждена.

Проверка изменения: cargo check --locked -p graphon_behavior -p graphon_alife
-p graphon_app --all-targets — успешно. Добавлены регрессии на независимость
контекстов, сериализацию и переход между режимами. Профильные тесты
Persistent Execution Context и Resumable Execution (4 теста graphon_behavior,
1 тест graphon_alife) успешно выполнены через Desktop Commander. Интеграционный
тест сохраняет и восстанавливает частично исполненный граф, затем проверяет
завершение без повторных инкрементов.

Проверки: cargo check --locked -p graphon_app --all-targets; cargo test --locked
-p graphon_simulation -p graphon_alife -p graphon_behavior. Регрессии проверяют
переносимый .geb, отказ физических узлов, переход offline/online/offline,
сохранение и завершение действия после восстановления. Полноценный игровой
Play/GPU smoke и универсальный перенос произвольных локальных переменных
Behavior Graph на этом этапе не подтверждены.

Final Resumable Execution verification:
- cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 232 passed, 0 failed, 2 ignored.
- cargo check --locked -p graphon_app --all-targets: exit 0.
- git diff --check: exit 0.
Play/GPU smoke and full graph interpreter migration are not verified.

While / For verification:
- cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 237 passed, 0 failed, 2 ignored.
- cargo check --locked -p graphon_app --all-targets: exit 0.
- Tests cover 10000 While iterations, nested For with descending ranges,
  zero iterations, invalid step, saved frame validation, and an in-flight
  For checkpoint followed by offline/online/offline handoffs.
- Play/GPU smoke not run.

Break / Continue verification:
- cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 241 passed, 0 failed, 2 ignored.
- cargo check --locked -p graphon_app --all-targets: exit 0.
- Tests cover nearest enclosing loop, skipped sibling branches, checkpoint
  round-trip, invalid scope and marker validation, and synchronous parity.
- Play/GPU smoke not run.

Delay / Wait verification:
- cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 245 passed, 0 failed, 2 ignored.
- cargo check --locked -p graphon_app --all-targets: exit 0.
- Tests cover fixed and dynamic waits within For, zero-duration yield,
  exact deadline after checkpoint and host changes, clock mismatch,
  replaced invocation, and real LivingWorld offline/online/offline handoffs.
- Play/GPU smoke not run.

RunGraph verification:
- cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 248 passed, 0 failed, 2 ignored.
- cargo check --locked -p graphon_app --all-targets: exit 0.
- Tests cover nested fresh calls, independent input slots, shared instruction
  budget, nested wait and saved outputs, missing/recursive dependency rejection,
  and LivingWorld checkpoint with offline/online/offline handoffs.
- Play/GPU smoke not run.

## Этап 5 — общая Navigation System

Создан независимый crate graphon_navigation. В него перенесены существующие
NavigationGraph, OfflineTravel, NavMesh (.genav), Recast bake, A*/funnel,
off-mesh links, вычисление региональных связей и локальные detour-запросы.
Идентификаторы RegionId, PortalId, AssetUid и SimulationTick общие с
graphon_simulation; сериализация не меняется. Старые импорты graphon_alife
и graphon_app::nav являются совместимыми фасадами.

LivingWorld использует NavigationSystem: граф, постоянные маршруты,
TransitScheduler (один deadline на сущность), порядок ожидания и
PortalAdmission. При отклонении изменения позиции/региона или запрете
квеста резервация допуска откатывается. В очереди сначала обслуживается
ожидающий дольше, затем используется стабильный постоянный ID.
Формат существующего checkpoint, UID сцен, топология и порталы сохранены.
Navigation LOD управляет также интервалом перепланирования онлайн NavMesh;
перемещение и проверка коллизий остаются покадровыми. Граф, совпадающий с
валидированным переносимым логическим графом, больше не блокирует
встроенный контроллер перемещения только фактом своего наличия.
Непереносимые графы сохраняют прежний контракт владения locomotion.

Проверки: cargo test --locked -p graphon_navigation -p graphon_simulation
-p graphon_alife -p graphon_behavior — 305 passed, 0 failed, 2 ignored.
cargo check --locked -p graphon_navigation -p graphon_alife -p graphon_app
--all-targets — успешно. Play/GPU smoke и производительность на большой
толпе не проверялись. Фактическое создание физических представлений
остаётся в адаптере World; общий crate не зависит от World или A-Life.

## Этап 6 — Physics, Animation, Perception LOD

Physics LOD подключён к Jolt: velocity_iteration_cap (Full=0/default 10,
Reduced=8, Abstract=6, Strategic=4). Сокращаются итерации только для
контактов dynamic/static без CCD и без joints в острове. Для остальных
взаимодействий остаётся полный solver; интегрирование, position solver и
коллизии не отключаются. Оба пути solver используют одинаковый предел.
Replay opcode 27 и state hash учитывают ненулевой cap; старые значения
по умолчанию сохраняют прежний hash.
Animation LOD применяет существующий кэш поз Full/Half/Quarter; NLA, IK,
процедурные модификаторы и другие обязательные full-rate пути не урезаются.
Playback и события не замедляются. Perception LOD ограничивает широкий
поиск find-target (0/0.2/1/2 секунды), но проверяет актуальность цели и LOS
между поисками. После загрузки сканирование выполняется заново.
В alife_world.yaml активированы три канала с require_resident.
Общие ActionBridge, ActionTicket, ClaimKey, AgentIntent, InventoryItem,
HealthState и валидация вынесены в graphon_simulation; authoritative
изменения здоровья и инвентаря остаются в доменном реестре.
Совместимые импорты и форматы прежних сохранений сохранены.

Проверки: 479 passed, 0 failed, 17 ignored в шести core/physics crates;
solver_quality_replay_roundtrip пройден. cargo check --locked
-p graphon_app --all-targets — успешно, включая компиляцию теста find-target.
Local Commander пометил завершившуюся команду тестов TIMEOUT, но полный
журнал содержит все результаты и TEST_EXIT=0. Тест graphon_app
не выполнялся (только check), полноценный Play/GPU и замеры качества и
производительности не проводились. Независимые каналы Rendering и Audio
пока не подключены. Физические LOD применяются к текущим представлениям
зарегистрированных сущностей; не универсально ко всем объектам сцены.

## Этап 7 — пакетное планирование и стриминг представлений

Scheduler, ScheduledJob и ResidencyRegistry находятся в graphon_simulation;
совместимые импорты graphon_alife сохранены. Выбор задач использует
переиспользуемую SelectionScratch (heap), сохраняет исходное ранжирование
priority+age/due/ID, не меняет очередь при оценке. Scratch существующего
BatchExecutor сохраняется между кадрами, новый пул CPU не создаётся.
Тест на 100000 задач сравнивает результат с полной эталонной сортировкой.

StreamingBudget в конфигурации мира и сохранении (serde default для старых
файлов): max_in_flight=8, max_loads_per_frame=2, max_attaches_per_frame=2,
max_unloads_per_frame=1. Планирование отменяет устаревшие загрузки, затем
выгружает дальние незакреплённые регионы и запрашивает приоритетные/ближние.
Готовые IO-пакеты присоединяются ограниченной порцией на owner thread.
Постоянные записи не удаляются с выгрузкой представления; навигация сохранена.

graphon_simulation_gpu: отдельный bounded GPU-путь с переиспользуемыми
буферами и неблокирующим readback. RenderThread получает отдельный пакет
позиций; compute-классификация возвращает 4 счётчика дистанций. Диагностика
активна при записи журнала, не чаще раза в секунду, GPU при 1024..1000000
элементов, CPU для малых пакетов или отказа очереди/устройства. Снимок
помечен логическим тактом и источником; не является фактически назначенным
LOD, не влияет на AI, сохранения и детерминированность. GPU используется
для диагностического workload, а не для произвольных Behavior Graph/AI.

Проверки: 118 обычных тестов в graphon_simulation, graphon_alife,
graphon_navigation и graphon_simulation_gpu, 0 failed, 2 ignored; отдельно
GPU smoke прошёл на NVIDIA GeForce RTX 4070 Ti Vulkan (1024, 4096, 65539,
100000 позиций, совпадение CPU). После добавления бюджета присоединений
cargo check --locked -p graphon_app --all-targets и 15 core tests прошли.
Полный Play/GPU интеграционный тест стриминга и замер выигрыша FPS не
выполнялись. GPU-планирование авторитетных вычислений не реализовано.

## Этап 8 — Simulation LOD UI

Панели simulation_lod_panel и simulation_global_graph заменили A-Life UI
в редакторе и ribbon; прежние клавиатурные сочетания и ID окон сохранены.
Глобальный граф регионов, направления порталов, маршруты и резидентность
не изменены. Общий SimulationTrace в graphon_simulation хранит ограниченную
трассировку, выбор persistent ID, фильтр и квантили, сохраняя прежний формат
DebuggerCheckpoint. A-Life добавляет только доменные снимки.
Панели показывают фактические подтверждённые уровни семи каналов, бюджеты,
запрошенные переходы и причины, CPU очередь, времена, IO и attach очередь.
Дистанционная GPU/CPU выборка отдельно от подтверждённого LOD. Rendering
и Audio помечены как не подключённые адаптеры. Сводка обновляется 4 Гц.
Выбранный по ID агент доступен за пределами первых 128 записей.
Проверки: cargo check --locked -p graphon_app --all-targets успешно;
119 core/navigation/domain tests passed, 1 ignored, 0 failed. UI-тесты
приложения скомпилированы, но не исполнялись; визуальная проверка не проведена.

## Этап 9 — миграция форматов (первая часть)

SimulationConfig и SimulationSettings перенесены в graphon_simulation.
project.gproj записывает simulation и max_active_entities, принимает старые
alife и max_active_agents через serde alias. Одновременное задание обоих
ключей отвергается. Конфигурационные файлы simulation_*.yaml имеют приоритет;
при отсутствии читается соответствующий alife_*.yaml. Сцены, UID и порталы
сохранены. .gesave version=2, состояние simulation schema=3; старые версии
и ключ alife читаются, будущие версии отвергаются. При повторной записи
прочитанный старый файл получает новый номер формата.
Headless fixture читает новые и старые имена, профиль и предпочтения,
конфигурацию каналов, явные локальные bake, capacity и маршруты.
cargo check --locked -p graphon_app --all-targets прошёл. Тесты миграции
скомпилированы, но не выполнены; функциональный паритет Play и headless
roundtrip ещё требует проверки. Этап 10 не начат.

## Portable Simulation Clock — Time / DeltaTime

Portable execution slices (including nested fresh RunGraph calls) use
WorldClock.tick * tick_micros for Time and the fixed tick quantum for
DeltaTime. Ordinary nonportable graphs keep render-frame time. The logical
API without a clock rejects graphs reading Time/DeltaTime; compile smoke
tests use a synthetic fixed clock. Time is simulation time, not the
elapsed duration of a budget slice or of a suspended wait.
Verification: 19 portable_action tests passed, including a handoff to a
host with intentionally inconsistent render time and dt.
Activation cadence and budget admission are separate from clock reads.

## Portable Instruction Budget — simulation tick admission

The root portable runtime admits at most one slice of 32 exec steps per
WorldClock tick, including all nested calls. portable_slice_tick is
serialized and handed off with runtime state. Repeated render frames,
checkpoint restore and LOD handoff cannot grant a second slice in the
same tick. Polling a valid sleeping continuation does not consume a slice.
Backward clock input is rejected by advance_at. Legacy clockless test
execution retains the previous per-call budget.
Verification: 20 portable_action tests passed, including repeated calls
before/after handoff and a completed activation at the same tick.
This is a per-agent exec-step cap, not a global CPU-time or data-eval budget.

## Portable RunGraph — failure branches

An explicitly connected failure output of RunGraph handles a failed child,
including a nested failure. The success path is not executed and cached
outputs for the failed call are removed. A failure without a handler
invalidates the enclosing activation. Static terminal command analysis
covers both connected paths; children still cannot commit the action.
Verification: 21 portable_action tests passed. Autonomous persistent
RunGraph and subgraph debugger support remain separate.

## Portable Simulation Clock — timed activation admission

Both physical and logical owners use portable_ready_at: a new timed
activation is eligible at progress_tick + remaining action cost, an active
matching invocation at its wake tick, and a second slice in the same tick
is prohibited. No ticket, invalid claim, expired deadline, or online-only
action cannot start a portable timed graph. Stale continuations do not
override admission. The render scheduler bypasses frame/LOD intervals for
these validated timed graphs; the simulation clock is the admission source.
Online elapsed timed progress is accrued during handoff, preserving the
remaining duration rather than restarting it. Nonportable actions retain
their existing scheduling behavior. Physical frame execution can still
observe a later tick when the simulation advances multiple ticks per frame.
Verification: 256 tests passed, 0 failed, 2 ignored across graphon_behavior,
graphon_alife and graphon_simulation; graphon_app all-targets check passed.

### LOD-aware operation resolver: transactional self transforms

- Portable GetPosition, Translate and SetPosition use canonical persistent self position; arbitrary entity targets and collision-dependent operations are not admitted. Translate/SetPosition stage a finite pose in the continuation, GetPosition reads staged writes, and nested calls inherit the staged pose with rollback on failed calls.
- The terminal timed action atomically clears the intent and applies the staged pose through the registry. A changed base position, active route or invalid action token rejects the write. Checkpoint and LOD handoff retain the staged pose. Physical execution validates the live root against the canonical base plus root height and updates the representation after successful registry commit.
- These are direct same-region transforms, not collision-aware character movement, pathfinding, impulses, raycasts or cross-region travel. Unsupported operations remain rejected; no approximate physics success is reported.
- Verification: cargo test --locked -p graphon_behavior -p graphon_alife -p graphon_simulation: 259 passed, 0 failed, 2 ignored. Tests cover staged reads, checkpoint recovery, handoff and rejection after intervening physical motion. cargo check --locked -p graphon_app --all-targets: passed (116 existing warnings). Live editor Play validation remains outstanding.

## Stage 11 — restore project fixture and regression checks

The deletion in 4b99a685 removed all five canonical simulation YAML files and
both CI workflows. The three location scenes contain only their own authored
Region components; their authored assets are empty. They do not replace the
project-level four portals, eight persistent NPCs, cognition policies, faction/
economy rules, quest constraints, or names. Without the world definition Play
falls back to an empty authored region; the headless fixture requires the
world/cognition/strategy/quest files and fails if they are missing.

Restore the authored data in the current canonical simulation_*.yaml format
used by SimulationConfigFile, not the legacy alife_*.yaml names. Existing
scene/prefab/Behavior Graph UIDs, NavMeshes, and portal IDs are unchanged.
Simulation settings remain in project.gproj. Authored IDs are data, not new
runtime constants. No scene geometry or asset metadata is changed.

The two proposed replacement CI workflows were removed at the project owner's request. No replacement workflows are installed.
Acceptance requires successful fresh builds and actual scene/headless runs;
restoring the files alone does not establish runtime parity.

Verification: fresh Debug cargo run --locked builds succeeded for both smoke
binaries. ALIFE_SCENE_SMOKE PASS: three regions, four portals, eight initial
agents, region streaming/unloading, named goals, save/load at tick 168 and
valid residency. Headless seed 42, 300 ticks, eight initial agents:
fingerprint 74904a79b53cc449, P50/P95/P99 wall 8/27/47 us, no deferred jobs.
The headless roundtrip is still in-memory; YAML parity and direct editor
startup of every region remain separate checks. Named actions were zero in
the final smoke snapshot; sustained action execution is not proven.
Logs: logs/builds/simulation_lod_stage11_scene.log and
logs/builds/simulation_lod_stage11_headless.log.

## Stage 12 — serialized save conformance

SaveFile::from_yaml now upgrades the outer simulation schema to 3 after
rejecting unsupported versions. Headless --roundtrip encodes and decodes
the checkpoint with serde_yaml_ng at the midpoint and compares the entire
checkpoint debug representation against an independent uninterrupted run.
The hash is a diagnostic only, not the equality criterion. The core replay
test also uses a serialized checkpoint. Scene smoke checks a populated
legacy version 1 / alife / schema 2 document, canonical rewrite equality,
and rejection of a malformed entity binding without changing the live save.

Verification: 259 passed, 0 failed, 2 ignored across graphon_alife,
graphon_simulation and graphon_behavior (including doc test).
Headless fixture seed 42, 300 ticks: YAML at tick 150 (38484 bytes),
ALIFE_YAML_PARITY PASS, fingerprint 74904a79b53cc449, P50/P95/P99
8/24/46 us, zero deferred jobs. Scene smoke: SIMULATION_LEGACY_SAVE PASS,
SIMULATION_REJECTED_SAVE_ATOMIC PASS, ALIFE_SCENE_SMOKE PASS.
Logs: logs/builds/simulation_lod_stage12_{core,headless,scene}.log.
This proves the tested checkpoint and malformed binding case, not every
possible invalid runtime section or in-flight asynchronous transition.
Full GPU/editor Play parity and general asynchronous save remain open.

## Stage 13a — mixed entity registry contract (core only)

Extend the existing PersistentEntityRegistry with SimulationEntityRecord<P>
and six authored entity kinds (NPC, vehicle, physical, interactive, dynamic,
procedural). One registry instance allocates stable IDs across all those
kinds. The payload is separate from the runtime representation handles.
Explicit activate/deactivate confirmation uses the existing EntityLifecycle
and its monotonic generations. Suspend/resume require detached live state;
destroy requires detachment and leaves a tombstone. Restore preserves the
payload and suspension, normalizes transient representation state to absent,
and invalidates pending tokens. Owner-thread payload updates reject stale
generations and suspended/dead records. The existing AgentRecord remains
unchanged: migration of the actual NPC registry into mixed world ownership
and scene registration of non-NPC objects are still required.

Verification: graphon_simulation 22 unit tests + 1 compile-fail doc test
passed, zero failed/ignored. Mixed-kind lifecycle, YAML payload and
suspension restoration, invalidated transition tokens, stale payload writes,
and existing representation-manager ownership are covered in core tests.
Log: logs/builds/simulation_lod_stage13_registry.log.
No actual mixed-scene integration or performance claim; stage 13 is open.

## Stage 13b — shared registry and region-owned scene objects (in progress)

AgentRegistry now adapts a single PersistentEntityRegistry<StoredEntity>
containing NPC and generic object records. NPC-only counters, links and
scheduler interfaces still operate on AgentRecord. Object lookup uses a
derived stable scene-node UID index; the persistent ID is allocated
independently of that UID. Registry checkpoint version 1 stays readable and
is still emitted for NPC-only records; version 2 additionally stores objects.
Duplicate persistent IDs and live node owners are rejected during restore.

World::simulation_register_entity opts a real loaded object/group into
simulation with an explicit kind and profile. NPC-owned nodes are rejected.
Normal gameplay removal retires the record only when its attached scene node
actually existed. Regional streaming preflights generic transitions and
confirms them after backend attach/detach succeeds. Saves capture the live
node transform or validate dormant ownership; staged restore checks generic
records against the scene/region and NPC binding ownership. Smoke coverage
adds real spawned dynamic and physical cubes, duplicate registration,
loaded/dormant YAML saves, region reloading, stale deletion and tombstones.

Verification so far: preliminary graphon_alife and graphon_simulation
regression run 66 passed, 0 failed, 1 ignored
(logs/builds/simulation_lod_stage13b_core.log). Final core regression: 67 passed, 0 failed, 1 ignored, including mixed registry checkpoint test. Initial scene run failed on stale removal of a dormant object (compiled before guard correction). Fresh Debug scene smoke: SIMULATION_MIXED_REGISTRY PASS and ALIFE_SCENE_SMOKE PASS, including loaded and dormant saves, reload with unchanged persistent IDs, stale removal rejection and tombstones. Logs: simulation_lod_stage13b_core_final.log and simulation_lod_stage13b_scene_retry.log. Do not mark Stage 13 complete. Registration is
explicit and currently limited to scene objects/groups in a Simulation
LOD session. Actual vehicle/interactive/procedural authoring integration,
independent subsystem lifecycle, generic scheduling, per-channel
representations, cross-region movement outside streaming and performance
at large mixed populations remain open.

## Stage 13c — authored mixed entities

SceneAlifeAuthoring now optionally declares simulation_entities (node_uid,
kind, profile). Old documents without the field still deserialize and the
default empty list is omitted. NPC remains a separate authored Agent
component, but all runtime records use the shared PersistentEntityRegistry.
The primary scene and first regional stream load resolve actual mesh/group
node UIDs, validate duplicates, NPC ownership, finite transforms and the
shared allocator capacity, then commit a batch of attached records. A
failed preflight cannot partially allocate records. A dormant reload only
reattaches existing records and never re-registers authored objects.
The cordon and dark_valley fixtures opt in existing physical objects
without changing geometry or scene/nav asset IDs.

The authored ID is a scene-node UID; the separately allocated persistent
simulation ID is stable across save/load and regional streaming, not
promised to be identical across independent new games with different
region visit order. This does not yet implement per-kind runtime policies,
vehicle assembly portal handoff, generic scheduling, or authoring UI.
Verification: 68 passed, 0 failed, 1 ignored in core tests. Expanded scene smoke: SIMULATION_AUTHORED_REGISTRY PASS, SIMULATION_MIXED_REGISTRY PASS, ALIFE_SCENE_SMOKE PASS. Logs: simulation_lod_stage13c_core.log and simulation_lod_stage13c_scene.log.

## Stage 13d - portal relocation of mixed assemblies

The existing player portal transition closes over descendants, physics
joints and prefab members. It now also prepares persistent relocations for
registered objects in that same assembly. Registry preflight checks unique
IDs, source region, node ownership, finite transforms, attached lifecycle
and expected generations for every record before physical relocation.
On successful host relocation, the synchronous owner thread commits the
residency transfer and the prevalidated batch. The records retain their
persistent IDs and attached state; the generation increments to reject
work from the old region. NPC portal ownership is still managed by the
agent bridge. No new portal mechanism or name/tag-based classification.

Core coverage includes stale generation, duplicate IDs, invalid transforms,
atomic failure, successful multi-record transfer and YAML roundtrip.
Scene smoke uses the existing portal and an explicitly registered vehicle
probe with a registered child cargo node, then checks the world pose,
ownership and save/load. These are scene mesh probes, not a fully simulated
vehicle controller or jointed vehicle production acceptance.
Verification: 69 passed, 0 failed, 1 ignored. SIMULATION_PORTAL_REGISTRY PASS and ALIFE_SCENE_SMOKE PASS. Implementation was included in existing master commit 249648c3. Logs: simulation_lod_stage13d_core.log and simulation_lod_stage13d_scene.log.

## Stage 14a - independent subsystem lifecycle core

SubsystemRepresentations owns a separate EntityRepresentationManager per
SimulationChannel and queues Attach/Detach independently for each entity
and channel. Stable priority ordering retires resources first; queue
capacity, in-flight capacity, and dispatch budget bound work. Tokens carry
the persistent owner generation and a monotonically increasing request
sequence. Only a dispatched request can complete. Queued cancellation,
stale acknowledgement, handle collisions, and failed detach preserve
existing independent channel bindings. Hosts own resource rollback and
must explicitly acknowledge successful operations. The manager stores no
persistent gameplay payload and is not serialized.

Verification: graphon_simulation 24 unit tests plus 1 compile-fail doc
test passed, 0 failed, 0 ignored; CORE_EXIT=0. New tests cover all seven
channels, independent handle namespaces, bounded dispatch, cancellation,
stale generation and failed operations. Log: simulation_lod_stage14a_core.log.

This is the lifecycle core only. World and actual subsystem adapters do
not yet consume the new queue; physical resource removal/creation, state
preservation across streaming and save/restore, cross-channel dependencies,
and full acceptance remain open. No performance claim.

## Stage 14b - independent rigid-body channel adapter

World::simulation_request_physics queues explicit requests for registered
Physical/Dynamic mesh records. Owner-thread alife_frame dispatches within
the configured max_changes budget. Existing bodies are adopted into the
Physics handle namespace before detachment. Detach actually removes the
ReplayWorld body; the mesh node, enabled flag and persistent lifecycle
remain intact. Resume uses the existing body construction path and
restores runtime mass, COM, inertia scale, surface, velocity iteration
cap, and linear/angular velocities. Failed recreation removes the new
body and keeps the suspended record. Pending forces are rejected.
Subsystem bookkeeping is invalidated on region unload, portal transfer
or actual destruction. Queued work blocks save and region transfer.

The optional suspended_physics save field stores the authored physics
configuration and the captured runtime values. While detached, the scene
node has no physics payload; save/load and dormant region snapshots
therefore do not implicitly recreate its body. Restore preflights record
ownership and absence of conflicting live body data. Old saves omit the
new field. Suspended assemblies must resume before portal relocation.

Scope: explicit requests for isolated dynamic box colliders only. No
ragdolls, prefab membership, authored joints, parent/child hierarchy,
vehicle controller, sensors or arbitrary collider shapes. Reattachment
wakes the reconstructed body; contact warm starts and accumulated solver
state are not preserved. No automatic Physics LOD policy consumer yet,
and no claim of independent animation/render/audio/behavior/nav/perception
resource integration. Core queue capacity defaults to 1024 pending and
64 in-flight, with configured frame dispatch budget. No performance claim.

Core verification: 84 passed, 0 failed, 0 ignored (graphon_simulation and
graphon_physics, including doc test), CORE_EXIT=0. Expanded real-scene
smoke: SIMULATION_INDEPENDENT_PHYSICS PASS, SIMULATION_MIXED_REGISTRY PASS, SIMULATION_PORTAL_REGISTRY PASS and ALIFE_SCENE_SMOKE PASS. Logs: simulation_lod_stage14b_core.log and
simulation_lod_stage14b_scene.log.

## Stage 14c - independent standalone Animation channel

Explicit requests share the same bounded subsystem dispatcher as Physics.
For a stable single visual clip with no transitions, rig dependencies,
events, curves, root motion, sync group, morph channels, NLA or machine,
the adapter samples a full pose, saves its phase and skinning palette,
and removes the active Animator from World::animators. Extract uses the
frozen palette without evaluating a controller. Resume validates the mesh,
joint names and clip, recreates the base controller at the saved phase,
and acknowledges the channel only after actual creation.
The optional suspended_animation map is saved by persistent ID and
validated on staged restore. A temporarily recreated animator on scene
or dormant region load is removed before normal gameplay resumes.
Region transfers and destruction retire the channel bookkeeping.
Scene authoring uses the frozen clip description while a session is active.

Scope: explicit standalone visual clips, not production Animation LOD
policy, NPC animation machine, event-driven behavior, full pose history,
or arbitrary custom rig state. Sampling a full pose at detach can differ
from a previous reduced-rate cached pose. Frozen matrices still occupy
renderer palette storage. No GPU performance or memory claim.
Added a real fox skin smoke scenario covering controller removal,
unchanged render palette, region streaming, YAML round-trip and resume.
Verification: 84 animation tests passed, 0 failed, 1 ignored. Initial smoke rejected the default root-motion toggle despite a non-root-motion clip; fixed eligibility to reject actual root-motion clips, with a regression test. Retry: SIMULATION_INDEPENDENT_ANIMATION PASS and ALIFE_SCENE_SMOKE PASS. Logs: simulation_lod_stage14c_anim_retry.log and simulation_lod_stage14c_scene_retry.log.

## Stage 14d - independent render submission

Explicit rendering requests share the existing subsystem queue and owner
generation validation. Registered mesh nodes have a separate suspended
rendering map keyed by persistent ID. The render extract consumes this
state before building skin palettes, graph material requests, instance
snapshots and scatter work. Scene enabled, physics, animator, material,
shadow and mesh LOD authoring remain unchanged. Resume invalidates the
node's transform history to avoid reusing a stale render transform.
Region unload, relocation and destruction handle channel bookkeeping;
save preflight validates node ownership and dormant scene identity.
Old saves omit the optional map.

Initial scope: ordinary registered mesh nodes, no navigation-only,
scatter/grass or deformable-pose-dependent objects. This removes
per-instance render submission, not shared GPU mesh/material assets.
No automatic LOD policy, GPU allocation eviction, billboard or actual
GPU pass/RT verification; stage 15 remains open.
The expanded scene smoke checks actual snapshot exclusion with a live
physics body, rejected inconsistent save, dormant save/reload and
reattachment independently of suspended Physics. Verified: 25 core tests passed, zero failures; SIMULATION_INDEPENDENT_RENDERING PASS and ALIFE_SCENE_SMOKE PASS.
Logs: simulation_lod_stage14d_core.log and simulation_lod_stage14d_scene.log.

## Stage 14e-a - checked Audio backend resource lifecycle

AudioSystem now exposes checked attach_loop_emitter, detach_emitter and
emitter_playing operations. The existing sync_emitters shares checked
creation and deletion; allocation/start errors do not publish a source,
and failed deletion retains the source record. A looping source has its
gain, pitch, position, loop and distance parameters applied before play.
The ordinary audio frame applies listener and EFX configuration.

Verification: 36 audio tests passed, zero failures, one ignored by default.
The explicitly run emitter_smoke passed (ALSOFT_DRIVERS=null was requested but the actual backend reported Generic Software / STUDIO M PRO),
including creation, duplicate rejection, deletion, missing-buffer
failure, re-creation and actual AL_PLAYING state. Logs:
simulation_lod_stage14e_audio.log and simulation_lod_stage14e_openal.log.
Backend verification does not establish audible output or null-driver use.
Simulation World integration and playback-phase virtualization remain
separate work.

## Stage 14e-b - independent Audio representation

Explicit Audio requests use the same bounded subsystem lifecycle. Host
dispatch filters by channel: the World phase consumes non-audio requests,
then the App audio boundary consumes only the unused frame budget. Each
Audio transition completes synchronously against AudioSystem. A successful
source retirement masks the voice during source selection while AudioFrame
continues driving its logical clock. A
successful source allocation/play acknowledges attachment. Failures leave
the prior logical state; unavailable audio is not reported as success.
The optional suspended_audio map associates persistent owners with stable
emitter node IDs and is validated during save, restore and region streaming.
Destruction and portal transfer retire ownership bookkeeping.

Initial scope: one uniquely named, directly parented, authored looping
emitter, no Behavior-owned loops, arbitrary descendants, one-shots or
portable playback across region eviction. Reattachment of a resident loop
uses the logical PCM cursor.
Backend buffer assets remain shared. Host phases share budget but CPU
phase has priority over Audio; no fairness guarantee yet. No audible
output, source-budget performance or full Audio LOD claim.

Verification: 26 simulation core tests passed, zero failures.
alife_scene_smoke --audio-lod passed, including SIMULATION_INDEPENDENT_AUDIO,
SIMULATION_INDEPENDENT_RENDERING, SIMULATION_INDEPENDENT_ANIMATION,
SIMULATION_INDEPENDENT_PHYSICS and ALIFE_SCENE_SMOKE. The silent audio
probe verifies actual AL_PLAYING, source retirement, queued host phase,
retention across YAML and region reload, rejected invalid save and resume.
Logs: simulation_lod_stage14e_dispatch.log and simulation_lod_stage14e_scene.log.

## Stage 14f-a - strict Behavior suspension checkpoint

BgSuspensionCheckpoint captures a root runtime at a drained owner-thread
boundary. Explicitly tagged root variables preserve full-width entity
IDs without changing the legacy authored BgValue representation. A real
YAML roundtrip rejects lossy nested continuation values. Capture rejects
async work, debugger stops, synchronous loop/call execution, invalid
continuations and missing local save hooks; runtime_for_graph checks
variable layout, finite values and local/pending node ownership.
This is strict capture/preflight only, not a World Behavior adapter or
a proof of successful restore_local hooks. Nested entity-valued
continuations that lose types in legacy YAML are rejected, not silently
dropped. Existing ordinary save format unchanged.

Verification: graphon_behavior full test suite exited 0; new typed
entity roundtrip and rejection tests passed. Log:
simulation_lod_stage14f_checkpoint.log.

## Stage 14f-b - independent standalone Behavior representation

Explicit Behavior requests for a registered standalone mesh detach its
single drained Frame graph from World::play_bg. The typed suspension
checkpoint preserves variables, OnStart admission, tick accumulation and
Delay deadlines. Resume recreates the plan/runtime and shifts pending
deadlines by the suspension duration (no catch-up). The exact serialized
graph definition and assignment must match; a changed graph is rejected.
Save preflight rejects duplicate live/suspended runtime ownership.
Regional loading and saved Play restore strip the newly initialized
controller before normal ticking. Region transfer and destruction retire
channel bookkeeping. Direct attach_behavior rejects a pending/suspended
owner.

Scope: one ordinary non-resumable Frame graph, no active local node
states, async tasks, queued events, navigation work, Behavior-owned loops
or group slot claims. No event replay during suspension, no graph variable
API while detached, no scheduler-order or debugger/profiler continuity
guarantee. Portable NPC logical/physical handoff and general local-state
restore remain separate; this is not full Behavior LOD policy.

Verification: alife_scene_smoke --audio-lod exited 0, with
SIMULATION_INDEPENDENT_BEHAVIOR PASS and ALIFE_SCENE_SMOKE PASS.
Real rotate/demo graphs preserve typed variable and remaining Delay,
avoid repeated OnStart, stop transform updates while detached, reject
invalid graph UID, round-trip loaded/dormant YAML and resume movement.
Log: simulation_lod_stage14f_scene.log.

## Stage 14g - independent local Navigation query representation

Registered mesh owners can detach admission of both local asynchronous
path-request APIs. The adapter retires queued requests and ready results
at a drained host boundary; it rejects a still-running A* job rather
than admitting a stale result under a reused TaskKey. While detached,
request APIs return Pending without scheduling work (not Ready(None),
which would incorrectly report an unreachable destination). Resume
admits new queries. Completion checks owner admission and exact key.
Request availability now uses the requester's regional NavMesh.
The optional suspended_navigation map validates persistent ownership
during save, restore, region load/unload, transfer and destruction.

Scope: local path query admission, not global transit, NavMesh eviction,
cancellation of running workers, or stopping movement along paths that
a Behavior node already consumed. Unowned synchronous queries remain
available. Retired queries must be requested again after resume.

Verification: 57 graphon_navigation tests passed, zero failures.
alife_scene_smoke --audio-lod exited 0; real regional synchronous A*
requests, pending/ready retirement, both API gates, rejection of wrong
saved owner, loaded/dormant YAML roundtrip, independent physics and
fresh path after resume verified. SIMULATION_INDEPENDENT_NAVIGATION PASS,
ALIFE_SCENE_SMOKE PASS. Logs: simulation_lod_stage14g_core.log and
simulation_lod_stage14g_scene.log.

## Stage 14h - independent local Perception sensor representation

Registered mesh owners with a FindTarget sensor can detach its local
perception representation independently of Behavior and Rendering.
Detach removes the sensor local state and cached payload; execution
does not scan tags or cast visibility rays while detached, and read
outputs are masked immediately. Reattach performs a fresh scan.
The optional suspended_perception map is checked for persistent
ownership during loaded/dormant save, streaming, transfer and restore.
Scope: FindTarget only, not global logical cognition or other raycast
consumers. Local target memory is intentionally retired, not preserved.

Verification: graphon_behavior 197 passed, 1 ignored; targeted
graphon_app perception suite 22 passed, 0 failed. Scene smoke exited 0:
SIMULATION_INDEPENDENT_PERCEPTION PASS and ALIFE_SCENE_SMOKE PASS,
including independent Behavior/Rendering, invalid owner rejection,
loaded/dormant YAML roundtrip and sensor reacquisition.
Logs: simulation_lod_stage14h_core.log,
simulation_lod_stage14h_perception.log and simulation_lod_stage14h_scene.log.

## Stage 15a - conservative authored mesh LOD selection

The renderer selects existing lower-index-count geometry for Reduced and
Abstract. It checks index validity, material section coverage/name
compatibility, base AABB and bounding sphere containment, renderer LOD
capacity and authored coarse pin. Skinned/morphed assets and missing or
incompatible levels are rejected rather than synthesized. This helper is
not an automatic LOD policy or GPU completion acknowledgement.
Verification: 2 targeted graphon_render unit tests passed, zero failures.
Log: simulation_lod_stage15a_core.log.

## Stage 15b - explicit render snapshot mesh quality

Registered resident meshes accept Full (clear pin), Reduced or Abstract
using the validated authored geometry selector. The override is passed
to the existing InstanceSnapshot LOD path without changing authored
material, mesh or LOD properties. A bounded generation-keyed cache
shares selection results; incompatible content after reimport falls back
to authored settings. The optional render_quality save map is validated
for ownership and compatible resident geometry; dormant geometry is
validated on staged region load. Strategic remains the separate render
detachment API. This is a CPU snapshot policy, not GPU acknowledgement.
Verification: alife_scene_smoke --audio-lod exited 0;
SIMULATION_MESH_QUALITY PASS and ALIFE_SCENE_SMOKE PASS. The synthetic
in-memory three-level mesh tests missing-LOD rejection, both pins,
per-instance isolation, Full restoration and reimport fallback.
The synthetic asset is not serialized; quality save/streaming with an
actual multi-LOD asset and hardware GPU rendering remain unverified.
Log: simulation_lod_stage15b_scene.log.

## Stage 15c-a - observed state and synchronous channel admission

ChannelLodManager exposes observed() separately from legacy current()
and observe() for real pre-existing host resources. Observed resources
count against capacity, including those initially over budget. apply_with
checks the transition budget, old state, tick and capacity before calling
a synchronous adapter; failure spends neither an applied transition nor
a high-detail slot. Existing confirm() delegates to this contract.
Verification: 26 simulation unit tests and 1 compile-fail doc test passed,
including failed retirement blocking a promotion and stale host calls.
Log: simulation_lod_stage15c_core.log.

## Smart Terrain - lease ownership reconciliation

Fixed Cognition(Terrain(Unavailable)) after an agent crosses a region
while retaining a job lease from its previous region. Structural
eligibility (alive owner, region, faction, archetype) is shared by
claim, live validation and restore. Invalid leases are reaped even
with zero decision budget and the matching active action fails with
ClaimLost. Reconciliation also runs after strategic mutations.
The restore validator remains strict; old inconsistent checkpoints are
not silently accepted. Regression verifies region movement, invalid
checkpoint rejection, task/intent retirement and YAML roundtrip.
Verification: 47 graphon_alife tests passed, zero failed, one ignored;
full alife_scene_smoke --audio-lod exited 0.
Logs: smart_terrain_lease_fix_core.log and smart_terrain_lease_fix_scene.log.

## Stage 15c-b - opt-in automatic Rendering LOD

Explicitly enrolled resident mesh owners use the existing Rendering
channel policy, camera distance and visibility priority, dwell time,
hysteresis, high-detail admission and bounded transition count.
Observed levels reflect the actual CPU submission gate and compatible
mesh quality pin. Strategic retires submission through the subsystem
manager; Full restores the authored override. Unsupported reductions
remain unconfirmed. Manual requests leave automatic mode.
Enrollment and channel state persist across YAML save/restore; the
Rendering checkpoint admits live registered non-NPC owners. The project
fixture configures short distances (2/5/10) for integration testing;
these are not tuned production thresholds.
Scope: opted-in ordinary meshes, separate CPU submission acknowledgement,
not GPU completion, billboard, impostor or resource eviction. The
automatic planner currently scans resident instances and its channel
transition budget is separate from the explicit subsystem queue budget.
Verification: 73 Simulation/A-Life tests passed before the lease fix;
subsequent A-Life suite passed 47 tests, and the full scene smoke
exited 0 with SIMULATION_AUTO_RENDERING PASS. The smoke covers all four
levels, per-instance isolation, Strategic YAML restore, reactivation,
missing geometry rejection and manual override. Logs:
simulation_lod_stage15c_integration_core_retry.log,
smart_terrain_lease_fix_core.log and smart_terrain_lease_fix_scene.log.

## Stage 15d-a - explicit baked mesh LOD raster / triangle RT parity

Ordinary static explicit LOD pins now share a renderer-side level
resolver, bounded by the baked asset levels and GPU culling slot count.
Skinned/morphed geometry keeps LOD0 because vertex attributes are indexed
by the base mesh. Unpinned RT still uses LOD0; automatic screen-size
raster LOD, tessellated/deformed geometry and hardware traversal parity
are outside this verification.
The regression drives actual simulation quality selection, CPU raster
frame LOD selection and RaySceneCache geometry allocation. It checks
BLAS triangle counts, shared base BLAS, separate coarse BLAS, clamped
pins, restoration and removal from TLAS without removing the neighbor.
Verification: 27 pt_scene_tests and 2 simulation_mesh_lod tests passed,
zero failures. This verifies CPU preparation and geometry cache, not
GPU draws or hardware ray intersections.
Logs: simulation_lod_stage15d_rt.log and simulation_lod_stage15d_mesh.log.

## Stage 15d-b - GPU raster readback and triangle RT preparation

simulation_mesh_lod_gpu_smoke renders a synthetic two-quad mesh with
four, two and one triangle across the authored levels, then removes
the instance. It asserts exact restoration of the Full GBuffer and
equality of detached/empty readback, and checks triangle RT arena
counts at every transition. Verified on NVIDIA GeForce RTX 4070 Ti,
Vulkan driver 581.80, 320x256: changed GBuffer pixels 4842 / 2421 /
1156 / 0. GPU_EXIT=0, SIMULATION_MESH_LOD_GPU PASS.
The test requests SoftwareTriangles with GRAPHON_GPU_BVH=1; this
does not establish hardware ray-query intersection parity or speedup.
Tessellation, shadow geometry and GPU asset eviction remain separate.
Earlier failures were stale internal crate artifacts and a missing
required settings block in the test GES fixture. Internal crates
were rebuilt in the existing target, without deleting caches.
Log: simulation_lod_stage15d_gpu_retry4.log.

## Stage 15e-a - camera-facing billboard basis

Added a renderer helper for a unit XZ plane with +Y normal and
unmirrored texture UVs. It rejects invalid/nonfinite inputs, handles
vertical viewing directions and computes the orthographic projection
of transformed source AABB corners, including affine shear and
nonuniform/mirrored scale. This is a geometric billboard, not a
multi-view or depth-baked impostor.
Verification: 3 targeted renderer unit tests passed, zero failures.
Log: simulation_lod_stage15e_billboard_core.log.

## 2026-12-12 — session isolation and channel representation budgets

The approved completion design and execution plan are in
`docs/superpowers/specs/2026-12-12-simulation-lod-completion-design.md` and
`docs/superpowers/plans/2026-12-12-simulation-lod-completion.md`.
They describe remaining work; they do not establish completion of stages 11–27.

Subsystem tokens now include a process-local SimulationEpoch. A newly created
manager cannot accept a completion from the previous session even when entity,
owner generation, operation and sequence coincide. The regression failed before
the change (old completion was accepted) and passed afterward. Epochs and device
handles are not serialized into persistent identity.

Optional per-channel limits constrain pending requests, in-flight operations,
attaches per frame and detaches per frame in addition to the shared capacities.
Dispatch skips exhausted channels while retaining their queued operations.
Failed work still spends its frame budget. Repeating an earlier/current frame
cannot refill the budget. Existing callers without a channel policy retain
the previous shared-limit behavior.

Core verification: 31 unit tests and 1 compile-fail doc test passed;
`cargo clippy --locked -p graphon_simulation --all-targets
--target-dir target/simulation-lod-core -j 2` passed with existing warnings.
Logs: `logs/simulation_lod_epoch_red_isolated.log`,
`logs/simulation_lod_subsystems_suite.log`,
`logs/simulation_lod_subsystems_clippy.log`.
World/save integration is under verification. Desired/Scheduled/Applied quality,
all-adapter failure reporting, owner migration and the other completion criteria
remain open.

## 2026-12-13 — восстановление запросов представлений

В Play World готовит замену отдельно и восстанавливает ожидающие запросы
семи каналов через публичные адаптеры. Ошибка поколения отменяет загрузку.
Для отказов сохраняются канал, направление, поколение и причина. При загрузке
они не занимают очередь и не вызывают адаптер повторно. Региональные запросы
и каналы проверяют общую эпоху сессии. Позиция приостановленного звукового
цикла сохраняется отдельно от привязки устройства.
Ограничения сохраняются для операций в исполнении, внешних ресурсов,
непереносимых локальных состояний графов и возобновления аудио после
выгрузки. Полная приёмка пунктов 11–27 остаётся открытой.

### Независимый реестр и диагностика

Операции с узлами и объектами сцены перенесены в
`graphon_simulation::SimulationEntityStore<D>`. A-Life использует общий
распределитель и совместимый формат checkpoint. Подробности в [ARCHITECTURE.md](ARCHITECTURE.md).
Метод `World::simulation_representation_transition` сообщает о постановке
в очередь, выдаче работы или отказе с причиной. Это состояние операции
attach/detach. Оно не подтверждает качество графики или звука само по себе.

### Перенос владения в SimulationSystem

Вместо `World.alife_session` используется `World.simulation_session`.
У `SimulationSession` больше нет собственного менеджера представлений.
Запросы семи адаптеров проходят через `SimulationSystem::request_representation`,
подтверждения через `complete_representation`. Синхронный автоматический
Rendering использует отдельное заимствование менеджера в той же системе.
В ней же хранятся региональная резидентность, мост NPC и канальная политика.
При удалении, переносе и выгрузке освобождение привязок выполняет ядро.
Внешний формат checkpoint и имена секций сейва сохранены.

В Play путь владения проходит через `SimulationSession.living.system`.
`SimulationSystem` владеет также `NavigationSystem`. Игровые записи
хранятся в необязательных таблицах `SimulationRegistry` вместе с индексами
`AgentRegistry`. Для сцены без NPC эти таблицы не создаются даже при
восстановлении очередей представлений. Регистрацию узлов и закрепление
первичного региона выполняет `SimulationSystem::for_scene`.
Общее хранилище видит заголовки без игровых полей. Play без определения
A-Life регистрирует базовый регион и принимает явные запросы стриминга.
Тест `scene_only_play_has_navigation_and_restores_queued_rendering_without_gameplay`
проверяет восстановление очереди, региона и Stop. Для проверки выгрузки
и повторной загрузки региона предусмотрен `alife_scene_smoke --scene-only`.
Координатор и адаптер хранилища ещё находятся в `graphon_alife`, игровой
код использует прямой доступ к полям системы наряду с её методами.

Проверка 13 декабря 2026 года после отделения NPC и переноса навигации
включала Debug-сборку workspace, 97 тестов ядра и A-Life (один пропуск)
и 1823 теста библиотеки приложения (12 пропусков). В режиме `--scene-only`
повторная загрузка dark_valley после выгрузки и восстановления из YAML
сохранила ID объекта 800403. С A-Life прошли `--audio-lod` и 100 циклов
`--region-churn`. На 1, 2 и 4 потоках при seed 42 и 300 тиках получен
`d56d69245d2e689f`. Локальные логи находятся в `artifacts/alife/domain/`.

На предыдущем этапе прошли Debug-сборка workspace, 46 модульных тестов
`graphon_simulation`, 20 интеграционных тестов `living_world` и 1822 теста
`graphon_app --lib` при 12 пропусках. Отдельно запущены обе проверки
`navigation_candidates`, включая аппаратную. Тест общего реестра проверяет
идентичность записи NPC, отсутствие переноса физических привязок через
логический checkpoint и освобождение всех семи каналов при выгрузке.
Сквозной прогон с аудио, 100 циклов региона и GPU-проверки Mesh LOD
и Billboard прошли. Контрольная сумма проекта на 300 тактах с четырьмя
потоками и YAML round-trip осталась `d56d69245d2e689f`.
Журналы находятся в `artifacts/alife/owner/`.

### Измерения без графического устройства

После `cargo build --locked -p graphon_app --bin alife_headless` запустить
`scripts/measure_simulation_headless.ps1`. Каждый размер проверяется трижды
с seed 42 и лимитом 4096 работ. Сравниваются последовательный исполнитель,
пул из двух и четырёх потоков и адаптивный выбор исполнения на четырёх
потоках. Для ручной проверки есть `alife_headless --workers 2 --roundtrip`.
После загрузки результат сверяется с непрерывным последовательным запуском.
Скрипт отбрасывает первые 300 тактов из 3300, сравнивает контрольные суммы,
пишет в `artifacts/alife` CSV по тактам и сводку перцентилей в микросекундах.
Пиковая память процесса включает инициализацию и построение checkpoint.
Синтетический сценарий не измеряет время кадра Play, GPU, VRAM или стриминг.

Режим `alife_scene_smoke --region-churn` повторяет 100 циклов загрузки
и выгрузки Тёмной долины в одном World. Он проверяет ID узла 800403,
поколение, фазу представления и индекс владельцев. Время в
`artifacts/alife/region_churn.csv` включает опрос готовности IO.
Количество владельцев не является измерением использования памяти.

### Проверки 13 декабря 2026 года

- После интеграции аудиокурсоров на базе `662de528` прошла Debug-сборка
  workspace. В `graphon_app --lib` прошли 1822 теста, 12 пропущены.
  В `graphon_audio --lib` прошли 50, один пропущен. При отдельном запуске
  `navigation_candidates --include-ignored` прошли оба теста, включая GPU.
  Целевой Clippy завершился с предупреждениями. Полный `--all-targets`
  после добавления аудиокурсоров не повторялся.
- До интеграции сохранения аудиокурсоров в World прошли 78 наборов
  `cargo test -p graphon_app --all-targets --no-fail-fast -- --test-threads=1`.
  Всего 1833 успешных проверки, 21 пропуск. После правок глубины RunGraph,
  эпохи и выбора CPU-пула повторный прогон библиотеки дал 1817 успешных
  проверок и 12 пропусков. Оба прогона предшествуют изменениям редактора
  материалов в `662de528`. Тесты бинарников не запускают их функции main.
- В пяти библиотеках simulation, alife, behavior, navigation и audio
  с интеграционными и документационными тестами прошли 399 проверок,
  три пропущены. Восстановление вложенного persistent RunGraph проверено
  до глубины два с сохранением 64-битного ID и незавершённого вызова.
- На RTX 4070 Ti адресуемые GPU-кандидаты совпали с CPU в Vulkan и DX12
  для 1, 31 и 256 корзин. Проверены переполнение, устаревшие ответы,
  отмена отображения буфера и повторное использование. Физическая потеря
  устройства не моделировалась. В Vulkan GBuffer для Full, Reduced и Abstract
  изменился на 4842, 2421 и 1156 пикселей. Для Billboard получено 12100
  пикселей без отсечения и 6050 с альфа-отсечением.

- `alife_scene_smoke --audio-lod` прошёл на трёх локациях. Подтверждены
  Billboard, перенос через портал, семь независимых каналов, миграция
  заполненного сейва v1, отказ при устаревшем поколении и повторная выдача
  отложенного Rendering после загрузки. У аудиоустройства EFX и HRTF отключены.
  На сборке с изменениями поверх `662de528` проверены отказ Rendering без
  повторной выдачи, отклонение нулевой частоты аудио и совпадение дробной
  позиции цикла после удаления голоса, загрузки сейва и возврата региона.
  Логи находятся в `artifacts/alife/verify13/audio_{scene,churn,mesh}.log`.
- `--region-churn` прошёл 100 циклов. При каждой загрузке в регионе было
  11 узлов, после выгрузки 0. Во всём индексе соответственно 34 и 23.
  Поколение объекта выросло с 1 до 200. Эти счётчики не доказывают
  отсутствие утечек в драйвере, аллокаторе или кэшах.
  В повторном прогоне P50/P95/P99 загрузки составили 64,923/78,773/86,198 мс,
  выгрузки 1,832/3,401/30,842 мс. Замер включает ожидание IO.
- `alife_headless --seed 42 --ticks 300 --roundtrip` при 1, 2 и 4 потоках
  совпал с последовательным эталоном для проекта (`d56d69245d2e689f`)
  и для 10 000 синтетических агентов (`77226b6371e97887`).
- Открыты сохранение активных голосов,
  полный перенос локальных состояний Behavior, интеграция
  ресурсных бюджетов и GPU-потребителей, сравнение с Full, визуальная
  проверка редактора и полная матрица Play. Эксплуатационная готовность
  пока не подтверждена.

### GPU и локальная навигация

Предварительный отбор соседей для обхода NPC использует ограниченную очередь
и повторную проверку актуальности. При недоступном или неполном ответе
остаётся полный список соседей. Пределы и проверка описаны в
[SIMULATION_GPU_CANDIDATES.md](SIMULATION_GPU_CANDIDATES.md).

### Сравнение CPU 13 декабря

Ryzen 7 5800X, Debug, seed 42, лимит 4096 заданий на такт, статическая
синтетическая сцена. Без параллельной компиляции. Для каждого режима проведены
три запуска по 300 тактов прогрева и 3000 измерений. Во всех 96 запусках
обеих серий совпали итоговые хеши внутри одного размера. В таблице приведены
медианы перцентилей по трём запускам в мкс. Указан максимум замеренной
рабочей памяти процесса в адаптивном режиме с учётом инициализации.

| Агенты | Adaptive P99 до | Adaptive P50/P95/P99 после | Serial P99 после | Пул 2/4 P99 после | Память, МиБ | Макс. отложено / возраст в тактах |
|---:|---:|---:|---:|---:|---:|---:|
| 100 | 11 | 2/2/16 | 13 | 11/15 | 4,7 | 0/0 |
| 1 000 | 11 | 2/2/6 | 6 | 15/17 | 6,9 | 0/0 |
| 10 000 | 2446 | 2/2/2375 | 2297 | 2649/3005 | 27,0 | 5904/2 |
| 100 000 | 6298 | 2/3448/4415 | 4264 | 4774/4676 | 199,4 | 95904/24 |

Данные находятся в `artifacts/alife/20261213-133012-813` и
`artifacts/alife/20261213-133111-194`. Первая серия использовала сохранённый
бинарник до разделения оценок стоимости (SHA-256 начинается с `47A336BE`),
вторая — текущий (`3020AD1C`). Поле revision описывает checkout на момент
замера. Бинарники собраны в разное время с другими сопутствующими правками,
поэтому приписать всю разницу только планировщику нельзя. Большинство тактов
не содержит работы. При 100 000 агентов последовательный режим всё ещё быстрее
адаптивного. Это сравнение не покрывает FPS, Full LOD, GPU и VRAM в Play.

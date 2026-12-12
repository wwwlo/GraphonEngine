# Завершение Simulation LOD: пункты 11–27

Статус: согласован пользователем 12 декабря 2026 года; реализация в процессе.
Исходная ревизия: `e43f772c`, `master`, 12 декабря 2026 года.
Требование пользователя: реализовать все пункты 11–27 из переданного перечня.

## Результат и границы

World владеет универсальной Simulation System. Она управляет постоянными
сущностями, независимыми представлениями, планированием, навигацией, стримингом
и диагностикой. A-Life становится игровым потребителем этих сервисов.
Сохранение и повторная загрузка восстанавливают тот же логический мир,
незавершённые действия и очереди; необязательные GPU/аудиоустройства могут
отсутствовать. Четыре уровня остаются Full, Reduced, Abstract, Strategic.

В объём входят все перечисленные пользователем интеграции и испытания.
Перенос полей в структуру с новым именем, счётчик GPU-кандидатов, скрытие
меша и успешная компиляция сами по себе не закрывают соответствующие пункты.
Отсутствующую возможность нельзя объявлять поддержанной через молчаливый no-op.

Ограничения: Rust 2021, текущие версии зависимостей, Windows-first,
wgpu 30, egui 0.36.2 и локальные vendor-патчи сохраняются. Новая ECS-библиотека
не требуется: привязки интегрируются с существующими узлами World.
Вся работа выполняется в `master`; чужие локальные изменения сохраняются.
Обычная сборка и измерения — Debug. Release допустим только после отдельной
прямой просьбы пользователя. Новые CI workflows не добавляются: их прежнее
удаление было отдельным решением владельца проекта.

## Что существует сейчас

- `graphon_simulation`: независимые ID, жизненный цикл, общий реестр,
  канальные политики, очередь представлений, region residency, стриминг-политика.
- `graphon_alife::AgentRegistry`: общий контейнер `StoredEntity`, но NPC
  по-прежнему представлены `AgentRecord`, а доступ к общим объектам идёт через A-Life.
- `graphon_alife::LivingWorld`: владеет runtime, navigation, residency, LOD,
  bridge, cognition и игровыми системами. Это ещё не целевая граница владения.
- `graphon_app::world::alife::AlifeSession`: владеет живыми/выгруженными
  регионами, IO, subsystem bindings, suspended-state и кэшами представлений.
- `world/save_data.rs::apply_save`: есть предварительная проверка staged World
  и логического checkpoint; текущая процедура затем пересобирает живой World.
  Это не доказательство полной транзакционности всех адаптеров.
- `alife_executor.rs`: пакетный CPU-адаптер использует `BatchExecutor`;
  `graphon_alife::SimulationRuntime` уже обновляет immutable snapshot по dirty-записям.
  Параллельное исполнение cognition и общий граф зависимостей этим не подтверждены.
- `graphon_simulation_gpu`: ограниченная асинхронная классификация дистанций
  с агрегированными счётчиками. Нет адресуемого результата для каждой сущности.
- Rendering: существуют mesh-quality, auto rendering, Billboard и отдельный
  GPU smoke для mesh LOD. Полного покрытия остальных рендер-ресурсов нет.
- Audio: независимое отключение/подключение и проверка backend-ресурсов;
  voice virtualization с непрерывным playback cursor этим не обеспечивается.

Основание — исходники названных модулей и `docs/SIMULATION_LOD_MIGRATION.md`.
Исторические логи не заменяют новый запуск на изменённой ревизии.

## Подход

Выбран поэтапный перенос владельца с сохранением существующих адаптеров.
Каждый шаг имеет рабочий старый формат на входе и проверяемый результат.
Одновременная замена runtime и форматов увеличивает поверхность регрессий;
создание параллельной системы владельцев оставляет два источника истины.
Оба подхода отвергнуты как инженерное решение автора этого проекта документа,
а не как ранее согласованный пользователем выбор.

Сначала восстанавливаются воспроизводимые проверки. Затем переносятся реестр
и управление переходами, после них сохраняемые состояния и адаптеры.
CPU/GPU/стриминг используют уже общие контракты. UI читает фактические
подтверждения и метрики этих сервисов. Приёмка проводится после интеграции.

## Владельцы и контракты

`graphon_simulation::SimulationSystem` — новый независимый от World/egui/GPU
владелец канонических entity headers, жизненного цикла, поколений, LOD,
состояний переходов и планировщика. Заголовок содержит persistent ID, kind,
region, canonical transform, simulation profile и lifecycle. В A-Life остаются
фракции, нужды, экономика, combat, population, quests и cognition.
Они адресуют заголовок по ID; канонические transform/lifecycle не дублируются.
Старый AgentRecord становится совместимым представлением данных на границе
миграции, а не второй изменяемой записью с независимым временем жизни.

`graphon_app::world::simulation::SimulationSession` — новый World-адаптер.
Он содержит SimulationSystem, host bindings/кэши и A-Life gameplay state.
Host сохраняет единственное владение физическими/GPU/OpenAL ресурсами.
Решение создать/удалить представление, его токен и подтверждение принадлежат
SimulationSystem. AlifeSession удаляется после перевода всех вызовов.
`graphon_render` получает исключительно RenderSnapshot и owned GPU jobs.

Термин «Simulation System» на общей схеме означает композицию сервисов
в SimulationSession. Независимый `graphon_simulation::SimulationSystem`
содержит только core-состояние и CPU job-модель. Конкретный NavigationSystem
принадлежит SimulationSession, так как graphon_navigation уже зависит от
graphon_simulation; обратной зависимости не добавляется. CPU executor живёт
в app и использует существующий пул. GPU executor принадлежит render-thread,
а его bounded sender/result inbox и policy принадлежат SimulationSession.
A-Life не владеет ни одним из этих сервисов: получает заимствованные interfaces
на время своего шага. Физические executor handles не сериализуются.

Переход идентифицируется `(session_epoch, persistent_id, owner_generation,
channel, sequence)`. Epoch меняется при загрузке, Stop и замене сессии.
Старый callback не может изменить загруженный заново мир даже при совпадении ID.
У каждой пары entity/channel есть desired, scheduled, applied и состояние
Idle/Pending/Failed с причиной. Scheduled создаётся только при резервировании
бюджета. Applied меняется только по успешному подтверждению адаптера.
Отмена до dispatch освобождает резерв. После dispatch адаптер обязан завершить
операцию либо освободить созданные ресурсы и сообщить об откате.
Ошибка отката остаётся диагностируемой Failed с учётом ещё занятых ресурсов.

## Контракт уровней по каналам

Это выбранные автором проекта defaults; профиль может уточнять cadence,
но не отменять обязательные gameplay-эффекты. Базовые интервалы берутся
из существующего SimulationProfile: 100/200/1000/10000 мс.

| Канал | Full | Reduced | Abstract | Strategic |
|---|---|---|---|---|
| Behavior | Физический host при наличии binding, решение каждые 100 мс | То же, решение 200 мс | Portable host, 1000 мс | Portable host, 10000 мс |
| Navigation | Региональная NavMesh и локальное избегание | Та же NavMesh, реже обновление пути по профилю | Логический маршрут с теми же порталами | Тот же глобальный маршрут с cadence Strategic |
| Physics | Штатный fixed-step, CCD/constraints | Fixed-step сохраняется, iteration cap до 8 только для допускающих это неактивных групп | Dormant state без живых body handles, если нет активного физического взаимодействия | То же, логическое состояние сохраняется |
| Animation | Полная pose evaluation каждый кадр | Pose evaluation каждые 200 мс с интерполяцией | Аналитические playback clocks, pose по запросу | То же с редким визуальным обновлением |
| Rendering | Authored base mesh/material/shadow | Authored reduced варианты | Authored coarse/Billboard/Impostor | Нет draw submission; canonical state сохраняется |
| Perception | Проверка сенсора каждые 100 мс | 200 мс | 1000 мс, кандидаты из логического индекса | 10000 мс, кандидаты из логического индекса |
| Audio | Spatial update каждый кадр | 200 мс | 1000 мс | 10000 мс; за пределами слышимости голос виртуален |

Наличие/отсутствие representation учитывается отдельно от quality. Отсутствие
авторского reduced ресурса сохраняет Applied прежнего подтверждённого качества.
Portable continuation, завершение Delay/Wait, portal deadlines, animation
events и root motion обслуживаются на ближайшем simulation tick независимо
от cadence принятия решений/pose evaluation. Already processed event cursor
предотвращает повтор эффектов; пропуск animation events не допускается.
Активные contact/constraint islands, персонажи, управляемые vehicles и активный
ragdoll получают Full Physics pin на всю зависимую группу. Их нельзя скрытно
понижать или detach из-за дистанции. Освобождение возможно после снятия pin.
LOS, которому требуется отсутствующая физическая геометрия, становится Deferred,
запрашивает представление и не сообщает выдуманную видимость.
Perception-critical события будят сенсор на следующем simulation tick;
остальные изменения допускают задержку не более выбранного profile interval.
Logical travel сохраняет порядок порталов/очередей; геометрическая траектория
избегания не считается одинаковой между физическим и логическим режимами.
Audio cursor сохраняется на всех уровнях; число AL sources задаёт отдельный
budget. Applied voice residency подтверждается только реально выданным source.

## 11. Функциональная целостность

Проверять отдельно старт каждой из трёх локаций: Кордон (7000101), Свалка
(7000102), Тёмная долина (7000103). Проверять четыре направленных портала,
маршруты в обе стороны, loaded/unloaded destination, закрытый портал,
дублирующиеся входы, потерянный NavMesh и отмену перехода.
Канонические `simulation_*.yaml` сохраняются; legacy `alife_*.yaml` остаются
fallback только при отсутствии канонического файла. Ошибка канонического файла
не должна незаметно включать старую конфигурацию.
Аудит проходит по реально достижимым зависимостям сцен, префабов, материалов,
графов, навигации и runtime-ресурсов. Невостребованные старые art-ассеты
отмечаются отдельно; их существование не подменяет паритет трёх локаций.

## 12. Транзакционная загрузка и миграция

В `world/save_data.rs` вводится подготовленная транзакция: parse/upgrade,
проверка ссылок, создание нового содержимого и runtime, резерв ресурсов,
восстановление всех секций, проверка инвариантов, затем commit на границе кадра.
До commit живой мир и редакторский Play-снимок не изменяются.
Render/Audio используют новый epoch; staged-загрузка не отправляет команды
устройствам до готовности commit. Ошибка на любой стадии освобождает staged
ресурсы и сохраняет старый мир; необратимые внешние gameplay-эффекты запрещены.
Commit переносит подготовленное содержимое и сохраняет существующие
editor/session сервисы, а не запускает повторно побочные эффекты OnStart.

Фикстуры фиксируются для реально поддерживавшихся outer version 1/2,
legacy `alife`, simulation schema 1/2/3 и прежнего `Event`/отсутствующих полей.
Точный список допустимых комбинаций берётся из загрузчика и истории Git;
не существовавшие форматы не объявляются исторически поддерживаемыми.
Новая схема добавляется только при изменении сериализуемого контракта.
Логические очереди, continuation, playback cursors и dormant-состояние
сохраняются. Device handles, in-flight upload/map callbacks не сохраняются:
их намерения после загрузки переочередяются с новым epoch.
Для каждого канала проверяются load во время Pending/Failed, устаревший ack,
отсутствующее устройство, недоступный ресурс и атомарный отказ поздней стадии.

## 13. Универсальный реестр

Выделить общий StoredEntity/header из `graphon_alife/src/registry.rs` в
`graphon_simulation/src/entity_registry.rs`; NPC payload хранить отдельно.
Обеспечить один allocator для NPC, Vehicle, Physical, Interactive, Dynamic,
Procedural и tombstones. World node IDs и subsystem handles остаются отдельными
пространствами; общий индекс связывает persistent ID с существующими узлами.
NPC-free World обязан регистрировать, перемещать между регионами, сохранять,
выгружать, восстанавливать и уничтожать все остальные виды.
Проверки: коллизия/переполнение ID, повторная материализация, старый generation,
удалённый parent, stale node handle и отсутствие повторного использования ID.

## 14 и 17. Независимые представления и подтверждённый LOD

Расширить существующий `SubsystemRepresentations` общими состояниями переходов,
индивидуальными attach/detach budget каждого канала, bounded queues и общим
лимитом in-flight. Старые общие лимиты 1024 pending / 64 in-flight сохранить
как serde-default; канальный лимит не может обойти общий.
Освобождение ресурсов предшествует новым аллокациям; aging гарантирует
обслуживание принятой заявки при конечном потоке критичных работ.
Логическая сущность живёт независимо от любого набора семи представлений.
Резервирование, host execute и ack — отдельные фазы. Один общий механизм
проверки токенов, резерва и rollback используется всеми адаптерами.
Адаптеры задают собственные действия очистки; универсальность не означает
клонирование или откат сырых device handles.
Проверить отказ на каждом подшаге, исчерпание очереди и одновременные переходы
разных каналов одной сущности. Editor показывает три состояния раздельно.

## 15. Rendering LOD

Расширить существующий snapshot-контракт одним согласованным набором
instance geometry/material/shadow/bounds/history/residency revision.
Все draw-пути потребляют тот же подтверждённый вариант: GPU instancing,
CPU/GPU frustum, occlusion, dynamic bounds, shadows и ray geometry.
Для occlusion новые/изменённые bounds сначала считаются видимыми; устаревший
результат по revision не скрывает новый меш. Bounds учитывают skin/morph,
deformation и proxy, поэтому недостаточно bounds LOD0 без сертификата.
Shadow LOD и Material LOD получают authored варианты и явные допустимые
fallback; они не выводятся из номера mesh LOD автоматически.
Impostor — отдельный authored multi-view ресурс с границами применимости;
single-view Billboard сохраняет своё название и ограничение.
GPU leases учитывают ссылки всех инстансов и незавершённых submissions;
освобождение возможно только после завершения последнего потребителя.
BLAS/TLAS используют выбранную допустимую геометрию, invalidation/refit/build
и очередь подтверждений. Hardware RT проверяется отдельно от software triangles.
При несовместимой смене топологии сбрасываются соответствующие motion vectors
и temporal history, при перемещении того же представления сохраняется prev pose.
Для каждой интеграции нужны runtime-тест и GPU readback/A-B артефакт.

## 16. Audio LOD

Логический голос имеет стабильный ID, asset UID/revision, sample cursor,
loop/pitch/play/pause и priority. Физический AL source выдаётся из ограниченного
пула; виртуальный голос продолжает логические часы и не резервирует AL source.
При повышении LOD playback возобновляется с cursor, а завершённый one-shot
не запускается повторно. Pause и loop границы проверяются в семплах.
Распределение: критичность, слышимость/gain, priority, starvation age, stable ID.
Частота position/occlusion updates зависит от канала отдельно от playback.
Буферы имеют собственные leases и memory budget, не зависящие от visibility.
Ack source allocation/removal поступает из AudioSystem на главном потоке.
Проверить смену региона, asset reload, потерю устройства и исчерпание источников;
без устройства статус не должен утверждать физическое воспроизведение.

## 18. CPU Job System

Использовать существующие worker/background pools, не создавать второй пул
в A-Life. Общая job-модель живёт в `graphon_simulation`, host executor — в app.
Работы объявляют read/write sets по компонентам/ресурсам и диапазонам entity
chunks. Конфликты RAW/WAR/WAW образуют DAG; цикл отклоняется до dispatch.
Неизвестный доступ сериализуется. Workers читают immutable snapshot и пишут
свои reusable command buffers; World/device handles не передаются.
Work stealing работает внутри готовых DAG-работ, adaptive serial/parallel
выбирается по измеренной цене/размеру пачки. Cognition разбивается на
entity-local evaluate и детерминированную owner-thread commit-фазу для
claims/combat/quests. Порядок commit фиксирован tick/stage/ID/command sequence.
Dirty snapshot reuse сохраняется, но длительно удерживаемые snapshots не
могут мутировать. После warm-up стабильная нагрузка не аллоцирует job scratch,
snapshots и command buffers; рост мира учитывается отдельно.
Starvation/debt bounded при выполнимом бюджете; перегрузка явно отражается.
Паритет результатов и checkpoint проверяется при 1/2/4 workers, reorder,
worker panic и повторной отправке одной работы.

## 19. GPU Simulation Scheduler

Расширить `graphon_simulation_gpu` от агрегатов к записям с persistent ID,
generation, epoch, input tick/revision. Общие bounded persistent buffers,
slot allocator и асинхронный readback используются для spatial classification,
hash grid, broadphase candidates, neighbor search, perception/visibility и
navigation candidates. Очереди имеют явный overflow и CPU fallback.
Отрицательные координаты, NaN/Inf, границы ячеек/дистанций, коллизии hash,
переполнение output и разные адаптеры входят в CPU/GPU parity-тесты.
Результаты становятся реальным входом spatial/perception/navigation jobs;
GPU broadphase остаётся отбором кандидатов для штатной физики, не заменяет solver.
Устаревший результат отбрасывается или перепроверяется CPU по revision;
неполный output никогда не трактуется как отсутствие соседей/препятствий.
Отсутствие результата не блокирует логический tick и не меняет gameplay исход
по сравнению с эталонной CPU-проверкой. После заданного deadline — CPU fallback.
Для dedicated async compute использовать существующий vendor/native путь
с timeline и lifetime fences. Если очередь недоступна, использовать штатную
compute dispatch; в отчёте различать capability и фактическую очередь.

## 20. Production Streaming

Resource requests адресуются asset UID/revision, entity/channel/epoch.
Priority queue учитывает critical pins, distance, prefetch и age; cancellation
не теряет ссылки уже принятого потребителя. Счётчики budgets раздельные:
resident CPU bytes, staged CPU bytes, GPU bytes, upload bytes/frame,
CPU attach/detach work/frame и in-flight requests. Резерв производится до IO.
Если размер заранее неизвестен, выполняется bounded metadata probe, затем
резерв; большой неделимый ресурс отклоняется с диагностикой превышения бюджета.
Attach/detach разбиты на ограниченные шаги с journaling и rollback. Регион
считается Loaded только после завершения нужных представлений и индексов.
GPU release отложен до fence. Reference counting охватывает общий ресурс,
потребителей, staged jobs и in-flight draws; нулевой lease не означает немедленный free.
Измерять peak вместе с old+staged ресурсами, а не только финальный resident set.
Проверить backpressure, reload одного региона 100 раз, cancellation каждой
стадии, shared assets двух регионов и отсутствие роста после прогрева.

## 21. Behavior Graph

Использовать существующий portable runtime/continuation, сохраняя переменные,
invocation ID, remaining exec stack, loop frames, Delay/Wait clocks и nested
RunGraph frames. В registry узлов добавить явный контракт LogicalApproximation,
PhysicalExecutionRequired, DeferredExecution или UnsupportedInLogicalMode.
Неизвестная нода по умолчанию Unsupported; capability проверяется до исполнения.
PhysicalRequired сохраняет pending action и запрашивает нужное представление;
ошибка/отмена завершаются по явному контракту, без ложного success.
Проверить While/For, вложенные fresh/persistent RunGraph, Delay/Wait, branch
ошибки, рекурсию/лимиты, локальные данные поддерживаемых нод и смену графа.
Неподдерживаемое opaque state отклоняется до миграции с точной диагностикой.
Счётчик внешних эффектов должен совпадать с непрерывным Full исполнением:
save/LOD handoff не повторяет OnStart и уже применённую команду.

Обязательный переносимый набор включает весь текущий allowlist
`graphon_behavior/src/portable_action.rs`: on-start/on-update, intent/goal/ID/
execution-state, advance-action, scalar/vec3 variables, constants, арифметику,
compare/not/and, branch/sequence, while/for/break/continue, delay/wait,
run-graph, time/delta-time и операции self transform get/translate/set-position.
Для RunGraph дополнительно обязательны nested fresh и persistent режимы;
локальные переменные/продолжения дочернего persistent runtime сохраняются.
Ни одна из этих возможностей не может быть закрыта через Unsupported.
Ноды с физическими side effects получают PhysicalExecutionRequired/Deferred
и codec локального состояния; чистые world reads — snapshot или объявленная
LogicalApproximation. Ноды UI/editor-only и пользовательские ноды без codec
могут оставаться UnsupportedInLogicalMode. Все stock-ноды registry должны
получить явную классификацию и диагностироваться по node ID/kind.
Итоговая таблица классификации хранится в BEHAVIOR_GRAPHS.md и проверяется
тестом полноты относительно реально зарегистрированных stock-ноды kinds.

## 22. Physics, Animation, Perception

Physics quality применяется согласованно к island/constraint group, включая
CCD, joints/constraints, ragdoll и vehicle state. Нельзя выгрузить одно тело,
оставив активную зависимость на несуществующий handle. Сохраняются позы,
скорости, настройки и поддерживаемое solver state; несовместимый backend
снимок явно отклоняется. Проверять контакты и детерминированный replay.
Animation сохраняет clip/NLA/machine state, root motion accumulator, IK,
retarget state, morph weights и event cursor. Пропущенные интервалы не дублируют
animation events; root motion влияет на canonical transform один раз.
Skinned mesh/bounds обязаны использовать подтверждённую позу.
Perception сохраняет логические цели, но revisioned LOS/tag/spatial caches
инвалидируются при перемещении/удалении цели, смене региона и загрузке.
Возврат представления перепроверяет цели, а не использует старые handles.
Каждый сценарий сравнить с принудительным Full: обязательные gameplay-эффекты
равны, допустимые численные погрешности/задержки фиксируются в сценарии заранее.

## 23. Simulation LOD Editor

Расширить существующую панель и `SimulationLodOverview`, не создавать второй
отладчик с собственным состоянием. Simulation Profile Editor и настройки
семи каналов редактируют канонический профиль с undo и serde round-trip.
Entity debugger показывает persistent ID, kind, region, bindings, generations,
desired/scheduled/applied, queue wait, materialization errors и rollback result.
Доступны manual override/reset, timeline/история переходов и DAG зависимостей.
Зоны LOD рисуются существующими debug-примитивами; бюджеты CPU/GPU,
RAM/VRAM, queue depths и debt имеют единицы и время последнего измерения.
Недоступная метрика обозначается как недоступная, не как ноль.
IO/парсинг и сбор тяжёлой статистики выполняются вне widget closures;
UI потребляет throttled immutable snapshot и виртуализует длинные списки.
Guard видимости обязателен для dock/floating и узкого/низкого окна с опорами
ниже сгиба; дополнительно проверить scroll, keyboard, ошибки ввода и Play/Stop.

## 24. Завершение переноса владения

Выполнять перенос до массовой интеграции scheduler/streaming, удаление
совместимых фасадов — после паритетных проверок. A-Life не должна создавать
или разрушать физическое представление напрямую, владеть общим registry,
region residency, NavigationSystem, channel queues либо GPU scheduler.
Она отправляет команды через интерфейсы SimulationSystem и читает snapshots.
Проверка направления зависимостей: graphon_simulation не зависит от
graphon_alife/graphon_app/egui/wgpu; standalone мир без NPC работает целиком.
Отсутствие строки AlifeSession после переименования не является критерием:
тесты проверяют owner и NPC-free runtime, в том числе save/load и streaming.

## 25–27. Проверки, нагрузка и приёмка

Порядок завершения: baseline 11/25, owner 13/24, переходы 14/17,
save 12/Behavior 21, адаптеры 15/16/22, CPU 18, GPU 19, streaming 20,
editor 23, нагрузка 26, финальная приёмка 27. После каждого шага запускаются
его точечные тесты и соответствующий integration smoke.
В unit/integration входят graphon_simulation, graphon_alife/living_world,
graphon_behavior, graphon_navigation, graphon_audio, graphon_physics,
graphon_jolt, graphon_render и graphon_app; отдельно все app targets.
Обязательны WGSL parse/examples, GPU failure recovery и Editor Integration.
Проверки GPU/Audio с реальными устройствами отделены от CPU/mock проверок.

Нагрузочная матрица: 100, 1 000, 10 000, 100 000 сущностей. Для каждого размера
использовать одинаковые seeded сценарии static/moving/region churn, Full и
adaptive LOD, CPU и доступные GPU пути. Debug build, seed 42, минимум
300 warm-up и 3 000 измеряемых кадров, три повтора. Сохранить commit, feature
flags, adapter/driver, resolution, VSync/frame cap, workers и все budgets.
Собирать FPS/frame time и P50/P95/P99, CPU/GPU simulation time, RAM,
allocated/resident VRAM с указанием метода, scheduler debt, queue depth,
streaming latency и readback latency. GPU timestamps учитывать только
после реального readback; недоступные аппаратные метрики не выдумывать.
Headless workload не служит доказательством FPS, GPU time или VRAM.

Обязательные ворота: ни одного lost/duplicate entity или внешнего эффекта,
соблюдение настроенных жёстких очередей/памяти, отсутствие неограниченного
роста после churn, паритет детерминированных результатов. Для производительности
сравнить одинаковую сборку до/после; регрессия P95 frame time свыше 5% требует
разбора и исправления либо явно принятого пользователем изменения контракта.
Порог 5% и параметры матрицы — предложение автора документа, не ранее заданные
пользователем нормативы. Универсальное обещание фиксированного FPS на любой
сцене/железе в приёмку не входит; фактические показатели публикуются полностью.

Каждая строка исходного перечня получает статус implemented/verified/open,
точную ревизию, команду, exit code и ссылку на артефакт. Сводка обновляется
в `docs/SIMULATION_LOD_MIGRATION.md`; профильные изменения синхронно отражаются
в ARCHITECTURE, THREADING, SAVES, ASSETS, BEHAVIOR_GRAPHS, PHYSICS, AUDIO,
ui и рендер-документах. Готовность объявляется только после выполнения
всех обязательных ворот, без переноса непроверенных пунктов в «готово».

## Оставленные исполнителю решения

Точные внутренние разбиения модулей, chunk size, pool thresholds, cache
structures, формат диагностических файлов и UI-порядок секций выбираются
по соседнему коду и измерениям. Они не могут ослаблять перечисленные контракты.
Для будущего implementation plan нужны задачи с точными API, тестами и
порядком миграции; этот документ намеренно описывает проект, а не выполненную работу.

# Escape Room Editor — аудит и интеграционная карта

Дата проверки: 2026-12-13. Ветка: `feature/escape-room-editor-20261213`.
Область: исходники GraphonEngine на момент аудита; отсутствие универсальных игровых компонентов ниже означает отсутствие найденного контракта в подсистемах `graphon_app`, `graphon_behavior`, `graphon_ui`, а не отсутствие функций в сторонних плагинах.

Текущее состояние и результаты приёмки приведены в [сводке](ESCAPE_ROOM_EDITOR_PROGRESS.md).
Ниже сохранён исходный аудит до реализации.

## Матрица на 13 декабря

| Подсистема | Состояние | Проверенная точка интеграции и граница |
|---|---|---|
| Физическое взаимодействие | Частично расширено | `world/interaction.rs`: raycast, occlusion, дистанция, фокус, одноразовость; добавлены типы Press/Pickup/Use/Inspect, проверка Bool-переменной Behavior Graph и события отказа. Нет завершённой системы подборов/осмотра, визуального debug-ray и UI-обратной связи. |
| Вход | Реализовано базово | `input.rs::InputState`: имена действий; `Interactable.action` использует Input Action Map, а не отдельный обработчик клавиши. Inspector пока текстовый, без валидации действия. |
| События взаимодействия | Частично расширено | `behavior_graph/interaction_nodes.rs`: сохранён `on-interact`, добавлены события press/pickup/use/inspect/failed; произвольные события успеха/отказа через поля Interactable. Связи с инвентарём и механизмами ещё не созданы. |
| Behavior Graph | Частично расширен | Есть `on-event`, `send-event`, переменные и сохраняемый runtime. Добавлены 10 типизированных узлов чтения/записи свойств `.gcs` в `MAIN_THREAD`; полноценный редактор состояний головоломок и статическая проверка всех Entity/Asset-ссылок ещё нужны. |
| Inspector объектов | Расширен типизированными схемами | `editor/inspector/object.rs` редактирует `Interactable` и `gameplay` через ObjectEdits/Undo/Redo. `editor/inspector/gameplay.rs` формирует поля из `.gcs`; `scene/gameplay_components.rs` проверяет типы и диапазоны. |
| Сцена и Prefab | Расширены игровыми данными | В `SceneObject`, `WorldObject`, `GesMesh` добавлены `GameplayComponents`; `.ges`, Prefab patches, World authoring и ремап внутренних Entity-ссылок. Проверки round-trip/override прошли. |
| Gameplay Inventory | Схемы без runtime-операций | Есть данные `.gcs` для `Pickup`, `Usable`, `InventoryItem`, `ItemContainer`. В `world/alife.rs` есть инвентарь Simulation/A-Life, но независимого Escape Room inventory runtime и операций AddItem/RemoveItem/UseItem/CombineItems пока нет. |
| Typed ViewModel и коллекции UI | Реализованы базово | `graphon_ui/src/view_model.rs`, `observable.rs`: `UiObservableCollection`, стабильные ключи, `ListView/GridView`, шаблоны, binding. `behavior_graph/ui.rs`: `ui-collection-mutate`. |
| Сохранение прогресса | Частично | `world/save_data.rs`: `.gesave` хранит `.ges`, BG runtime, физику, анимацию, UI. Выявлен и исправляется пробел: `Typed ViewModel`/коллекции ранее не входили в сейв. Универсальное игровое состояние предметов ещё не введено. |
| Механизмы/замки | Только схемы свойств | Есть редактируемые `.gcs` для `Lock`, `Mechanism`, `PuzzleState`, `PuzzleCondition`, но нет исполняемых универсальных правил запирания и механики, связывающей их с Behavior Graph. |
| Осмотр 3D-предметов | Не подтверждён | Нет общего настраиваемого `Inspect Mode` для произвольных предметов с сохранением индивидуальных параметров. |
| UI квестов | Частично | UI Editor, UI Runtime, Typed ViewModel, `.gui/.guivm/.guit` существуют. Нет проверенного end-to-end редакторского сценария экранов кода/инвентаря/осмотра, которые управляют игровыми компонентами. |
| Диагностика | Частично | Существуют Inspector, Outliner, индексы ссылок `refs_index.rs`, BG-проверки. Нет единого Escape Room-валидатора и трассировки причин блокировки головоломок. |
| Интеграционная сцена Escape Room | Не подтверждена | Базовый тест `world/tests.rs::interactable_respects_occlusion_range_and_press_edge` покрывает луч/расстояние/one-shot, но не прохождение комнаты с ключом/кодом/сейвом. |

## План без дублирования подсистем

| Этап | Расширяемая основа | Что должно появиться до признания готовности |
|---|---|---|
| 2. Игровые компоненты | `scene/defs.rs`, `scene/convert.rs`, Inspector, Prefab patches, Undo | Реестр схем и типизированные property descriptors; новые компоненты в `.ges` и Inspector, безопасные Entity/Asset refs, round-trip с prefab overrides. |
| 3. Взаимодействия | `Interactable`, `world/interaction.rs`, `interaction_nodes.rs` | Глобальный ввод, тип действия, условия, реакция/ошибки, диагностика, единый маршрут события. |
| 4. Головоломки | `Behavior Graph`, EventBus, сохранённый BG runtime | AND/OR/NOT, последовательность, счётчик, сравнение комбинаций, timers, reset, Entity Picker и контроль портов; без специальных нод под конкретный код замка. |
| 5. Инвентарь | Игровые компоненты этапа 2 + `UiObservableCollection` и BG-команды | Game-owned предметы/стеки/применение/комбинирование; UI только отображает игровой state, без отдельной логики кодов в UI. |
| 6. Inspect Mode | Камера Play, анимация, Scene/Inspector | Редактируемые правила вращения/zoom/hotspots, произвольная модель, события, режим ввода. |
| 7. Механизмы | Компоненты этапа 2, Timeline, NLA, Behavior Graph | Замок и механизм с Asset references, условиями/событиями и restore состояния. |
| 8. UI головоломок | UI Editor, `.gui/.guivm/.guit`, Typed ViewModel | Двусторонний ввод/публикация игровой модели, привязки action, локализация и навигация. |
| 9. Save/Load | `world/save_data.rs`, `.ges`, BG Runtime, `graphon_ui` | Состояние независимых коллекций, инвентаря, пазлов, дверей/механизмов и воспроизводимый полный тест загрузки с диска. |
| 10. Диагностика | Outliner, `refs_index`, Inspector, BG editor | Пакетный валидатор сцены, трасса событий, визуальные зависимости; запрет модификации игрового состояния в Edit. |
| 11. Prefab | `scene/patch.rs`, Content Browser | Только ассетные шаблоны: дверь, кнопка, рычаг, ключ, код, контейнер; проверка rebase overrides. |
| 12. Приёмка | `assets/scenes/`, runtime тестов | Прохождение от старта до завершения комнаты, Save/Load после перезапуска, Undo/Redo и проверки повреждённых ссылок. |

## Архитектурные решения

1. **Единый источник игрового состояния — World/Scene**, а не виджет. Сериализация ViewModel устраняет потерю UI-коллекций, но сама по себе не заменяет игровой инвентарь.
2. **Единый Interactable, единый Input Action Map**, события через Behavior Graph. Не создавать обработчики под ключ, дверь или кнопку.
3. **Стабильные Entity/Asset references**, без специальных кодов, путей и ID в Rust. Игровой контент хранить в `.ges/.geb/.gui/.guivm/.guit/.geseq`.
4. **Схемы и Inspector**, а не ручной YAML. Любое дополнительное поле компонента обязано иметь сериализацию и редактирование с Undo/Redo.
5. **Атомарная загрузка**: некорректные данные отклоняются до замены игрового мира; старые `.gesave` читаются через `serde(default)` для новых секций.
6. **Проверка этапа** = код + тесты + сборка + совместимость + коммит в указанной ветке. Этот аудит не означает, что этапы 2–12 уже выполнены.

## Контрольные проверки

- Базовый тест взаимодействия: `world::tests::interactable_respects_occlusion_range_and_press_edge`.
- Сейвы UI: `world::save_data::tests::save_preserves_ui_mutations`.
- Добавлены тесты для типизированного снимка ViewModel и для сохранения инвентарной коллекции в `.gesave`.
- Три проверки новых взаимодействий: `interaction_kind_events_and_condition_gate_keep_one_shot_atomic`, `interactable_component_round_trips`, `interactable_respects_occlusion_range_and_press_edge` — все прошли.
- Геймплейные свойства из Behavior Graph: `gameplay_properties_are_typed_and_persistent_without_ui`, `gameplay_nodes_are_registered_with_serial_world_access`; поля списков/ассетов остаются отдельным этапом.
- Прохождение с сохранением и перезапуском подтверждено 15 декабря. См. сводку приёмки.

## Актуализация 14.12.2026: звук универсальных механизмов

- Добавлены редактируемые поля схемы `Mechanism.gcs`: `sound` (Asset reference), `sound_bus` (шина микшера), `sound_gain` (0–4) и `sound_pitch` (0,1–4). Конкретные файлы звука, коды и Entity ID задаются проектом.
- `world/mechanism.rs` до изменения состояния проверяет Asset UID/путь, корректность параметров и доступность буфера. Если файла нет в библиотеке мира, он декодируется в подготовленном плане; при отказе не расходуется one-shot взаимодействия и не изменяются `state/activated`. После успешного commit буфер регистрируется один раз, а одноразовый звук в позиции `Mechanism.target` направляется в существующую очередь `PlaySoundRequest`.
- `AudioSystem::sync_library` и вызов из `app.rs` перед обработкой `PlaySoundRequest` устраняют потерю первого звука: до этого новый файл добавлялся в `World.audio_buffers`, но логический голос создавался ещё по предыдущей аудиобиблиотеке.
- Проверки через Local/Desktop Commander: `rustfmt --edition 2021 --check` — без отклонений; `cargo test --locked -p graphon_audio --lib` — **51 пройден, 1 аппаратный тест пропущен**; `cargo test --locked -p graphon_app --lib escape_mechanism_` — **11/11**; `escape_inventory_` — **5/5**. Все три команды вернули код 0.
- `cargo build --locked -p graphon_app --jobs 4` — **BUILD_EXIT:0**; `cargo clippy --locked -p graphon_audio --lib` и `cargo clippy --locked -p graphon_app --lib` — **CLIPPY_EXIT:0**. Существующие предупреждения несвязанных модулей не изменялись. Логи сборки и Clippy: `logs/escape-room-mechanism-sound-build.log`, `logs/escape-room-mechanism-sound-clippy.log`.
- Аппаратное воспроизведение на реальном аудиоустройстве этим изменением не подтверждено. Параллельные Timeline, физические петли/ограничения и визуальное прохождение квест-комнаты остаются отдельными задачами.

## Актуализация 14.12.2026: параллельные Timeline механизмов

- Добавлен Play-runtime `World.mechanism_sequence_plays` с независимым fixed-step временем и аккумулятором для каждого активного механизма. `Mechanism.timeline` запускается через `play_mechanism_sequence(owner, rel)` вместо эксклюзивного `play_named_sequence`. Существующий кинематографический транспорт, autoplay и редакторское превью не изменены.
- Все назначенные сцене `.geseq` и их authored `take` используются напрямую, без копирования треков, изменения форматов ассетов, хардкода Entity ID или путей. Применяются существующие треки Transform/Property, события и Animator cues. Объекты и свойства с общими целями разрешаются детерминированным порядком запуска (последний активированный перекрывает предыдущий).
- Повторная активация одного владельца перезапускает только его Timeline, не сбрасывая остальные. `sequence_update` обновляет механизмы даже при отсутствии, завершении, паузе или ручной остановке главного кинематографического Timeline. По завершении каждого независимого Timeline публикуется отдельное `sequence-finished:<rel>`; все задания очищаются при Stop Play.
- Чтобы механизм не перехватывал камеру игрока, проверка перед расходованием инвентаря и одноразового взаимодействия отклоняет Camera, CameraCut, CameraShake, а также Transform/Property/Anim, направленные на CameraNode. Для кинематографических треков остаётся штатный `play_named_sequence`.
- Проверки через Desktop Commander: `cargo check --locked -p graphon_app --jobs 4` — `CHECK_EXIT:0`; `cargo test --locked -p graphon_app --lib world::sequence::tests --jobs 4 -- --test-threads=1` — **56/56**; `escape_mechanism_` — **11/11**; `escape_inventory_` — **5/5**; `manual_sequence_isolated_` — **1/1**, все коды 0.
- `cargo build --locked -p graphon_app --jobs 4` — `BUILD_EXIT:0`, `cargo clippy --locked -p graphon_app --lib --jobs 4` — `CLIPPY_EXIT:0`. Логи: `logs/escape-room-mechanism-parallel-sequences-build.log`, `logs/escape-room-mechanism-parallel-sequences-clippy.log`. Существующие предупреждения несвязанных модулей остались.
- Физические петли/ограничения, реальный визуальный GPU Play E2E и аппаратный звук не подтверждены этой проверкой.

## Загрузка в процессе открытия двери

Полное сохранение Play включает прогресс независимых Timeline механизмов.
Проверка `escape_room_asset_playthrough` разделяет ввод кода, запуск двери,
продолжение движения и загрузку финала между четырьмя процессами.
Кинематографический проигрыватель при открытии двери остаётся выключенным.

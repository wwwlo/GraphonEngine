# Escape Room — аудит редактора и интеграции

Рабочая ветка: `feature/escape-room-editor-20261213`.
Все игровые предметы и правила должны настраиваться данными проекта, без идентификаторов сцен и кодов замков в исходниках.

## Состояние на 15 декабря 2026 года

Рабочий пример и команды приёмки описаны в [Релейной](ESCAPE_ROOM.md).
Записи за 13–14 декабря ниже сохраняют ход разработки. Ограничения в этих
записях относятся к дате соответствующей проверки.

| Этап | Результат | Проверка или точка входа |
|---|---|---|
| 1. Аудит | Сопоставлены Inspector, Play, физика, анимация, UI, сохранения и Prefab | [Исходный аудит](ESCAPE_ROOM_EDITOR.md), world/mechanism.rs, world/sequence.rs |
| 2. Схемы | Пользовательские компоненты, вложенные ссылки, Undo/Redo | schema_round_trip_maintains_user_components_and_typed_references, gameplay_schema_component_edit_is_undoable |
| 3. Взаимодействия | Action Map, луч, заслонение, условия, отказ, одноразовые действия и экранная подсказка | world/interaction.rs, input/vehicle_test.geim |
| 4. Головоломки | Визуальный Behavior Graph задаёт порядок ввода, сброс, сравнение и объединение флагов | escape_exit.geb, ошибочный и правильный ввод в Play |
| 5. Инвентарь | Транзакции предметов и выбор карты через GridView | escape_inventory_*, escape_bag.gui |
| 6. Осмотр | Плавный вход, вращение, масштаб, точки интереса, заметка и выход по действию | escape_inspect_*, Inspect.gcs |
| 7. Механизмы | Animator, звук, независимые Timeline, динамическая створка с Revolute и кинематический шлюз | escape_mechanism_*, world/sequence.rs, луч через открытый проём |
| 8. Игровой UI | Canvas, привязки, экранный ввод, фокус Tab, словари ru и en | escape_status.gui, escape_bag.gui, ui/loc |
| 9. Сохранения | Прогресс комнаты, курсор панели, восстановление коллекции и движения двери | escape_room_asset_playthrough, validate_escape_room.ps1 |
| 10. Диагностика | Проверка схем и ссылок, граф Mermaid, трасса событий, защита операций инвентаря и записи игровых свойств в Edit | gameplay_audit, фильтры Outliner, RUST_LOG=gameplay=trace |
| 11. Prefab | 11 шаблонов. Локальные изменения отдельных свойств переживают обновление исходного шаблона | escape_room_templates_round_trip_with_registered_schemas, gameplay_component_ges_world_prefab_patch_round_trip |
| 12. Приёмка | Релейная с картой доступа, кодом, двумя реле и подъёмным шлюзом | assets/scenes/escape_room.ges, сценарий приёмки |

## Приёмка 17.12.2026 — Local Commander

- Автоматическая приёмка `scripts/validate_escape_room.ps1 -SkipBuild` успешно завершилась (`exit 0`). Последние артефакты: `artifacts/escape-room-20261217-140637`. Четыре прохода `escape_room_asset_playthrough`, четыре GPU smoke-кадра, загрузка `opening.gesave`, восстановление и автосохранение в двух процессах Debug Player на Vulkan/RTX 4070 Ti проверены скриптом.
- `cargo fmt --all -- --check`, `git diff --check`, `cargo check --locked --workspace --jobs 16`, `cargo build --locked --workspace --jobs 8`: успешно. Полный `cargo test --locked --workspace --jobs 8 --no-fail-fast -- --test-threads=4`: **3686 passed, 0 failed, 75 ignored**. Журналы находятся в `logs/escape-room-*20261217*.log`.
- Скрипт приёмки исправлен для Windows PowerShell 5.1: предупреждения Vulkan из `stderr` не прерывают smoke-тест; `project.gproj` и `player.cfg` записываются UTF-8 без BOM, поэтому Player использует заданную сцену и настройки сохранений.
- Регрессионные исправления: счётчик узлов Behavior Graph приведён к фактическому составу (151); кнопки сохранения карты ввода и добавления поверхности остаются видимыми при длинных списках; headless-проверка «Сохранения» использует ограниченную тестовую фикстуру тегов; тест GPU ABI проверяет 8 байт для FP16 и 16 байт для FP32 `weights`.
- Границы автоматической приёмки: ручное создание второй комнаты в Editor UI, физический геймпад, прослушивание звука и реальная поставка через Build Pipeline не проверялись. Они не должны считаться закрытыми только по результатам этих тестов.

## Приёмка 15.12.2026

Этап 9 закрыт. В каталоге `artifacts/escape-room-20261215-144923`
сохранены четыре кадра 1280×720, файлы .gesave, граф зависимостей room.mmd
и логи двух запусков Debug player.exe (окно 960×540, Vulkan, RTX 4070 Ti).
Для повторения запустите `pwsh -File scripts/validate_escape_room.ps1`.
Каждый прогон создаёт свой каталог.

- Четыре процесса теста прошли комнату. После загрузки открытой панели
  курсор свободен, заголовок и выбранная карта восстановлены. Проверены
  смена языка, фокус Tab и клики при 960×540. Повреждённые часы Timeline
  отклоняются. После открытия физическое тело шлюза поднято и луч проходит.
- В первом запуске player.exe загружен opening.gesave с незавершённой
  Timeline. После штатного закрытия окна в autosave.gesave установлен
  флаг complete. Второй процесс загрузил autosave.gesave. Оба результата
  содержат complete=true и не содержат активного движения двери.
- Ранее сохранённая панель с материализованными строками GridView также
  загружена в player_smoke. Строки теперь создаются один раз из коллекции.
- gameplay_audit завершился с кодом 0 на комнате и кодом 1 на копии с
  повреждёнными ссылками и действиями. Выдано 11 диагностик.
- Прошли 175 выбранных тестов graphon_app, 172 теста graphon_ui, 199
  graphon_behavior, 51 graphon_audio и проверка шарнира graphon_physics.
  По одному тесту в behavior и audio помечены ignored. Сборка Debug
  и Clippy библиотек app/ui и двух проверочных bin завершились с предупреждениями.
- Ввод подан программно. Не проверялись физический геймпад, прослушивание
  звука, создание комнаты с нуля мышью и поставка через упаковщик игры.
  Полный запуск всех тестов workspace не выполнялся.

## Контракт текущей интеграции

- Объект-хранилище: `ItemContainer` с `capacity`, `items`, `selected`. Состояние принадлежит игровому миру, не UI. `ui_owner` и `ui_*_property` задают необязательную проекцию в Typed ViewModel.
- Подбираемый объект: `Interactable.kind = Pickup`, `Pickup.item`, `Pickup.quantity` и необязательный `InventoryItem.max_stack`. `Pickup.inventory_owner = 0` означает персонажа, который взаимодействует; другое значение выбирается через Entity Picker. `auto_select` выбирает предмет, только когда активного ещё нет.
- Замок с ключом: `Interactable.kind = Use`, `Lock.key_item`, `Lock.inventory_owner`, `Lock.consume_key`. Проверяется выбранный предмет; ошибочная попытка не открывает замок и не расходует ключ.
- `Lock` без корректного `key_item` не обрабатывается автоматически: его `code` и другие условия остаются в Behavior Graph.
- `Interactable.require_var` выполняется до изменения инвентаря. События `pickup_event`, `unlock_event` и `denied_event` определяются автором проекта. При неуспехе не отправляются события успеха и не расходуется one-shot.
- Все предметы задаются `GesRef`, названия/пути, коды и Entity ID конкретной сцены в runtime отсутствуют.
- `Interactable.kind = Inspect` + `Inspect.gcs` активирует инспекцию в Play; камера и начальная дистанция могут задаваться Entity-ссылкой `camera` либо текущей камерой. Hotspots задаются списком Entity references. При ошибке конфигурации состояние не меняется, а действия и события успеха не исполняются. Без `Inspect` сохраняется прежнее событие `interaction-inspect` для авторского Behavior Graph.
- Сессионная камера Inspect не переписывает активный CameraNode/`.ges`, на выходе/Stop восстанавливается исходная камера. В игровую Input Action Map добавлены переопределяемые `inspect_*` actions, события `inspect-begin`/`inspect-hotspot`/`inspect-end` и проектные дополнительные события.

## Архив проверок за 13–14 декабря 2026 года

- Реализован общий контракт `BgHost` для `inventory_pickup_component`, `inventory_combine_component`, `inventory_unlock_component` с недеструктивным выходом ошибки при неподдерживаемом host.
- В реестре `Behavior Graph` зарегистрированы `inventory-add`, `inventory-remove`, `inventory-has`, `inventory-select`, `inventory-use`, `inventory-transfer`, `inventory-pickup`, `inventory-combine`, `inventory-unlock`. Источник предмета задаётся `Pickup.item`/`Pickup.quantity` и `InventoryItem.max_stack`; операция не меняет `Pickup.picked`, если это не `inventory-pickup`. Порты owner/target/destination — Entity references. Выполнение — main thread с барьером; ошибки направляются в отдельный exec-порт, `inventory-has` дополнительно различает «Есть» и «Нет».
- `cargo check --locked -p graphon_app --jobs 4` — успешно.
- `cargo test --locked -p graphon_app --lib escape_inventory_ --jobs 4 -- --test-threads=1` — 3 теста пройдены, 0 ошибок.
- Тест `save_preserves_typed_inventory_and_legacy_compatibility` — 1 пройден.
- Тест `inventory_nodes_registered_with_serial_world_access_and_error_paths` — 1 пройден (предыдущий коммит; повторная проверка расширенного реестра выполняется отдельно).
- `cargo test --locked -p graphon_app --lib escape_inventory_ --jobs 4 -- --test-threads=1` — 4 теста пройдены, exit code 0; в том числе `escape_inventory_graph_commands_share_transactional_world_state`. Первая компиляция завершила тесты, но служебная операция зависла после вывода `ok`; повторный запуск с тем же `target` подтвердил успешный код завершения.
- `cargo test --locked -p graphon_app --lib inventory_nodes_registered --jobs 4 -- --test-threads=1` — 1 тест пройден, exit code 0.
- `cargo test --locked -p graphon_app --lib registry_core_plus_domain_count --jobs 4 -- --test-threads=1` — 1 тест пройден, exit code 0; учтены `gameplay_defs` и `inventory_defs`.
- `cargo build --locked -p graphon_app --jobs 4` — полная Debug-сборка `graphon_app` и всех бинарных целей успешна, exit code 0; после первичной компиляции повтор из существующего `target` подтвердил успешное завершение. Существующие предупреждения Rust не блокируют сборку.
- Первое тестовое построение не успело завершиться до лимита Desktop Commander, повторная команда на том же кэше успешно выполнила 3 теста.
### Этап 6: Inspect Mode — подтверждено кодом и тестами

- Добавлен `world/inspect.rs` с Play-only `InspectSession`. `Interactable.kind = Inspect` использует `Inspect.gcs`, перемещение по лучу и единую систему событий; при отсутствии Inspect-компонента сохранена совместимость с прежними `interaction-inspect` событиями.
- Камера вращается вокруг существующей сцены с настраиваемыми yaw/pitch/roll, ограничениями, zoom и Hotspots. Ввод через восемь actions `.geim` с возможностью переопределения; не требуется писать коды предметов, ID и клавиши в игровую логику.
- При выходе и `Stop Play` сессионная камера восстанавливается; `sync_play_camera_to_node` не переносит transient-орбиту в CameraNode сцены. Некорректные ссылки/диапазоны/exit action отклоняются атомарно; выключенный во время осмотра hotspot не активируется.
- `cargo check --locked -p graphon_app --jobs 4` — успешно после интеграции и последующих исправлений (exit code 0).
- `cargo test --locked -p graphon_app --lib escape_inspect_ --jobs 4 -- --test-threads=1` — **6 пройдено, 0 ошибок, exit code 0** (повторная команда по кэшу после долгой линковки).
- `input_map::tests::inspect_actions_use_input_map_and_are_rebindable` и `input_map::tests::default_map_matches_legacy_actions` — оба пройдены, exit code 0.
- Регрессии: `interactable_respects_occlusion_range_and_press_edge` и `interaction_kind_events_and_condition_gate_keep_one_shot_atomic` — обе пройдены, exit code 0.
- `schema_round_trip_maintains_user_components_and_typed_references` — 1 тест пройден, exit code 0.
- `cargo build --locked -p graphon_app --jobs 4` — **полная Debug-сборка всех целей `graphon_app` успешна, exit code 0**. После первичного вывода `Finished dev profile` служебная операция Desktop Commander не освободила workspace; повторный запуск из того же `target` подтвердил код 0. Rust-предупреждения существующих модулей не блокируют сборку.
- Отдельное визуальное тестирование GPU, пользовательская `.ges` комната и полный Inspect UI пока не подтверждены; механизмы частично реализованы, см. этап 7.

### Этап 7: механизмы и Timeline — частично

- `Mechanism.gcs` расширен полями `active_state`, `state`, `activated`, `repeatable`; значения редактируются универсальным Inspector и хранятся в `gameplay` сцены. При входе в Play пустое состояние инициализируется из `initial_state`, уже заданное состояние сохраняется.
- `Interactable.kind = Press/Use` с компонентом `Mechanism` проверяет `target` Entity, `timeline` Asset и повторяемость до инвентарного действия. При успехе запускает назначенную сцене `.geseq` через прежний Play-транспорт (UID имеет приоритет над устаревшим путём), устанавливает `state`/`activated` и отправляет авторское `activate_event`. Ошибка не расходует одноразовое взаимодействие.
- `animation` остаётся описательным Asset-полем: отдельное воспроизведение клипа, звук, физические ограничения, несколько независимых одновременно работающих механизмов, полноценная игровая дверь и сохранение с перезапуском приложения пока не подтверждены.
- `cargo check --locked -p graphon_app --jobs 4` — успешно, exit code 0.
- `cargo build --locked -p graphon_app --jobs 4` — полная Debug-сборка приложения и всех бинарных целей успешна; `BUILD_EXIT:0` зафиксирован в выводе команды, полный лог — `logs/escape-room-mechanism-build.log`. После выхода Cargo служебная операция Desktop Commander не освободила workspace; её отменили при отсутствии процесса `cargo.exe`.
- `cargo test --locked -p graphon_app --lib escape_mechanism_ --jobs 4 -- --test-threads=1` — **5 тестов прошли**, exit code 0 (повтор после тяжёлой первичной линковки).
- Регрессии: `interaction_kind_events_and_condition_gate_keep_one_shot_atomic` — **1 тест**, `escape_inventory_` — **4 теста**, оба запуска exit code 0.

- Не подтверждены визуальный E2E выбора предметов в пользовательском UI, отдельная `.ges` тестовая комната и запуск игры с полным прохождением. Двусторонний выбор на уровне World/Typed ViewModel реализован и проверен в следующем подразделе.

### Этап 5: двусторонний выбор инвентаря — 13.12.2026

- События двухсторонней привязки `ItemContainer.ui_owner` / `ui_selected_property` направляются в `World::inventory_select` через `apply_ui_binding_event`. Источник истины — `ItemContainer` в World, а не временный ViewModel.
- Обработка допускает выбор только существующего в контейнере предмета по стабильной идентичности Asset UID/пути. Некорректный тип, отсутствующий предмет и неоднозначная привязка отвергаются без изменения игрового состояния; используется стандартный механизм восстановления UI binding.
- `rustfmt --edition 2021 --check` для `world/inventory.rs`, `world/ui.rs`, `world/tests.rs` — успешно.
- `cargo test --locked -p graphon_app --lib escape_inventory_ --jobs 4 -- --test-threads=1` — **5 тестов прошли**, exit code 0; в том числе новый `escape_inventory_ui_selection_updates_world_and_rejects_unknown_items`.
- `cargo build --locked -p graphon_app --jobs 4` — **полная Debug-сборка успешна**, exit code 0; остались существующие предупреждения несвязанных модулей.
- Визуальный UI-тест на реальном `ListView/GridView`, пользовательская сцена `.ges`, GPU-проверка и сквозной перезапуск `.gesave` этим изменением не подтверждены.

### Этап 7: запуск клипов Animator механизмом — 13.12.2026

- `Mechanism.animation` — необязательная ссылка на `.gean`; `animation_clip` — имя либо тег клипа (без ссылки на набор можно выбирать встроенный клип меша); `animation_fade` — длительность перехода 0–10 с. Новые поля редактируются существующим `.gcs` Inspector, без отдельных настроек в Rust под конкретный предмет.
- `Mechanism.target` определяет объект с Animator; без отдельной цели используется сам объект механизма. В Play проверяются Animator, базовый слой, скелет `.gean`, индексы каналов и присутствие клипа в загруженном скине. Ошибки отклоняются до использования предметов, событий успеха, one-shot и изменения `state/activated`.
- Успешная активация использует существующий `World::play_clip`, сохраняет прежний запуск `.geseq` и события Behavior Graph. Новый стек анимаций не создаётся; авторские настройки находятся в `Mechanism.gcs`.
- `cargo check --locked -p graphon_app --jobs 4` — **exit 0**; `rustfmt --edition 2021 --check crates/graphon_app/src/world/mechanism.rs` — **exit 0**.
- `cargo test --locked -p graphon_app --lib escape_mechanism_ --jobs 4 -- --test-threads=1` — **8/8 тестов, exit 0**; `escape_inventory_` — **5/5, exit 0**. Проверены .gean, тег, отсутствующий клип, несовместимый скелет, состояние при отказе и прежний Timeline.
- `cargo build --locked -p graphon_app --jobs 4` — **Debug-сборка всех целей, BUILD_EXIT:0**; лог `logs/escape-room-mechanism-animation-build.log`.
- `cargo clippy --locked -p graphon_app --lib --jobs 4` — **CLIPPY_EXIT:0**; оставлены существующие предупреждения несвязанных модулей, лог `logs/escape-room-mechanism-animation-clippy.log`.
- Ещё не подтверждены звук механизма, физические петли/ограничения, несколько независимых параллельных Timeline, визуальный GPU E2E и полный сценарий квест-комнаты с сохранением после перезапуска.

### Этап 9: дисковый round-trip квестовой комнаты — 13.12.2026

- `World::capture_save` теперь возвращает ошибку, если игровой UI-документ не сериализован. Раньше в этом случае сохранение продолжалось без UI, что могло незаметно потерять прогресс игрока.
- Интеграционный тест `escape_room_disk_save_restores_pickup_lock_and_mechanism` проверяет полный цикл: подобранный ключ, открытый замок, завершённый механизм и время прохождения записываются в настоящий файл `.gesave`, читаются `SaveFile::load` и применяются к новому `World`. Повторный подбор/активация отклоняются; некорректный заголовок сейва не меняет текущее состояние.
- `cargo test --locked -p graphon_app --lib escape_room_disk_save_restores_pickup_lock_and_mechanism --jobs 4 -- --test-threads=1` — **1/1 тест, exit code 0** (13.12.2026). Перед запуском применён `rustfmt --edition 2021` к `save_data.rs`.
- Регрессии: `escape_inventory_` — **5/5**, `escape_mechanism_` — **8/8**, `save_preserves_typed_inventory_and_legacy_compatibility` и `save_round_trip_preserves_state` — **2/2**; все exit code 0.
- `rustfmt --edition 2021 --check crates/graphon_app/src/world/save_data.rs` — exit 0. `cargo build --locked -p graphon_app --jobs 4` — **BUILD_EXIT=0**; `cargo clippy --locked -p graphon_app --lib --jobs 4` — **CLIPPY_EXIT=0**. После вывода обоих успешных кодов процессов Cargo уже не было, но Local Commander сохранил фиктивное состояние running; задание было освобождено через отмену служебной операции. Предупреждения в существующих модулях остались.
- Это проверка игровой модели без GPU. Сквозной тест настоящего пользовательского UI, перезапуск самостоятельного процесса игры и визуальный end-to-end всё ещё требуются; весь этап 9 пока не закрыт.

## Проверки

`cargo fmt -p graphon_app`

`cargo check --locked -p graphon_app --jobs 4`

`cargo test --locked -p graphon_app escape_inventory_ --jobs 4 -- --test-threads=1`

Статус выполнения команд фиксируется в отчёте только по фактическим результатам. Наличие кода и тестов не означает подтверждённой сквозной готовности.

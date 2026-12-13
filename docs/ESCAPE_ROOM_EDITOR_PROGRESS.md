# Escape Room — аудит редактора и интеграции

Рабочая ветка: `feature/escape-room-editor-20261213`.
Все игровые предметы и правила должны настраиваться данными проекта, без идентификаторов сцен и кодов замков в исходниках.

## Матрица реализации

| Этап | Результат аудита | Точки интеграции |
| --- | --- | --- |
| 1. Аудит | Частично: проверены взаимодействия, схемы компонентов, инвентарь, события графов; комплексный аудит анимации и Timeline не завершён | `world/interaction.rs`, `scene/gameplay_components.rs`, `behavior_graph/interaction_nodes.rs` |
| 2. Схемы компонентов | Базовая регистрация `.gcs`, типизированные свойства и генерация Inspector существуют; проверка пользовательских компонентов и Undo/Redo остаётся отдельной задачей | `editor/inspector/gameplay.rs`, `scene/gameplay_components.rs` |
| 3. Взаимодействия | Типы Press/Pickup/Use/Inspect, Action Map, луч, условие, события; интегрированы Pickup и ключевой Lock | `world/interaction.rs`, `world/inventory.rs` |
| 4. Головоломки | Есть события Interaction и узлы чтения/записи игровых свойств; полный визуальный редактор последовательностей и проверки комбинаций не подтверждён | `behavior_graph/gameplay_nodes.rs`, `behavior_graph/interaction_nodes.rs` |
| 5. Инвентарь | World-owned состояние, транзакционные Add/Remove/Has/Use/Select/Transfer/Combine/Pickup/Unlock, проекция Typed ViewModel и девять соответствующих операций Behavior Graph; игровой UI выбора предметов и его двусторонняя интеграция остаются не подтверждены | `scene/inventory.rs`, `world/inventory.rs` |
| 6. Осмотр предметов | Схема `Inspect.gcs` имеется; полноценный Inspect Mode не подтверждён | `assets/gameplay_components/Inspect.gcs` |
| 7. Механизмы | Схемы Lock/Mechanism существуют; ключевой Lock интегрирован в Interaction, универсальная привязка анимаций/Timeline не проверена | `assets/gameplay_components/` |
| 8. Игровой UI | Поддержка Typed ViewModel имеется; редактор всех видов интерфейса квестов не подтверждён | `graphon_ui`, `UI Editor` |
| 9. Сохранение | Есть `.gesave` и поддержка Typed ViewModel; требуется сквозная проверка с закрытием и повторным запуском приложения | `world/save_data.rs`, `world/tests.rs` |
| 10. Диагностика | Есть диагностика Interaction и типизированных схем; глобальная валидация всех ссылок и граф зависимостей не подтверждены | Inspector, Behavior Graph |
| 11. Prefab | Сериализация игровых компонентов и remap вложенных Entity references предусмотрены; набор настраиваемых шаблонов не проверен | `scene/gameplay_components.rs` |
| 12. Тестовая сцена | Добавлены интеграционные модульные тесты инвентаря/сохранения/ключевого замка; отдельная пользовательская `.ges` квест-комната ещё не подтверждена | `world/tests.rs` |

## Контракт текущей интеграции

- Объект-хранилище: `ItemContainer` с `capacity`, `items`, `selected`. Состояние принадлежит игровому миру, не UI. `ui_owner` и `ui_*_property` задают необязательную проекцию в Typed ViewModel.
- Подбираемый объект: `Interactable.kind = Pickup`, `Pickup.item`, `Pickup.quantity` и необязательный `InventoryItem.max_stack`. `Pickup.inventory_owner = 0` означает персонажа, который взаимодействует; другое значение выбирается через Entity Picker. `auto_select` выбирает предмет, только когда активного ещё нет.
- Замок с ключом: `Interactable.kind = Use`, `Lock.key_item`, `Lock.inventory_owner`, `Lock.consume_key`. Проверяется выбранный предмет; ошибочная попытка не открывает замок и не расходует ключ.
- `Lock` без корректного `key_item` не обрабатывается автоматически: его `code` и другие условия остаются в Behavior Graph.
- `Interactable.require_var` выполняется до изменения инвентаря. События `pickup_event`, `unlock_event` и `denied_event` определяются автором проекта. При неуспехе не отправляются события успеха и не расходуется one-shot.
- Все предметы задаются `GesRef`, названия/пути, коды и Entity ID конкретной сцены в runtime отсутствуют.

## Проверенный прогресс — 13.12.2026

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
- Не подтверждены полноценный игровой UI инвентаря и двусторонняя привязка выбора предметов, отдельная `.ges` тестовая комната и запуск игры с полным прохождением.

## Проверки

`cargo fmt -p graphon_app`

`cargo check --locked -p graphon_app --jobs 4`

`cargo test --locked -p graphon_app escape_inventory_ --jobs 4 -- --test-threads=1`

Статус выполнения команд фиксируется в отчёте только по фактическим результатам. Наличие кода и тестов не означает подтверждённой сквозной готовности.

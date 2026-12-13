# Пользовательские игровые компоненты (.gcs)

GraphonEngine хранит свойства игрового объекта в **типизированной карте данных**, а не в коде конкретной головоломки. Новый компонент описывается схемой `.gcs`; новый Rust-виджет для его свойств не нужен.

## Файлы

- `assets/gameplay_components/*.gcs` — проектные схемы компонентов.
- `scene/gameplay_components.rs` — обработка типов, проверка ограничений и загрузка схем.
- `scene/defs.rs` — `SceneObject.gameplay`, `GesMesh.gameplay`.
- `editor/inspector/gameplay.rs` — автоматически созданные поля Inspector.
- `scene/patch.rs` — локальные Prefab override.
- `world/load.rs`, `scene/convert.rs`, `scene/author.rs` — перенос между `.ges` и игровым миром.
- `world/prefabs.rs` — перенос параметров экземпляра и ремап ссылок на объекты внутри Prefab.

В Inspector выделите объект, откройте «Игровые компоненты», выберите «＋ Добавить компонент» и отредактируйте значения. Кнопка «Обновить схемы .gcs» повторно загружает схемы после изменения файлов. Удаление и изменение компонентов используют существующие ObjectEdits/Undo/Redo.

## Пример определения нового типа

Файл `assets/gameplay_components/PressureSwitch.gcs`:

```yaml
name: PressureSwitch
label: Нажимная плита
description: Типизированные параметры механизма
properties:
  enabled:
    label: Включён
    default: {kind: bool, data: true}
  threshold:
    label: Порог нагрузки
    default: {kind: float, data: 2.5}
    min: 0.0
    max: 100.0
  linked_door:
    label: Управляемый объект
    default: {kind: entity, data: 0}
  feedback:
    label: Событие активации
    default: {kind: string, data: ""}
```

Этот пример лишь описывает данные. Он **не добавляет готовую физическую логику** плиты: события и переходы должны быть подключены через Behavior Graph и универсальные runtime-операции.

## Типы и правила

| Вид `kind` | `data` | Элемент Inspector |
|---|---|---|
| `bool` | `true/false` | Checkbox |
| `int` | целое i64 | DragValue, `min/max` |
| `float` | вещественное f32 | DragValue, `min/max` |
| `string` | строка | TextEdit |
| `vec3` | 3 числа | Три оси |
| `entity` | ID объекта, 0 = не назначен | Выпадающий список именованных объектов |
| `asset` | `{uid, path}` | Типизированная ассетная ссылка |
| `list` | массив типизированных `data` | Повторяемые поля, кнопки добавить/удалить; для добавления требуется `element_default` |

При проверке сериализации числа должны быть конечными, min ≤ max, тип значения должен соответствовать полю схемы. Схема может расширяться новыми полями: их отсутствие в ранее сохранённом объекте допускается и Inspector показывает значение по умолчанию. Неизвестные свойства/имена компонентов не удаляются, если их схема временно отсутствует.

## Предустановленные схемы

`Pickup`, `Usable`, `Inspect`, `InventoryItem`, `ItemContainer`, `Lock`, `Mechanism`, `PuzzleState`, `PuzzleCondition`. Это универсальные **конфигурационные компоненты**, а не жёсткие типы игровых предметов. Конкретный код замка, ассет ключа и Entity ID задаются данными конкретной сцены.

## Prefab и сохранение

При создании Prefab и сохранении `.ges` поля `gameplay` копируются и сериализуются. `diff_object` формирует локальный `gameplay` override только при изменении карты. При создании экземпляра Prefab внутренние `entity` ссылки (включая вложенные списки) меняются с шаблонных ID на реальные ID экземпляра. Внешние ссылки остаются неизменными.

Поля отсутствуют в старых `.ges`, где компонент не используется (`serde(default)` и `skip_serializing_if`).

## Текущая граница

Это **система авторских данных и Inspector**, но не реализация игровой семантики Pickup/Lock/Inventory/Mechanism. Для завершения Escape Room понадобятся универсальные операции чтения/записи этих полей из Behavior Graph, правила инвентаря, применение предметов, камеры осмотра, генераторы механизмов, диагностика и полноценный интеграционный тест квест-комнаты. Не следует считать существование схемы `Lock.gcs` работающим кодовым замком.

## Автоматические тесты

- `schema_round_trip_maintains_user_components_and_typed_references`
- `new_schema_field_does_not_invalidate_old_component`
- `prefab_entity_remap_preserves_external_refs_and_nested_lists`
- `gameplay_component_ges_world_prefab_patch_round_trip`
- `gameplay_schema_component_edit_is_undoable`

Тесты проверяют перенос данных, проверку типов и диапазонов, ремап, патчи и Undo/Redo; интерфейсные End-to-End тесты и аппаратный GPU smoke требуют отдельной проверки.

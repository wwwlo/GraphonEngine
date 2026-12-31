# Unity-style .gcs — план реализации GraphonEngine

**Цель:** поведение определяет открытые поля компонента, Inspector строит форму автоматически, объект хранит индивидуальные значения, общий data asset можно назначить нескольким объектам. Адаптация MonoBehaviour/SerializeField/ScriptableObject к .geb и .gcs, не внедрение C# runtime.

**Архитектура:** .geb — поведение и декларации экспортируемых переменных; связанный .gcs — тип компонента и ссылка UID/path; .ges/.gesp — идентичность экземпляра и локальные значения; .gcp — общий типизированный набор значений. Старые ручные .gcs data-only и независимые .geb совместимы. Граф компонента исполняется через существующий PlayBg, не через второй scheduler.

## Ограничения
- Master e0eec0fa, без worktree; Debug only, target/debug/graphon_app.exe. Коммит/push только по отдельной команде. Сцены/профайлер/editor_settings защищены.
- Только явно экспортированные переменные, BgValue — канонический тип и стартовое значение. Не писать дубликат схемы вручную; отсутствие поля в старом .geb не меняет его работу.
- UID и local instance identity не зависят от отображаемых имён. Миграция форматов аддитивна; незнакомые значения остаются сохранёнными, неправильный UID, тип или schema не разрешаются произвольно.
- Общие .gcp данные не копируются в каждую сцену; default → shared profile → local override. Не разрешать ссылкам на конкретные scene entity жить в общем asset. Старые data-only .gcs сохраняют старую семантику.
- A-Life pending/suspended владеет checkpoint; несовместимый runtime change отказывается, не создаёт дубликат. Никаких покадровых scan всего World для registry; реестр загружен/инвалидируется при изменении ассетов.
- Проверка egui реальными pointer events, narrow dock/floating, Undo/Redo, load/save, asset rename/UID, hot reload и packaged dependencies.

## Задачи
1. [x] Behavior Graph: BgComponentField {label, tooltip, min, max, formerly}, map component_fields; сериализация, редактор checkbox «В компоненте», атрибуты, rename/delete, undo, explicit create .gcs from graph.
2. [x] Schema: GameplaySchema::from_behavior_graph / bound_behavior / diagnostic / resolved_fields; linked behavior: GesRef; resolver verify actual .geb UID, keep legacy schemas, stale/missing diagnostics; aliases migrate without losing unknown values; default + type validation.
3. [x] Runtime: generated .gcs component executes bound graph under existing stable schema slot ID; independent params/lifecycle, old graph slots unchanged; initial Play, dirty enable, remove, scene/prefab, hot reload/schema changes, save/restore and A-Life ownership.
4. [x] Profile data: .gcp with stable schema link + typed values, reference in sparse ComponentMetadata, independent overrides, missing/mismatch diagnostics, profile update applied to linked component parameters safely, reject nonzero scene entity references, serialization and ref remap.
5. [x] Inspector: auto-generated fields only under linked component, labels/tooltips/range, select/create shared .gcp, reset local override to inherited value, diagnostics, graph open, Undo/Redo and no idle mutation.
6. [x] Asset Browser/build: .gcs and .gcp asset kinds, UID metadata, search, create, open/edit, safe reference handling, change invalidation and packaging dependency graph (.geb and shared assets).
7. [x] Tests: baseline → RED → implementation → GREEN; targeted source tests and all-targets cargo check; app suite, graphon_behavior, scene / prefab / serialization / asset tests; independent review and final Debug build, native acceptance. Record old failures rather than hiding them, compare protected hashes.

## Приёмка
A graph with public speed/label/entity and private counter: generate .gcs, Add Component to object, Inspector shows only the exposed fields, save and reopen keep local data and UID; two instances have independent runtime values. Assign same .gcp to two objects, profile default update visible unless overridden, resetting override returns inheritance. Graph rename and old serialized field names handled without data loss. Missing .geb/profile or wrong UID reports reason and doesn't execute wrong code. Disable/Remove/Undo/Redo/prefab clone and play snapshot work. Build copies required asset dependencies rather than silently dropping generated logic.
Функциональная приёмка завершена. Все целевые тесты GREEN, Debug установлен, один прежний тест foliage остаётся не зелёным. Ограничения, команды и результаты — docs/UNITY_STYLE_GCS.md. Коммит/push не выполнялись.
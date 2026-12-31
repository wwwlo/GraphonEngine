# GraphonEngine — Object Component System: план реализации

> **Для исполнителей:** superpowers:subagent-driven-development или superpowers:executing-plans. Выполнять задачи по очереди внутри master; сначала RED, затем GREEN и ревью. Чекбоксы отражают фактическое выполнение. Коммит и push только по отдельной команде владельца.

**Цель:** объединить «Поведение» и «Звук» в расширяемую компонентную систему объектов по образцу Unity (Add Component) и UNIGINE (наследуемые свойства и профили), сохранив существующий runtime.

**Архитектура:** типизированные данные остаются в текущей модели сцен; общий реестр описывает встроенные и пользовательские компоненты, а редактор обращается к ним через единый API. AudioSource использует уже существующий AudioEmitter; физические поверхности и звук шагов разделяются на профиль, привязку поверхности и эмиттер персонажа. Не переписывать движок в ECS ради изменения инспектора.

**Стек:** Rust, serde/YAML, egui 0.36, существующие graphon_audio, Behavior Graph (.geb), пользовательские схемы (.gcs), .ges/.gesp и проект .gproj.

**Проектное решение (предлагается к утверждению):** аддитивная эволюция существующих структур и транзакций, а не новый формат сцены или второй граф компонентов. Unity-подход отвечает за UX и lifecycle, UNIGINE-подход — за разделяемые наследуемые профили. Гибрид предпочтительнее полноценной замены WorldObject: меньше риска для префабов, скриптов, сериализации и производительности. В первой версии рендер, трансформ, LOD и физические тела не переносить в новую систему хранения; добавить их в общий UX можно позднее.

## Текущее состояние (проверено по master)
- `crates/graphon_app/src/scene/defs.rs`: SceneObject/GesMesh уже имеют interactable: Option<Interactable>, gameplay: GameplayComponents, footsteps: Option<FootstepRig>, sound_surfaces: SurfaceBindings. Связи .geb и параметры уже поддерживаются.
- `scene/gameplay_components.rs`: типизированные GameplayValue, GameplaySchema и GameplayComponents (BTreeMap), проверка полей, remap ссылок префабов.
- `editor/inspector/object.rs`: behavior_object_ui, footsteps_section_ui; `object_material.rs`: script_behaviors_section; `gameplay.rs`: gameplay_components_section_ui. Это три существующих редактора, которые нужно переиспользовать.
- `world/interaction.rs`: фактическая диспетчеризация взаимодействия. `world/footsteps.rs`: события анимации, обнаружение шага, звук по поверхности.
- `world.rs`: AudioEmitter уже имеет стабильный id, parent, локальный и мировой трансформ, buffer, bus, gain/pitch, looping, attenuation, reverb/echo, occlusion. Это самостоятельная сцена-entity, не нужно создавать вторую аудиосистему.
- `project.rs`: SurfaceDefinition с name и наборами walk/run/land; SurfaceBindings используются в SceneObject/GesMesh. Сейчас выбор по имени/индексу submesh и Vertex Paint RGBA.
- `world/prefabs/property.rs`: уже поддержаны sound_surfaces, footsteps, interactable, gameplay, behavior_graph. Не ломать существующие пути override и Apply/Revert.

## Ограничения
- Master, без новых worktree, Debug; итоговый бинарник target/debug/graphon_app.exe. Не трогать незакоммиченные правки других задач, пользовательские сцены, камеры, настройки, profiler_history.csv.
- Совместимость со старыми .ges, .gesp, .gcs, .geb, .gproj: без обязательной массовой миграции, без генерации новых UID из-за простого открытия/сохранения, без двойного исполнения или потери неизвестных полей компонентов.
- Источник истины для каждого компонента один. Новые поля сериализуются с безопасным default; инстансы префабов сохраняют локальные override.
- Ленивая обработка изменений, Undo/Redo одной транзакцией; без покадрового пересоздания ObjectEdits/реестров/схем. Сохранять текущую виртуализацию и таймеры инспектора.
- UI редактировать с egui-layout-guard, тестировать окна в dock и floating, узкие панели и много объектов. Без установки новых библиотек, пока не доказана необходимость.

## Целевой UX
```
Параметры объекта
  Общие | Геометрия | Материал | Анимация | Компоненты | Физика
  [ + Добавить компонент ]   🔍
    [✓] Взаимодействие          ⋮
           Тип, дистанция, действие, подсказка, условия
    [✓] Behavior Graph          ⋮
           .geb, параметры
    [✓] Audio Source            ⋮
           клип, шина, громкость, 3D, loop, затухание
    [✓] Surface Binding         ⋮
           профиль, submesh, Vertex Paint
    [✓] Footstep Emitter        ⋮
           кости, скорость, длина шага
    [✓] InventoryItem (.gcs)     ⋮
           поля пользовательской схемы
```
Вкладки «Поведение» и «Звук» на переходном этапе показывают связанные компоненты как фильтры, а не второй независимый редактор. Общий список отображает только добавленные компоненты. Статический меш не выводит пустой риг шагов. Меню компонента: включить/отключить, Reset, Copy/Paste Values, удалить; Apply/Revert для префабов. Уникальные типы не дублируются; .geb и AudioSource допускают несколько экземпляров с собственной идентичностью. При добавлении через мультивыделение — одна undo-транзакция.

## Review Focus
1. Старая сцена + prefab variant: идентификатор, ссылка, значения и фактические события совпадают; повторное открытие не запускает миграцию повторно.
2. Удалённая .gcs/.geb, отсутствующий клип, потерянный профиль — данные сохраняются, диагностика видна, нет паники.
3. Отключение компонента в Play, повторное включение, удаление и Undo: нет старых обработчиков, повторных событий, висящих голосов.
4. Два префаба из одного asset в разных additive-сценах: правильная область ID, никакой перекрёстной связи.
5. 10000 статических объектов, узкая панель с длинным списком: нет постоянной аллокации или покадрового обхода всех объектов, строки и кнопки доступны.

## P0 — обязательное ядро

### Task 1. Контракт компонентов, идентичность и совместимость
**Файлы:** создать `scene/object_components.rs`; изменить `scene.rs`, `scene/defs.rs`, `scene/gameplay_components.rs` только по необходимости; тесты рядом с модулем.
**Предлагаемые интерфейсы:** ComponentKind (Interactable, BehaviorGraph, AudioSource, SurfaceBinding, FootstepEmitter, GameplaySchema); ComponentKey { owner_id: u64, local_id: u64 }; ComponentDescriptor { stable_kind, multiplicity, prerequisites, category }. Общая функция получения существующих компонент объекта; ключи глобально разрешаются через владельца сцены/инстанса и стабильный ID. Для legacy одиночных компонентов ключ детерминирован; для повторяемых — сохранённый ID, а не индекс списка. Не менять существующие UID ассетов.
- [ ] RED: round_trip_legacy_components: deserialize→serialize→deserialize даёт одинаковые значения/UID, старый файл без списка открывается; duplicate_singleton_rejected; repeated_graph_slots_have_stable_keys; missing_schema_retains_fields. Сохранить исходные fixtures без записи в репозиторные сцены.
- [ ] Реализовать реестр built-in + зарегистрированные .gcs, типовые значения, проверку совместимости/зависимостей, стабильную идентичность и missing/unknown статус. Старые поля остаются canonical; если нужно добавить metadata экземпляров, она не должна дублировать данные поля.
- [ ] GREEN: тесты обоих форматов и транзакций. Проверить сцены без компонентов, несколько .geb, неизвестные поля, отсутствие схем.
**Результат:** единый контракт и безопасное чтение старых данных.

### Task 2. Add Component и общий Inspector
**Файлы:** `editor/inspector/object.rs`, `object_material.rs`, `gameplay.rs`, новый `editor/inspector/components.rs`, `editor/undo.rs`, prefs категорий только при необходимости.
**Интерфейс:** общий component command (Add / SetEnabled / Remove / Reset / PasteFields), выполняемый существующей транзакцией редактирования. Команда из меню работает с ComponentKey, валидирует до изменения, не модифицирует данные на idle.
- [ ] RED: actual_mouse_add_interactable, remove_undo_preserves_payload, multiselect_add_one_transaction, missing_schema_visible, static_mesh_no_footstep_rig, narrow_component_inspector_layout_guard.
- [ ] Один каталог поиска по встроенным типам и .gcs, карточки с enabled, foldout, меню и DnD .geb/аудиофайлов. Переиспользовать текущие редакторы полей. Видимость и сворачивание не меняют физическое состояние. Выключенный компонент сохраняет параметры; удаление удаляет данные только по явной команде; copy/paste не копирует ID или чужие entity references без проверки.
- [ ] GREEN: dock 336×720, floating 1280×720, длинный список, keyboard Delete только с нужным фокусом; настоящие UI-события, Undo/Redo, сохранение выбранной категории. Сохранить таймеры секций и виртуализацию.

### Task 3. Lifecycle, взаимодействие и Behavior Graph
**Файлы:** `world/interaction.rs`, `world.rs`, runtime существующего Behavior Graph (найти владельца attach/detach на этапе разведки), `behavior_graph/interaction_nodes.rs`, `gameplay_nodes.rs`.
**Контракт:** attach/enable/disable/detach применяются один раз на соответствующее изменение; runtime активен только при enabled и валидном владельце; runtime state не сериализуется.
- [ ] RED: disabled_interactable_does_not_dispatch; one_shot_not_duplicated; multiple_behaviors_toggle_independently; remove_stops_events; undo_and_play_exit_restore_authoring; missing_graph_safe. Сравнить legacy события Press/Pickup/Use/Inspect, условия, input map и override переменных.
- [ ] Инкрементально поддерживать активные компоненты; сохранять существующий порядок и разрешение имён переменных .geb до явного изменения. Без двойного scheduler, без dispatch отключённых компонентов и без полного сканирования World при каждом кадре.
- [ ] GREEN: автоматизированный Play сценарий двери/кнопки и объекта инвентаря, reload графа, исчезновение asset, re-enable/scene switch; одинаковые ожидаемые события legacy и нового UI.

### Task 4. AudioSource на объекте
**Файлы:** `world.rs`, `scene/author.rs`, `scene/convert.rs`, `world/alife_audio.rs`, `editor/inspector/components.rs`, редактор существующих audio emitters, `editor/undo.rs`. `graphon_audio/src/system.rs` менять только для недостающего контракта.
**Контракт:** карточка AudioSource — представление существующего дочернего AudioEmitter с сохранением ID, локального transform и доступности через Hierarchy. Создавать эмиттер только при Add, не при выборе объекта. Дополнительные параметры enabled / play_on_awake / spatial mode вводить с явно проверенным legacy default, а не менять смысл существующего автозапуска.
- [ ] RED: add_source_creates_one_emitter, existing_child_emitter_not_duplicated, two_sources_independent, moving_parent_updates_source, disable_stops_voice, remove_undo_restores_id, missing_clip_no_voice.
- [ ] Клипы, bus, volume/pitch, loop, 2D/3D, play on awake, distance, occlusion, reverb/echo через общий движок звука. Использовать текущие voice limits/virtualization, не создавать отдельное устройство. Preview в Editor отдельный от игрового воспроизведения, остановка при выходе из preview/Play.
- [ ] GREEN: сцена с двумя источниками, перемещение владельца, Play/Pause/Stop, клонирование, отключение, смена сцены, отсутствующий файл. Проверить число логических/физических голосов независимо от слышимого результата.

## P1 — профили и интеграция

### Task 5. SurfaceProfile (UNIGINE-inspired)
**Файлы:** `project.rs`, `scene/defs.rs`, `world/footsteps.rs`, существующее окно проекта «Поверхности»; новый `scene/surface_profiles.rs` при необходимости.
**Контракт:** расширить SurfaceDefinition стабильным persisted ID, необязательным base_profile_id и явными override. SurfaceBinding хранит ссылку на профиль; legacy name поддерживается через детерминированное разрешение/алиас, без переименования или смены ID при открытии. Не привязывать звук к имени .gmat. Профиль задаёт walk/run/land, impact, friction/restitution как отдельные опциональные значения; физический override применяется только явно, старые параметры rigid body не подменять.
- [ ] RED: rename_preserves_binding; base_override_inheritance; cycle_rejected; duplicate_name_ambiguous; missing_profile_fallback; legacy_surface_catalog_parity; submesh_vertex_precedence.
- [ ] Расширить каталог профилей в .gproj (не вводить лишний новый asset-формат в P1). Импорт/копирование профилей; редактирование базы и override; обнаружение циклов; версия кэша меняется только при правке. Legacy display name остаётся читаемым, UID служит идентичностью; сбой ссылки не выбирает произвольный профиль. Сохранить фактический старый приоритет выбора по Vertex Paint, имени/индексу и default; зафиксировать его тестом перед рефакторингом.
- [ ] GREEN: дерево наследования Concrete/WetConcrete, Grass, Metal; переименование, удаление базы, prefab и копирование, звук по submesh/vertex. Проверить физический паритет при отсутствии явного physics override; при включении проверить коэффициенты и fallback.

### Task 6. FootstepEmitter и SurfaceBinding
**Файлы:** `world/footsteps.rs`, `scene/defs.rs`, `editor/inspector/object.rs`, `components.rs`; `project.rs` для общих лимитов.
**Контракт:** FootstepEmitter — компонент движущегося объекта, SurfaceBinding — компонент поверхности (например пол). Не показывать настройки костей у поверхности без FootstepEmitter. Анимационный trigger имеет приоритет; существующий stride/fixed-step fallback не должен дублировать событие. Использовать уже существующий FootstepRig и SurfaceBindings.
- [ ] RED: animation_and_stride_one_step; static_floor_no_emitter; surface_transition_picks_correct_clip; stop_disabled_actor; stale_bone_fallback; voice_budget_respected. Проверить walk/run/land, локальный/удалённый персонаж.
- [ ] Объединить два существующих редактора через общий каталог, добавить диагностику несуществующих костей/клипов и тестовое воспроизведение профиля. Оставить текущий лимит дистанции/новых голосов/общих голосов; отключённые компоненты не делают запросы поверхности.
- [ ] GREEN: персонаж с двумя костями на полосах Concrete/Grass/Metal, переходы walk/run/land, реальные события и выбор клипов; отдельный сценарий impact при наличии контактов физики.

### Task 7. Prefab, Variant, Live Reload, копирование и Undo
**Файлы:** `world/prefabs/property.rs`, `materialize.rs`, `propagate.rs`, `scene/gameplay_components.rs`, `scene/patch.rs`, `scene/author.rs`, `editor/prefab_overrides.rs`, `editor/undo.rs`.
- [ ] RED: prefab_two_instances_component_override_isolated; variant_apply_single_field; revert_component_enable; copy_remaps_internal_ids_not_external; additive_scene_owner_collision; missing_asset_round_trip. Тестировать также повторяемые AudioSource/.geb и удаление компонента, а не только scalar override.
- [ ] Расширить текущие property paths и сериализацию структурных изменений; сохранить старые пути без переезда. Remap owner/локальных entity IDs, ссылки ассетов по прежнему UID. Удаление наследованного компонента хранит осознанный override, не удаляет базовый; Apply/Revert поля не перезаписывает соседние параметры. Dirty propagation обновляет только затронутые инстансы. Live reload не трогает неизменившиеся голоса и графы.
- [ ] GREEN: два экземпляра + nested variant, сохранение/загрузка и перезапуск, копирование/вставка, Undo/Redo, смена сцены, циклические зависимости профилей, экспорт игры.

## P2 — приёмка и производительность

### Task 8. Диагностика, A/B и выпуск
**Файлы:** новые тесты `editor/inspector/component_tests.rs` и `world/component_lifecycle_tests.rs`, подходящие существующие profiler/diagnostic модули, тестовые временные fixtures; `docs/OBJECT_COMPONENT_SYSTEM.md`.
- [ ] RED: отсутствие постоянных allocations на idle, O(active/dirty) update, сбор 1/1000/10000 статических объектов, 100/1000 активных; выключенный объект не запускает обработку. Раздельные CPU timers Component registry/Behavior dispatch/Footstep query/Audio gather/Inspector; счётчики активных, dirty, events, missing refs, logical/physical voices.
- [ ] Замеры A/B на одной машине одинаковых сценах, Debug; минимум 300 прогревочных и 1200 измеренных кадров на прогон, ABBA, p50/p95/p99 и количество обработанных компонентов. test_terrain камера 1, 2560×1440, настройки и сцена неизменны. Для audio нагрузочный тест отдельно. Цель: p95 инспектора/runtime без компонентов не хуже baseline более чем на 5% или 0,05 мс (больший порог); не заявлять рост FPS без данных. Сравнить также память и число allocations.
- [ ] Полный app suite, graphon_audio, релевантные prefab/behavior/scene тесты; при известных старых падениях зафиксировать baseline и перепроверить их отдельно. Native Debug smoke, реальные визуальные действия, тесты редактора в dock/floating и сохранение после перезапуска. Проверить protected hashes до/после.
- [ ] Обновить официальный target/debug/graphon_app.exe после прохождения критических тестов. Отчёт: фактические команды/exit codes, число тестов, p95/p99, SHA256 бинарника, ограничения и пути raw artifacts. Коммит/пуш только по команде.

## Порядок выполнения и контроль
- P0: Task 1 → Task 2/3/4 (после стабилизации контракта, изменения общих файлов интегрирует один ответственный).
- P1: Task 5 → Task 6; Task 7 интегрирует результаты P0/P1, затем Task 8.
- Независимую работу можно делегировать GPT-6.2 Astra high по отдельным владельцам файлов, без worktree; один интегратор контролирует общие модули и тесты. После каждого этапа RED/GREEN, review, список изменённых файлов и отсутствие незапрошенных изменений.
- Базовые команды: `cargo fmt --check`, `cargo test -p graphon_app --lib --offline --locked --no-run`, `cargo test -p graphon_audio --lib --offline --locked`. В Windows использовать утверждённый локальный build.cmd при необходимости. App test exe запускать из crates/graphon_app с изолированными APPDATA/LOCALAPPDATA/TEMP. Полный Debug: `cargo build -p graphon_app --offline --locked`. Сначала подтвердить фактические test names/команды по исходникам; не записывать ложный PASS.

**Готовность:** старые игровые сцены/префабы и условия продолжают работать, новые компоненты доступны через одну кнопку, два источника звука независимы, поверхность и шаги разделены, профили наследуются, Undo/Redo и live reload корректны, данные не теряются, профилировщик подтверждает отсутствие значимой регрессии.

## Фактический результат 31.12.2026

P0/P1 реализованы; функциональные проверки, независимое ревью и Debug сборка выполнены. Подробный результат и фактические границы: `docs/OBJECT_COMPONENT_SYSTEM.md`. P2 замеры выполнены (native/CPU ABBA и повторные ABBA), но строгий p95 gate для тысячи одновременно активных графов превышен на 0,0043 мс относительно предельного значения. Не отмечать P2 как полностью зелёный. Полный cargo fmt-check также не зелёный: workspace уже содержит много форматировочных расхождений, глобальное форматирование не запускалось. Коммит и push не выполнялись.
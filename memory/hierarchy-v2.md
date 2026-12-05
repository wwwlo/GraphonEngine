---
name: hierarchy-v2
description: Движковая иерархия v2 (11-16, unc): любой тип — родитель, явный порядок детей, снятие гварда 64 — реализация, решения, ловушки
metadata:
  type: project
---

# Иерархия v2 (parent-child): любой тип — родитель + явный порядок детей

Статус: реализовано 2026-11-16 по одобренному плану, ЗАКОММИЧЕНО 613b92f (feat(world,editor), 27 файлов 1201+/473−, вместе с контентом Ground.gmat roughness 0.7 и test_terrain.ges); 1077 тестов graphon_app --lib зелёные (было 1029 + 48 новых/обновлённых); GUI-смок артефакт artifacts/hierarchy_v2_smoke.png (редактор рендерится, outliner цел). Продолжение [[editor-ui-topic]] (outliner-expansion 11-14 — UI v1.5).

## Что сделано (3 фазы, 21 файл)

**Ф1 ядро**: `world_transform_of` (hierarchy.rs:58) резолвит ВСЕ 9 пулов; 4 хелпера `parent_world_of*/leaf_parent_world_of` снесены → единый `entity_parent_world_of(parent, self_id)`; `recompute_hierarchy` by_id = все 9 пулов (id → позиция плоского списка; порядок коллекции узлов совпадает с базами write-back — резолв/write-back не тронуты); `reparent` — родитель = существующая сущность любого типа (`entity_exists`), цикл-обход через `parent_of_id` с капом total_entities; `detach_leaf_children` → `detach_children_of` (все 9 пулов КАК дети — объекты/пустышки под листом тоже запекаются; чинит забытый fog_volume); гварды 64 сняты → visited-обходы: visible_in_editor, outliner depth_of, gizmo ancestor_ids, descendants_of получил visited-сет (был без защиты — вечный цикл).

**Ф2 порядок**: `HierarchyOrder {roots, by_parent}` (scene/defs.rs, Clone+Debug+Default+PartialEq) — поле `child_order` в SceneData (БЕЗ serde-атрибута — SceneData не сериализуется напрямую!) и в World (рядом isolated; init ТОЛЬКО в from_scene_in). from_ges записывает порядок из вложенности С НОРМАЛИЗАЦИЕЙ: запись делается только если порядок файла ≠ каноническому порядку сборки to_ges (rank: Mesh 0, Group 1, Camera 2, PostVolume 3, FogVolume 4, Light 5, Decal 6, Audio 7, Particles 8, Instance 9) — иначе demo_round_trips (SceneData PartialEq) ломается. to_ges: `apply_hierarchy_order` (стабильная сортировка корней и детей; без записи — порядок сборки). authoring: from_world копирует world.child_order; from_world_subset фильтрует + known-сет расширен на все пулы; аддитив дописывает (id уникальны used-сетом); remove_entities_by_ids чистит. outliner build_tree сортирует по child_order (фолбэк pool-порядок).

**Ф3 UI**: outliner can_host = ЛЮБОЙ тип; дроп по третям строки (верх 34% — НАД, низ — ПОД, середина — ребёнок; линии ACCENT / рамка); drop_target persists от последнего ховера (старое поведение сохранено — frame-reset РЕГРЕССИРОВАЛ бы «дроп на себя = отмена»); `drop_at`: Into→reparent_many; Above/Below → `resolved_child_order(parent)` (view_filter: explicit отфильтрованные + остальные в pool-порядке) → eager-запись в world.child_order + `Command::ChildOrder {parent, before, after}` через `push_multi_edit_with_order` (репарент+порядок одной Batch-записью; apply_child_order — первая в цепочке apply_single; cmd_touches_scene `_=>true` покрывает). Attach-пути на все 9 типов: session.rs attach_anchor_to (тост «лист иерархии» удалён), menus.rs, ribbon.rs (parented через get_entity+parent_of_id); инспектор-комбобоксы камер/поста/тумана → `parent_candidates_ui` (macro cand! — `$name:expr` правило НЕЛЬЗЯ: follow-set expr не допускает `)`); duplicate камеры починен (parent=None + local=сдвинутый мир); multi_edit_of камеры локализует.

## Ловушки реализации

- Python-патч `python -c "..."` в bash ДВОЙНЫХ кавычках съедает `$vec:ident` → макрос превращается в мусор. Патчи с $ — только через Write файла (_patch.py) или Edit tool.
- Нормализация child_order при чтении обязательна: без неё from_ges заполняет by_parent для ВСЕХ родителей → SceneData::PartialEq ломает demo_round_trips и золотые сравнения.
- drop_at: порядок применяется EAGER в мир (команда — только запись истории), иначе resolved_child_order не видит результат; pure-reorder определяется `moved.iter().all(|x| world.parent_of_id(x) == parent)` → edits пустые → push(order) один.
- Тест-ловушки: demo instances[0..] корни могут идти ПОДРЯД — перенос «над соседним» даёт before==after (early return) — брать последний корень; back.lights после round-trip ищутся ПО ID (порядок пулов в файле другой); v2-ассерты в переиспользованных тестах вставлять ПОСЛЕ detach-шага.
- SceneData литералов ~11 — новое поле правится по E0063-списку компилятора (content_scene/from_ges_with_used/from_world/demo/empty/patch-add + тест-фикстуры).

## Открытое

- O(K×N) reparent_many (recompute на каждую сущность) — сознательно не тронуто.
- undo отвязки детей при удалении — по-прежнему нет (pre-existing).
- GUI-драг реордера синтетикой НЕ проверялся (PostMessage не водит egui-пойнтер; поведение покрыто headless drop_at-тестами + стражи строк existing).
- docs/CAMERAS.md и EDITOR_ROADMAP описывают «лист иерархии» — исторические записи этапов, не обновлялись.

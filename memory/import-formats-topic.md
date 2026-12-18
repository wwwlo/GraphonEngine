---
name: import-formats-topic
description: Импорт mesh/skeleton/animation и форматы — устойчивые правила и
  незавершённые работы
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Импорт и форматы

Сжато 2026-11-29; исследовательские и пошаговые блоки удалены.

## Важные инварианты
- `World::replace_with_scene` должен сохранять `AssetDatabase` и render prefs; новое session-поле `World` проверять на поведение при смене сцены.
- glTF metallic-roughness упаковка: G=roughness, B=metallic — каналы не переставлять.
- `.blend` drop auto-export `.gem/.gesk` выполняется рядом с `paint_owner`, ошибка export не роняет import; протухшие `.gem` автоматически не удаляются.
- После smooth-normals/conv-version изменений требуется пересборка и перезапуск редактора; повторный импорт не должен стирать пользовательские `.meta`/import settings.
- Negative scale: `MIN_SCALE=0.01` и guarded TRS decomposition предотвращают NaN; не удалять guards при рефакторинге.
- Runtime/source assets и `.meta` различать; внешний импорт и smoke могут менять mtime/hash без изменения uid.

## Работы: статус и версии (сверять с git)
- Survarium pipeline закоммичен: `scripts/survarium_fbx_to_glb.py` в индексе; `survarium_character_smoke`, character/base assets (983 `.gean`, 69 bones), `survarium_character.ges`. Актуальный `CONV_GEM_VERSION = 10` (`crates/graphon_app/src/asset_ids.rs`).
- `.gem` sibling `.gmat` pickup для spawn/scatter/load; Grass data исправлены, текстуры требуют SPEEDTREE_REIMPORT или ручного PNG copy.
- `.blend` auto GEM export; `World::replace_with_scene`; negative-scale guard.
- glTF parse-once/content-hash skip, COLS collision UCX/UBX/USP (GEM conv 5).
- Smooth normals clustering (conv 8), Blender pivot-at-origin (conv 9); актуальная версия конвертера — 10.

## Навмеш: `_walk` и обмен `.genav` (2026-12-03, `20636f8`)

- Окно «Навмеш» имеет «Импорт…»/«Экспорт…»: импорт валидирует внешний `.genav`, копирует в `assets/nav/` и привязывает к сцене; экспорт пишет копию без смены привязки. `.genav` добавлен в общий фильтр импорта.
- У glTF/GLB/Blend ноды или меша регистронезависимый суффикс `_walk` (включая `Floor_walk_LOD0`) выставляет сохраняемый `nav_source`: геометрия LOD0 идёт в bake даже без Static, но исключается из render, GI, physics, ray/box-selection и кистей.
- Флаг хранится в `.ges/.gesp`, переживает префабы/copy-paste и меняется undoable-чекбоксом инспектора «Навмеш (_walk)». Не превращать его обратно в вычисление только из имени: роль должна переживать переименование и ручную правку.
- Полный workspace suite, build, clippy и navmesh smoke зелёные; review закрыт. Нативные файловые диалоги интерактивно не проверялись. Связано с [[ai-topic]].

## Открыто
- `project.gproj` stale uid после `.meta` regen: self-heal при успешном path fallback не сделан; синхронизировать uid вручную из `.meta`.
- Sponza: scale 0.01 в `.meta` не выставлен — решение пользователя; ~220 МБ duplicate textures от unnamed materials оставлены сознательно.
- Кандидаты import stage18: glTF material textures, KHR_lights_punctual, watcher reimport при изменении ImportSettings.
- Retargeting и общие generated-material remap по имени отсутствуют; не вытирать remap/import настройки повторным импортом.
- `.obj`/`.fbx` не читаются напрямую — нужен внешний Blender/конвертер.

## Внешние ассеты
Для тестов растительности: McGuire San Miguel, Poly Haven CC0 trees, Quaternius Ultimate Nature, Kenney Nature Kit. Megascans/Fab не считать свободными для стороннего движка без отдельной лицензии.

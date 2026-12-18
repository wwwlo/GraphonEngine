---
name: save-system-topic
description: Runtime saves .gesave — архитектура (GESAVE_VERSION=2, секция mods),
  ограничения и защита .meta в тестах
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Runtime saves

Этапы 1–4 закоммичены `35df3b1`,`6a3622c`,`6e58614`,`6c043f3`; формат и player settings — `docs/SAVES.md`.

## Архитектура
- `.gesave` = полный `.ges` content snapshot текущего Play world + runtime sections YAML (`GESAVE_VERSION = 2` в `crates/graphon_app/src/world/save_data.rs`: YAML `version: 2` плюс секция `mods`, future versions отклоняются). Play-spawned entities уже входят в content и не спавнятся повторно.
- Load: parse `.ges`→`World::replace_with_scene`→при активном Play `start_play`→apply runtime. Editor pre-play snapshot не портится, Stop возвращает исходный editor world. Saves вне undo.
- Behavior state ключуется `(entity, graph_uid)`, nodes по file id; per-node `save_local/load_local`, persistent RunGraph рекурсивен. `BgValue` untagged — только self-describing YAML, не bincode.
- Physics: teleport затем velocities (teleport обнуляет скорости). Ragdolls активируются штатно до physics apply. Particles сохраняют time/spawn/rng/state, не живые particles.
- Animators/NLA/machines восстанавливаются без re-enter; machine `exit_seen` использует строковые keys. UI сохраняет мутированный mega-document и invalidate caches.
- Save/load requests дренируются в конце behavior tick. Slot sanitizer ограничивает имя; путь `saves/` под CWD (player `<exe>/data/saves`). Player поддерживает autosave/continue через `PlayerCfg`.
- UI property paths используют точки `element.component.field`; slashes только в canvas element `#id/...`.

## Тестовые ограничения
- Полный save/load behavior graph требует реального `.geb` файла; для unit restore используется `apply_save_bg` с in-memory assignment.
- `apply_save` пересобирает UI/physics/runtime, поэтому отдельные appliers тестируются напрямую.
- `author_object` читает world `instance.transform`, не local; после local mutations нужен hierarchy recompute.

## Защита реальных `.meta` под тестами (`cd0d116`)
- `write_meta_body` под `cfg(test)` не перезаписывает существующие `.meta` внутри repo root; temp trees пишутся как обычно. Отсутствующие meta не глушатся.
- `salvaged_uid` повторяет только read failure 4×5 мс; успешное чтение без uid сразу None. Канонизация путей обязательна из-за CWD tests.
- Два полных app прогона и live editor smoke оставили assets clean. Не ослаблять gate ради удобства теста — регенерация uid ломает scene refs.

## Обновление 2026-12-18
- Формат поднят до `GESAVE_VERSION = 2` (`crates/graphon_app/src/world/save_data.rs`): YAML `version: 2` и секция `mods`; чтение старых файлов сохраняется, будущие версии отклоняются.
- В редакторе появились секция «Сохранения», нода «Перечислить сейвы» и LOAD-меню; в `player.cfg` есть `autosave_on_exit`, `continue_last_save` (`docs/SAVES.md`, 2026-12-16).
- Ограничение: транспорт (fuel, повреждения, winch, прицеп, груз) в сейв не сериализуется.

Связано: [[test-infra-cwd-and-temp]], [[running-editor-dirties-meta]].

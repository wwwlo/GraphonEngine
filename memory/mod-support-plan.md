---
name: mod-support-plan
description: Поддержка loose-модов в GE — реализован runtime-плеер (overlay, load order, uid merge, startup scene, save stamps), редактор/экспорт — следующий этап
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Поддержка модов (реализовано 2026-12-03, закоммичено `b44cf2746`)

Статус: рантайм-плеер (`Mode::Player`) закоммичен `b44cf2746` и описан в
`docs/MODS.md`; редактор/Content Browser/Play, экспорт мода и архивы — не начаты.

## Зафиксированные решения (пользователь)
- Моды: `<exe>/mods/<id>/`, отдельно от read-only `data/`.
- Только loose-файлы; zip/pak не поддерживаются.
- Override — файл целиком по rel-пути; последний мод в `load_order.yaml` побеждает.
- Первый этап — плеер; редактор и экспорт позже.
- Моды — только данные, без DLL/нативного кода.

## Формат
```
<exe>/mods/load_order.yaml
<exe>/mods/<id>/mod.yaml
<exe>/mods/<id>/project.gproj   # опционально, полная замена
<exe>/mods/<id>/uids.map        # нужен для runtime-only
<exe>/mods/<id>/assets/...
```
`load_order.yaml`: `mods: [{id, enabled}]`, порядок = приоритет. Нет файла —
все папки с `mod.yaml` по алфавиту с warning. `mod.yaml`: `id` (совпадает с
папкой), `name`, `version`, `game_version` (информационно), `startup_scene`
(rel от `assets/`), `dependencies`. Отсутствующая зависимость выключает мод
каскадно. `startup_scene` последнего мода приоритетнее `start_scene` проекта.

## Реализация
- `crates/graphon_app/src/asset_mounts.rs`: `AssetMounts` — base + упорядоченные
  `ModMount`; карта `winner rel → path`, конфликты; `resolve_asset` проверяет
  мод **до** базового файла (иначе `data/assets` в CWD перекрыл бы мод);
  `normalize_rel`, `resolve_rel`, global `RwLock`, `install/reset`.
- `crates/graphon_app/src/mods.rs`: `ModManifest`, `LoadOrder`, `ModRuntime`,
  `ModReport`, `ModStamp`; `build_runtime` (pure, для тестов), `init_player`,
  `init_smoke`; `GRAPHON_MODS` override; `merge_uids_into`.
- Проведены через mounts: `gltf::resolve_asset_path` (`.geb/.gsg/.gmat/.geam/...`),
  `SceneData::load`/`load_with_used`, UI `on_disk`/fonts, cursor/validation,
  sky HDRI/fog noise/heightmap, surface audio, prefab templates.
- `AssetRegistry::merge_uids`/`merge_from`: override rel с новым uid добавляет
  новый `uid→rel`, но **базовый `rel→uid` сохраняется**; uid, занятый другим
  rel, не перезаписывается (warning).
- `World::new`: базовый `uids.map` + merge мод-карт, `set_global_uids` до
  загрузки, project path — `mods::project_path()` (но `GRAPHON_PROJECT` выше).
- `app::load_start_scene`: сначала `mods::startup_scene()`.
- `.gesave`: необязательный `mods: [{id, version}]`; расхождение при загрузке —
  только warning, старые сейвы без поля читаются.
- `player_smoke`: `GRAPHON_MODS=<dir>` + база repo `assets/`.
- Документация: `docs/MODS.md`; обновлены ASSETS/BUILD/SAVES/ARCHITECTURE/
  GETTING_STARTED/README.

## Проверено
- `cargo test -p graphon_app --lib` — 1494 passed, 8 ignored (число тестов с тех пор устарело, сверять с git). В промежуточных
  прогонах флакали известные `world::nla::tests::assigned_nla_persists_to_scene`
  и `world::save_data::tests::save_slots_list_latest_delete`; изолированно и на
  повторе зелёные.
- `cargo test -p graphon_app --test mods_overlay` — зелёный (временная установка
  base+mod, `World::new`, uid 10, `startup_scene` мода).
- `cargo build`, `cargo fmt --all -- --check`, clippy all-targets — зелёные.
- Headless smoke `GRAPHON_MODS=... player_smoke`: лог `моды: загружено [m]`,
  override `scenes/demo.ges`, `стартовая сцена мода`, кадр отрендерен.

## Ограничения / дальше
- Редактор моды не монтирует (Content Browser/Play), экспорта мода из UI и менеджера модов нет.
- Нет zip/pak, merge-патчей project.gproj/сцен, code-модов,
  апдейтера/подписей.
- Мод должен поставлять runtime-формы; runtime-only без `uids.map` не
  резолвится. `mods/<id>/project.gproj` — замена целиком, не merge.
- Для override лучше копировать базовый `.meta`/uid, чтобы сейвы и ссылки были
  стабильны.

Ближе к Bethesda/STALKER (loose + load order), чем к UE pak. См.
[[xray-packaging-reference]], [[gameplay-topic]], [[save-system-topic]],
[[multiscene-topic]].

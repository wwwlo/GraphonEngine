---
name: gameplay-topic
description: Gameplay, physics, build/player и audio — текущие контракты, footsteps по поверхностям и открытые дефекты
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Геймплей и системы

Сжато 2026-11-29. Старые планы и дубли завершённых этапов удалены.

## FPS / fixed-step
- FPS controller, fixed-step + render interpolation, LateUpdate camera, moving-platform shear/motion vectors и step-up fix закоммичены `6d954a6`; полный suite на момент записи зелёный. Ручной live-check не выполнен.
- Fixed-step покрыт автотестами инвариантности к render FPS 30/60/120/144 на реальном World+Jolt+Behavior; ручная проверка FPS-сцены не записана.
- Frame и Fixed queues/events разделены; смешанный schedule у одного графа — ошибка. Camera graphs выполняются после physics и читают interpolated target pose; transform setter инвалидирует render cache.
- Previous-local history снимается на каждом fixed step; dynamic bodies используют body previous/current transforms. `PlayRenderCache` даёт prev_model для TAA и не двигается повторным extract; pause держит alpha и нулевую velocity.
- Carrier state не очищать на каждом grounded: он нужен в воздухе; очищать при посадке без carrier. Step-up принимать только реальный `rise > 1e-3 && rise <= step_height+0.02`.
- Тестовая сцена `assets/scenes/FPS_Controler.ges`; player tag обязателен. `GRAPHON_FPS_ASSERT` без `GRAPHON_SCENE` выбирает target_smoke.

## Build / player
- Player читает `data/` рядом с exe, не CWD. Билд использует runtime forms и `data/uids.map`, `.meta` в игровой build не копируются. Delta manifest v2 содержит hashes/sizes; removed files не удаляются автоматически.
- `load-scene` drain происходит после saves; editor scene identity сохраняется для Stop. Не устанавливать глобальный UID OnceLock в тестах.
- Пайплайн сборки — папка, не архив: exe + `OpenAL32.dll` + `data/` loose + `build_manifest.yaml` v2 (FNV, только для инструментария — плеер его не читает) + `patch_<дата>/` (ручная распаковка поверх установки). Только Windows x64; profile release/debug через `GRAPHON_BUILD_DEBUG`; export-профилей, подписи и установщика нет.
- Открыто: единый `.pak` требует FS abstraction (~15 read sites); installer/zip пользователь отклонил («без упаковки»), cross-platform задел «не трогать». Release только по явному запросу. Сравнение с упаковкой X-Ray SoC — [[xray-packaging-reference]]. Подход к модам — loose-overlay, не `.pak`: [[mod-support-plan]].

## Physics / audio / gameplay
- Audio buses — flat named buses, unknown/empty fallback gain 1.0 осознанно. Per-bus VU невозможны через текущий OpenAL API. OGG streaming и raycast occlusion не сделаны.
- Hull GJK raycast по плоской грани исправлен: вход/выход по полупространствам, кеш граней, тесты на центр и ребро (docs/PHYSICS.md).
- Открыто: ragdoll_row 0.92→2.45 мс не подтверждён на той же машине; запись «мёртвый hopper assert `.1` вместо `.0` у `to_euler(YXZ)`» в коде не нашлась — считать не подтверждённой.
- Транспорт вынесен в отдельный файл: [[vehicle-topic]].
- FPS kit за скобками: Health/OnDamage/ApplyDamage, merge templates, subgraphs. Gameplay tags interning/index отложены до профилирования.
- Runtime saves реализованы — старая запись «save-game системы нет» недействительна, см. [[save-system-topic]].
- Behavior tracing и breakpoints/watch реализованы; trace=false не останавливает исполнение графа.

## Character / IK / ragdoll (2026-12-18)
- Персонаж — виртуальная капсула без тела физики, движение через `move_capsule_ex`; опциональный push-force через `move_character_push_ex`, импульс пишется в replay как ApplyImpulse (docs/PHYSICS.md).
- Порядок: clip → IK → CCD-цепочки → foot placement → limits → ragdoll blend. Partial ragdoll через `set_ragdoll_bone_weight`, recovery 0,5 с, root motion гасится весом куклы (docs/IK_RAGDOLL_PHYSICS.md).
- Открыто: нативного ragdoll в ядре нет; IK — один луч на стопу, нет predictive stepping, full-body IK и баланса COM; нет behavior-нод для весов ragdoll.

## Footsteps по типу поверхности — реализовано 2026-11-30, закоммичено `040ed929c`
- Система шагов закоммичена `040ed929c` (2026-11-30). `project.gproj`: `surfaces` (walk/run/land, clips/bus/gain/pitch/variation/trim/distances), `default_surface`, RGBA `vertex_surfaces`, `footsteps` budgets. `.ges`: `sound_surfaces` (default/by_name/by_index/vertex_paint) и `FootstepRig`; `.gmat.surface` — только классификация, клипы живут в project table.
- Runtime surface resolve: submesh override → Vertex paint → object default → `.gmat` → имя поверхности ассета → project default. Physics `BodyId` переводится в author ID; submesh/paint читаются только через targeted LOD0 CPU-BVH + triangle + barycentric, без per-triangle physics API и без глобального обхода инстансов. Белый определяется по исходным вершинам, не по неточной f32-сумме bary; короткая палитра читается fail-safe.
- Отдельный `FootstepCueRuntime` не меняет общие `GameEvent::MachineMarker`: direct `.geam` маркеры и доминирующие clip events/blend-space (>0.5), multi-cycle, reseed на первом кадре/смене источника/sync jump/scrub/teleport. Часы blend-space = `speed*clip.duration/space_duration`, sync — через `SyncGroups`. Land физический; NLA/отсутствие cue — fixed stride. Скорость/страйд идут по `movement.delta - carrier_delta`, поэтому платформа не вызывает шаги. Disabled/hidden сущности не озвучиваются.
- Звук: shuffle bag без immediate repeat (zero-weight пропускается), reset bags при reload, детерминированный RNG, bone-position one-shot, preload после project/new/replace и сборка refs/uids.map, включая uid-only refs. `OneShotGroup::Footstep` имеет отдельный cap и audibility eviction; старый behavior one-shot не изменён. Кадровый бюджет ограничивает число попыток, включая пустые cue.
- Редактор уже есть: project surface catalog, object/submesh/rig, `.gmat` combo, RGBA brush presets. Стабильные ID read-only, удаление через подтверждение, picker сохраняет uid и короткую подпись; пресеты включают Paint и влияют также на визуальные RGB/альфу. Dock+floating guards зелёные.
- Проверено: полный workspace test зелёный (app 1361, render 765, physics 37, audio 33), debug build/fmt/relevant clippy зелёные; OpenAL device smoke зелёный. Perf `artifacts/footsteps_perf.log`: 128 персонажей ×100 кадров, 12800 targeted queries, 0 fallback, 11.155 мс. Один NLA `.meta` IO-flake прошёл при solo и полном retry.
- Открыто: полноценную игровую сцену с шагами на слух не проверяли. `cargo clippy -p graphon_physics --all-targets` упирается в прежний `approx_constant` в `jolt_tests.rs:864` (`--lib` зелёный). Runtime RNG/cursors/bags в saves не входят, authoring и prefab patches сохраняются.

## Старые uncommitted записи
Hopper behavior extraction, SpawnLight/bg_set_node_pose и selected-only light gizmos сверять с git, не реализовывать повторно по памяти.

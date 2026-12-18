---
name: animation-topic
description: Анимация GE — .geam, NLA/IK, skeleton assets и нерешённые пробелы
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Анимация

Сжато 2026-11-29; завершённые этапы A–I и старые исследования сокращены.

## Текущее состояние
- `.geam`: clips/spaces, fade curves, auto-next, transitions/conditions, markers/events, layers, params и sync; exit-time, Any State, continuous interruption, additive/subtree masks, nested machines с собственными params/save и visual graph с live highlight — `437480d`.
- Any State self-transition подавляется; active edge снимается при target weight 1. `exit_seen` в `.gesave` сериализовать строковыми ключами `clip:N`/`space:N`, не enum-key maps (serde_yaml_ng emitter).
- BlendCurve: `weight=from+(to-from)*ease(p)`; значение кривой — progress easing, не готовый вес.
- Skeleton picker/override: `skeleton_editor.rs`, коммиты `3b37b16f`/`cde6fffc` (`docs/SKELETON_EDITOR.md`).
- Vertex colors реализованы (`f525600`): vertex stride 60, `COLOR_0`, `.gem COLV`, SG VertexColor. Glass vertex color и debug view не поддерживают.

- Footsteps (2026-11-30, uncommitted): отдельный `FootstepCueRuntime` читает direct `.geam` markers и dominant clip events/blend-space, не меняя семантику общих `MachineMarker`. Первый кадр/смена источника/sync jump/scrub/teleport — reseed без хвоста; loop поддерживает multi-cycle. Blend sample требует weight>0.5; скорость sample = `space.speed*clip.duration/space_duration`, sync clocks — `SyncGroups.rate*clip.duration`. NLA без animation cue использует fixed stride. Позиция one-shot — кость стопы после physics, land — физический. Реальные machine/blend timing tests зелёные.

## Обновление 2026-12-18
- Retargeting (`anim/retarget.rs`, `docs/ANIMATION_RETARGETING.md`): выполняется при импорте, rest-global повороты, ресэмпл ≤60 Гц, morph weights не переносятся, Root Motion требует `source[0]→target[0]`. Lifecycle покрыт `World::ensure_animator` (editor/clipboard/prefab/Play spawn); Undo/Redo восстанавливает плейбек; prefab reload переинициализирует слои и машину.
- Animation LOD: 20/50 м, флаги `GRAPHON_ANIM_LOD*`; параллельный extract при 2–4 потоках и ≥24 аниматорах; кэш по identity скелета; вне Play LOD не действует (`docs/ANIMATION_PERFORMANCE.md`).
- Skeleton Editor: выбор кости во вьюпорте, TRS-ключи, morph-ключи, joint limits и two-bone IK в `animation.limits`/`ik_chains` внутри `.ges`.
- NLA IK/aim: `.genla` v3/v4, цели keys/world/entity/script/pin, плавный fade in/out (~0.25/0.17 с), aim делит поворот по звеньям поровну.

## Открыто / требует сверки
- NLA Aim (`NlaKind::Aim`, `apply_aim_strips`, `aim_chain`, GENLA v4, `nla_editor.rs`) закоммичен `656a99261` (`docs/EDITOR_ROADMAP.md`).
- Undo/delete/duplicate skinned objects: animator slots не полностью синхронизированы; undo может вернуть mesh без animator, insert/duplicate может не создать animator.
- Bone visualization: picking+dope-sheet sync, tree, posing, bone lengths.
- Retargeting реализован (`anim/retarget.rs`, `docs/ANIMATION_RETARGETING.md`), см. обновление ниже; отдельной остаётся задача source-skeleton из Content Browser без размещения в сцене и asset-профиля ретаргета.
- Multi-character: prefab instances без стартовых layers, нет копирования настроек и retargeting.
- Отложено: CCD/FABRIK, FeetLock по clip events, per-strip fades, world-point IK override из node, dt limit у aim.
- Ретаргетинг: нет IK-ретаргета и asset-профиля, morph weights не переносятся, произвольная неравномерная анимированная шкала не восстанавливается, baking масштабирует трансляции по rest-extent.
- Внешняя правка `.gskel` не hot-reload'ится; case-insensitive matching и dedup применять и на reload-путях.

## Тестовые ловушки
После замены хвоста test file проверять число тестов; smoke bins собираются только полным build, не всеми lib tests. Не глобально форматировать CRLF/чужой WIP. Floating UI guards проверять на втором проходе.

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
- Skeleton picker/override и 9-точечный picker были реализованы, но в старых записях не закоммичены — сверять HEAD.
- Vertex colors реализованы (`f525600`): vertex stride 60, `COLOR_0`, `.gem COLV`, SG VertexColor. Glass vertex color и debug view не поддерживают.

- Footsteps (2026-11-30, uncommitted): отдельный `FootstepCueRuntime` читает direct `.geam` markers и dominant clip events/blend-space, не меняя семантику общих `MachineMarker`. Первый кадр/смена источника/sync jump/scrub/teleport — reseed без хвоста; loop поддерживает multi-cycle. Blend sample требует weight>0.5; скорость sample = `space.speed*clip.duration/space_duration`, sync clocks — `SyncGroups.rate*clip.duration`. NLA без animation cue использует fixed stride. Позиция one-shot — кость стопы после physics, land — физический. Реальные machine/blend timing tests зелёные.

## Открыто / требует сверки
- NLA Aim (`NlaKind::Aim`, `apply_aim_strips`, `aim_chain`, GENLA v4), skeleton picker + auto tracks + `.gean` bake, light behavior animation и ppp bone visualization — старые записи `uncommitted`, не считать текущим статусом.
- Undo/delete/duplicate skinned objects: animator slots не полностью синхронизированы; undo может вернуть mesh без animator, insert/duplicate может не создать animator.
- Bone visualization: picking+dope-sheet sync, tree, posing, bone lengths.
- Retargeting чужой skeleton layout — отдельная задача; drag `.gskel` не перепривязывает живой mesh.
- Multi-character: prefab instances без стартовых layers, нет копирования настроек и retargeting.
- Отложено: CCD/FABRIK, FeetLock по clip events, per-strip fades, world-point IK override из node, dt limit у aim.
- Внешняя правка `.gskel` не hot-reload'ится; case-insensitive matching и dedup применять и на reload-путях.

## Тестовые ловушки
После замены хвоста test file проверять число тестов; smoke bins собираются только полным build, не всеми lib tests. Не глобально форматировать CRLF/чужой WIP. Floating UI guards проверять на втором проходе.

---
name: behavior-graph-v2
description: Behavior graphs v2 — независимое ядро, сигнатуры RunGraph,
  авто-layout и открытые ограничения
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Behavior Graph v2

Сжато 2026-11-29; длинные описания этапов и baselines сокращены.

## Архитектура
- `graphon_behavior` не зависит от `World`/egui; слои `model ← host/registry ← compile ← runtime/cx`. World общается через `BgHost`.
- Ядро на registry defs, generic events и Str ports; persistent RunGraph, multi-graph, entity vars и подписанные subgraphs реализованы. Сигнатура `.geb` inputs/outputs отображается на переменные; RunGraph динамически строит ports через resolver, exec pins идут первыми для legacy parity.
- `tick_persistent` вызывается в прологе каждого tick; exec persistent branch исполняется только при создании и в creation frame, не дважды.
- Per-node transient payloads живут в `rt.payloads` по node id и очищаются каждый tick; persistent node state — в `local`. Не возвращать общие scratch slots: два Raycast/Weapon/RunGraph/OnEvent не должны перезаписывать друг друга.
- Panel signature cache инвалидируется при load; открытый callee берётся из model, не перечитывается с диска каждый exec.
- Троттлинг: `tick_interval` (0..10, serde default 0) и дистанционный LOD `lod_distance`/`lod_interval`; Fixed-графы не троттлятся, пропущенные события и `dt` накапливаются (docs/BEHAVIOR_GRAPHS.md §3 AI-LOD).

## Авто-layout
- Sugiyama: FAS/network simplex, sweep+transpose+sifting, BK pin shifts, overlap removal, multistart ×16; wire routing в vendor `egui-snarl` (`3d480c4`). Дальше — [[crossing-aware-ranking-v6]].
- Fixed 24 sweep iterations: plateau stop откачен после A/B — вывод статьи о чистых sweeps не переносится на interleaved pipeline.
- Crossing-aware ranking реализован: `rerank_by_crossings` и `crossings_with_budget` в `graphon_behavior/src/arrange.rs`.
- FPS controller исторический baseline v4: 12 crossings, dy≤4800; 64 restarts не улучшали 16. Дальше только stronger search (annealing/ILP на блоке) либо crossing-aware ranking.
- Crossing metric исключает edges с общим source или target. Старый малый dy на zero-shift BK был артефактом overlapping nodes.
- Wire router: L+U candidates вокруг expanded obstacle bboxes, proper intersection (corner touch не считается), fallback к прямой, hit-test использует ту же geometry. Полноценный channel/A* router не реализован.

## Portable Behavior
- `PortableActionPlan` в `graphon_behavior/src/portable_action.rs`: глубина вызовов 8, лимит зависимостей 64, while/for/delay/wait, вложенные RunGraph, failure-ветки, suspension-checkpoint с переносом через LOD.

## Открыто
- Bake adopt остаётся частичным; часть defs переразбирает string params.
- `BgCustomData` 4 slots в `GameEvent::Custom` остаётся app-side ограничением.
- Dynamic ports только для RunGraph signatures; params maps у spawn без editor UI; Source names в panel строковые.
- v1 переписывается в v2 при первом save; generic enum migrator заменяет старые enum parsers.
- Дальнейшее качество layout: annealing/ILP; sparse-id/unsorted-wires defects и perf аудит — [[crossing-aware-ranking-v6]].

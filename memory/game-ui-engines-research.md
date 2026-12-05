---
name: game-ui-engines-research
description: Краткий справочник по игровым UI UE/Unity/Godot и выбранной архитектуре GE
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Игровой UI в других движках

- UE: retained Slate + UMG, explicit Game/UI/GameAndUI input, PropertyBinding и Blueprint events.
- Unity: uGUI Canvas/RectTransform/EventSystem и отдельный UIToolkit; TextMeshPro SDF.
- Godot: Control nodes в scene tree, anchors/containers/theme, CanvasLayer и viewport GUI routing.
- Общее: retained tree, batching, SDF/MSDF text, dirty invalidation, explicit input routing. Immediate GUI подходит для debug/tools, не основного игрового UI.

## Вывод, реализованный в GE
egui оставлен для редактора/дебага; игровой UI — отдельный retained `.gui` слой с atlas+MSDF, draw batches и behavior integration. Один VB/IB + texture atlas, opaque-first, premultiplied overlay, damage/dirty tracking. Подробности — [[game-ui-implementation-plan]].

## Полезные источники
- `github.com/Chlumsky/msdfgen` и MSDF-Atlas-Gen.
- `github.com/ocornut/imgui/wiki` — IMGUI paradigm и draw lists.
- Loop–Blinn 2005 — resolution-independent curve rendering; CPU tessellation alternative — lyon.
- Casey Muratori, IMGUI 2005: `caseymuratori.com/blog_0001`; Jari Komppa: `solhsa.com/imgui/`.

Проверка ссылок: WebFetch не извлекает PDF; проверять HTTP отдельно, следовать редиректам, при исчезновении использовать Wayback Machine.

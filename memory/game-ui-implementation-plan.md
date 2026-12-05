---
name: game-ui-implementation-plan
description: Игровой UI и дизайнер .gui — текущая архитектура, документная
  целостность и открытые задачи
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Игровой UI

Сжато 2026-11-29. Этапы 0–4 и 2v реализованы; старые пошаговые журналы удалены.

## Архитектура
- `graphon_ui` — renderer-neutral retained core `.gui`: anchors/offsets/pivot, LayoutBox (включая Grid), input/focus, text/atlas, animations, fragments. GPU batching и overlay pass находятся в `graphon_render`.
- Только **Screen Space – Overlay**. World-space Canvas полностью удалён решением пользователя (`e3d111a`); не восстанавливать второй стек без явного запроса.
- Отдельная full-size `Bgra8UnormSrgb` UI texture, premultiplied alpha; composite в `blit.wgsl` до egui. Photo mode пропускает UI. `output_final` разделяют blit и RCAS — новый binding добавлять в оба BGL.
- Очищать overlay при исчезновении/опустевании UI (`ui_overlay_content` + one-shot clear); иначе меню остаётся в следующей сцене. При resize сбрасывать content flag. Dirty/damage-skip сохранять, не писать GPU buffers каждый кадр без изменений.
- 2026-11-29, **uncommitted**: px→NDC и VB/IB upload выполняются в prepare через общий `FrameUploads`; `ui_overlay` только применяет atlas deltas и рисует scissor-батчи. Prepare и pass используют одинаковые changed/stale/cap решения. `UiDesignerBaker` имеет собственный persistent `StagingBelt`; egui VB/IB уже были на belt. Подробности и A/B — [[async-multithreading-roadmap]]. Fresh CPU `Vec` вершин пока остаётся.
- В PIE layout/input/render origin соответствуют физической `ui_hole_px` между editor docks, а не всему окну. `set_origin` обязан dirty'ить runtime.
- Play cursor: автозахват только на переходе в Play, не каждый кадр; ПКМ в Play — игровая кнопка. Esc всегда доставляется графу, при захвате отпускает cursor и восстанавливается pressed edge после `release_all`. Выход — F5/Stop или `quit-app`, не Esc.
- Меню уровня SoC собирается `.gui + .geb + 3D scene`: `on-ui-click` фильтрует `data.path` и отдаёт value/path. Текстурные button states, custom OS cursor, saves list/load и quit реализованы.
- Фрагменты `.gui` с параметрами реализованы `ff23d12`, см. [[ui-fragments-topic]].

## Дизайнер: источник истины
- `PanelState.runtime` — единственный authoring/YAML/undo/save источник. `preview_runtime` — transient для Preview и Seek/Play. Edit input не мутирует документ; в Preview inspector/palette/timeline/fragment params не рендерятся. Stop удаляет transient.
- Dirty = текущий YAML против `saved_text`; undo к saved даёт clean. Undo merge — gesture/field group id, не rel path.
- External changes: clean перечитывается только после успешного parse; dirty получает sticky conflict «Перечитать/Оставить мои»; malformed файл не заменяет рабочий документ.
- `save_active_ui` централизует rel вкладок и remap Undo/Redo при первом save/Save As; ошибка Save As восстанавливает старый loaded. Guards active+stash работают в Play и F1-hidden и вызываются до early return кадра.
- Clipboard исключает потомков любого выделенного предка. Canvas владеет copy/paste/delete/F только при hovered+visible; App не должен дублировать scene actions. Multi-edit переносит только изменённые поля; Tabs/Dropdown clamp selection после сокращения списка.

## Открыто
- Расширение дизайнера 11-25 (19 templates, hierarchy/timeline/resources/problems, Preview и document integrity) на момент записи было uncommitted; живой проход и native rfd Save As не проверены. Сверить git перед продолжением.
- Видеодекодер для видеофона не реализован; 3D scene — текущая замена. Полноценный fade при `load-scene` вместо black panel+delay не сделан.
- Box-select/copy ключей и curve editor; data-driven ListView; multiline TextInput; bold/italic RichText; non-rect masks.
- Preview events только журналятся, не исполняют PIE `.geb`; templates без DnD/delete UI; guides только Move; fragment drill-down не раскрывает source на месте.
- Историческая запись «открытых хвостов нет» относилась к базовому runtime, не к перечисленным улучшениям дизайнера.

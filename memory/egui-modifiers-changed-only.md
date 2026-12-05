---
name: egui-modifiers-changed-only
description: egui 0.36 — ModifiersChanged/PhysicalKey, Ctrl+колесо через
  zoom_delta; ScrollArea потребляет scroll после построения содержимого
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_260376a2-6eed-4e9f-9533-bd3cf65e3f9f
---

Ловушка egui 0.36 (выловлена 2026-11-15 в тесте хоткея Ctrl+Shift+A панели
behavior-графа):

- `InputState.modifiers` обновляется **только** обработкой `Event::ModifiersChanged`.
  `Event::Key { modifiers, .. }` несёт модификаторы информационно — InputState
  их из него НЕ копирует (egui-winit шлёт ModifiersChanged отдельным событием).
  Синтетический headless-тест хоткея: пушить `ModifiersChanged(ctrl+shift)`
  ПЕРЕД `Key{pressed:true}`, иначе проверка `i.modifiers.ctrl` в UI видит false.
- `Event::Key.physical_key: Option<egui::Key>` — варианты egui::Key названы по
  позиции клавиши (Key::A — физическая A), раскладка не влияет. Хоткеи по
  PhysicalKey (правило пользователя) = матчить `physical_key: Some(egui::Key::A)`.
  Скан `i.events` за Key + проверка финального `i.modifiers` — порядок событий
  внутри кадра не важен.

Отдельная ловушка ввода egui 0.36.2 (подтверждена по `input_state/mod.rs`
2026-12-04): `InputOptions::zoom_modifier` по умолчанию `Modifiers::COMMAND`.
Колесо с Ctrl/Cmd уходит в `zoom_factor_delta`, а `smooth_scroll_delta` остаётся
нулевым. Поэтому custom canvas должен читать `InputState::zoom_delta()` для
Ctrl+зума; `smooth_scroll_delta` использовать только для обычной прокрутки/pan.
Регресс найден в таймлайне, см. [[sequence-timeline-plan]].

Дополнение по таймлайну 2026-12-04:

- `ScrollArea` вычитает `smooth_scroll_delta` в своём `end`, ПОСЛЕ построения
  содержимого. Дочерний custom canvas видит `scroll.y` ещё до consumption;
  `scroll.x + scroll.y` одновременно панорамирует время и скроллит список. Для
  канваса внутри вертикального ScrollArea горизонтальный pan делать только по
  `scroll.x` (Shift+колесо) и СКМ, вертикальный `y` оставлять области.
- Primary-only жесты: `drag_started_by`/`dragged_by`/`drag_stopped_by` с
  `PointerButton::Primary`; общие методы реагируют и на СКМ.
- Синтетический `Event::MouseWheel` в egui 0.36.2 требует
  `phase: egui::TouchPhase::Move`; Ctrl+wheel-тест задаёт `command/ctrl` в
  самом событии, а отдельный `ModifiersChanged` нужен коду, читающему
  `InputState.modifiers`.

**How to apply:** хоткеи в панелях читать паттерном `ui.input(|i| i.modifiers.X && i.events.iter().any(|e| matches!(e, Event::Key{physical_key: Some(Key::Y), pressed: true, ..})))`; в тестах — raw.events.push(ModifiersChanged(..)) перед Key. См. [[behavior-graph-v2]] (раскладка «Упорядочить»), [[egui-layout-guard-skill]].

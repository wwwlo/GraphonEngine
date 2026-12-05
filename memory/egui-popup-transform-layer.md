---
name: egui-popup-transform-layer
description: egui 0.36 — механика попапов (CloseOnClick по умолчанию,
  close-логика только внутри Popup::show, один попап на viewport) и координатные
  пространства transform-слоя (rect'ы виджетов ЛОКАЛЬНЫЕ, interact_pos ЭКРАННЫЙ)
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_c30bb591-3f5c-45fe-aaa3-5e2edea7d3ce
---

Факты из исходников egui 0.36.2 (popup.rs, memory/mod.rs, hit_test.rs, context.rs), добытые при фиксе «меню добавления нод пропадает» (см. [[sg-topic]], блок spawn-menu-disappears-fix):

- **`PopupCloseBehavior::default()` = `CloseOnClick`** — попап закрывается кликом ВЕЗДЕ, включая его собственное тело (поэтому клик в TextEdit внутри context-меню убивает меню; обход — `request_focus()` при открытии, печать без клика). `CloseOnClickOutside` — только клик мимо тела.
- **Вся close-логика живёт внутри `Popup::show`**: Escape, `should_close()`, `closed_by_click` проверяются, только когда попап РЕНДЕРИТСЯ. Если call-site гейтит вызов `context_menu`/`Popup::show` покадровым условием (напр., позицией курсора) — пропущенный кадр = попап невидим, но «открыт» в Memory (зомби): клики его не закрывают (`was_open_last_frame` = false по отсутствию response Area), при возврате условия попап воскресает. Гейтить можно только ОТКРЫТИЕ, не рендер.
- **`Response::context_menu`** дополнительно закрывает попап по `response.clicked()` якоря (ЛКМ по виджету-якорю) и открывает по `secondary_clicked()`; позиция — `at_pointer_fixed` (запоминается при открытии через `open_popup_at`).
- **Один попап на viewport**: `Memory.popups: Map<ViewportId, OpenPopup>` — `open_popup(id)` ВЫТЕСНЯЕТ прежний попап (открытие меню ноды само закрывает меню холста, двойного меню не будет). `Popup::is_id_open(ctx, id)` — надёжная проверка «моё меню открыто»; id по умолчанию = `Popup::default_response_id(&response)` = `response.id.with("popup")`.
- **Transform-слой (`Context::set_transform_layer`, pan/zoom-сцены вида egui-snarl)**: rect'ы виджетов и `Response.rect` — в ЛОКАЛЬНЫХ координатах слоя (hit-test трансформит указатель в слой: `to_global.inverse() * pos`, hit_test.rs); `pointer.interact_pos()`/`latest_pos()` — всегда ЭКРАННЫЕ. Сравнение rect'а виджета transform-слоя с interact_pos без перевода — молчаливый баг, зависящий от pan/zoom («иногда работает»). Перевод: `to_global * rect` (TSTransform implements Mul<Rect>).
- **`Memory::end_pass` чистит «брошенные» попапы** (memory/mod.rs): попап viewport'а, не подогретый `keep_popup_open`/`open_popup` в этом pass, УДАЛЯЕТСЯ из `popups`. Открытый попап обязан рендериться (`Popup::show` с `OpenKind::Memory` зовёт `keep_popup_open`) КАЖДЫЙ кадр — пропуск кадра = попап закрыт навсегда (не зомби).
- **Сабменю (`ui.menu_button` → SubMenuButton/SubMenu, menu.rs)**: открытие — через `MenuState.open_item` (egui-data) + `Popup::from_response(...).open(is_open)` (`OpenKind::Bool`) — `Memory.popups` НЕ трогается, корневой попап не вытесняется, `is_id_open(root)` остаётся true при открытом сабменю. Сабменю закрывается по `hovering_other_menu_entry`: курсор над другим пунктом корня (`is_hovering_menu` = `layer_id_at(pos) == layer корня && menu_rect.contains(pos)`), не над кнопкой/сабменю и не движется к его rect (`pointer.is_moving_towards_rect` — диагональное движение без репейнтов может «ронять» сабменю). `close_called` сабменю → `ui.close()` пробрасывается в родительский ui (закрывает и корень).

**How to apply:** при «меню/попап иногда пропадает» в egui — первым делом проверить, не гейтится ли вызов `Popup::show`/`context_menu` покадровым условием, и в каком пространстве rect'ы при transform-слое. Связано: [[egui-modifiers-changed-only]], [[sg-topic]].

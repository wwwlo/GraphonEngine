# Response, InputState, Event, DragAndDrop (egui 0.36)

Источники: docs.rs [Response](https://docs.rs/egui/0.36.2/egui/response/struct.Response.html), [InputState](https://docs.rs/egui/0.36.2/egui/struct.InputState.html), [Event](https://docs.rs/egui/0.36.2/egui/enum.Event.html), [DragAndDrop](https://docs.rs/egui/0.36.2/egui/struct.DragAndDrop.html), [RawInput](https://docs.rs/egui/0.36.2/egui/struct.RawInput.html).

## Response

Каждый виджет возвращает Response; всё — только из доков:

- **Клики**: `clicked()` — primary, причём **true и от Space/Enter и от accessibility-активации** (виджет должен sense-ить клики; `Label` — нет); `secondary_clicked()`; `double_clicked()`.
- **Драг**: `dragged()` (решение click-vs-drag может задержаться, если виджет sense-ит и клики); `drag_started()` — «only true for a single frame»; `drag_stopped()` (метода `drag_released` нет); `drag_delta() -> Vec2` — смещение с прошлого кадра.
- **Ховер**: `hovered()` — false, пока тащат другой виджет, и у disabled; `contains_pointer()` — указатель в rect и ничего не перекрывает (у disabled бывает true).
- **Данные/фокус**: `changed()` — изменились данные (не вид!); `lost_focus()` / `gained_focus()`; `request_focus()` / `surrender_focus()`.
- **Прочее**: `on_hover_text(impl Into<WidgetText>)` (стекится при повторных вызовах); `context_menu(|ui| …) -> Option<InnerResponse<()>>` (нужен Sense::click); `interact(sense)` — достроить sense постфактум; `on_hover_cursor(CursorIcon)` (поля `interact_cursor` в 0.36 нет); `rect: Rect`; `widget_info(...)` — accessibility.
- ⚠ Доки: Response клонирует Context, и многие методы его лочат — «It can therefore be a deadlock to use Context from within a context-locking closures».

## InputState — чтение ввода

Доступ: `ctx.input(|reader: &InputState| ...)` — read-only; лочит контекст — без рекурсивных обращений и без долгих вычислений.

- Клавиши: `key_pressed(Key) -> bool` (**включая авто-повтор**), `key_down(Key)`, `key_released(Key)`; `consume_key(modifiers, logical_key) -> bool`, `consume_shortcut(...)`, `keys_down: HashSet<Key>`.
- Модификаторы: поле `modifiers: Modifiers`.
- Указатель: поле `pointer: PointerState` (отдельный тип) — `primary_down()`, `secondary_down()`, `any_down()`, `interact_pos()`, `latest_pos()`, `hover_pos()`.
- Скролл: `smooth_scroll_delta: Vec2` — сглаженный; ScrollArea потребляет его и обнуляет к концу кадра (читать до ScrollArea или знать об этом).
- Жесты: `multi_touch()`, `zoom_delta()`, `zoom_delta_2d()`, `rotation_delta()`, `translation_delta()`.
- Время/кадр: `time: f64`, `stable_dt` / `unstable_dt` / `predicted_dt`.
- `egui_wants_pointer_input` / `egui_wants_keyboard_input` — методы **Context**, не InputState.

## Event — что приходит в RawInput::events

18 вариантов: `Copy`, `Cut`, `Paste(String)`, `Text(String)`, `Key { .. }`, `ModifiersChanged`, `PointerMoved(Pos2)`, `MouseMoved(Vec2)`, `PointerButton { pos, button, pressed, modifiers }`, `PointerGone`, `Zoom(f32)`, `Rotate(f32)`, `Ime`, `Touch { .. }`, `MouseWheel { unit, delta, phase, modifiers }`, `WindowFocused(bool)`, `AccessKitActionRequest`, `Screenshot`.

Документированные нюансы:

- `Key { key, physical_key, pressed, repeat, modifiers }`: логический `key` уважает keymap и «falls back to physical key for non-Latin layouts» (Ctrl+V работает на любой раскладке); `physical_key` — «mainly for games (WSAD) and it is not recommended to use this»; `repeat` egui детектит сам — интеграции могут слать `false`.
- Enter приходит как `Key::Enter`, а не `Text`.
- `MouseWheel { unit: MouseWheelUnit, delta, .. }` — положительный delta двигает контент вправо/вниз (как natural scrolling). **Zoom-события для Ctrl+колеса посылать не нужно** — egui делает это сам; интеграции шлют только `MouseWheel`.
- События, уже обработанные IME, egui слать не надо.
- Touch-up: сначала `PointerButton { pressed: false, .. }`, затем `PointerGone`.

## DragAndDrop (внутренний DnD egui)

Все методы — ассоциированные функции с `ctx: &Context`; payload: `Any + Send + Sync`:

```rust
egui::DragAndDrop::set_payload(&ctx, MyPayload { .. });     // начать драг
let p: Option<Arc<MyPayload>> = egui::DragAndDrop::payload::<MyPayload>(&ctx);
egui::DragAndDrop::take_payload::<MyPayload>(&ctx);          // прочитать и очистить
egui::DragAndDrop::has_payload_of_type::<MyPayload>(&ctx);   // тип совпадает?
egui::DragAndDrop::has_any_payload(&ctx);
egui::DragAndDrop::clear_payload(&ctx);
```

Документированное время жизни: «This can be read by Self::payload **until the pointer is released**»; читается и во время драга, и в кадре отпускания. Escape прерывает драг; `on_end_pass` очищает payload как «catch-all safety net», если пользовательский код его не забрал. (Методов `has_payload`/`payload_of_type` нет — есть `has_any_payload`/`has_payload_of_type`.)

## Файлы из проводника (внешний DnD) — это RawInput

- `RawInput::hovered_files: Vec<HoveredFile>` — файлы тащат над окном (показать подсветку).
- `RawInput::dropped_files: Vec<DroppedFileHandle>` — файлы брошены; «egui never reads their contents» — пути читает интеграция/пользователь.
- Читается в кадре: `ctx.input(|i| i.raw.dropped_files.clone())`.

## RawInput (что наполняет egui-winit)

`viewport_id`, `viewports: ViewportIdMap<ViewportInfo>`, `safe_area_insets`, `screen_rect: Option<Rect>` (points, origin — верхний левый), `max_texture_side` (default 2048), `time: Option<f64>`, `predicted_dt: f32` (default 1/60), `events: Vec<Event>`, `hovered_files`, `dropped_files`, `focused: bool`, `system_theme: Option<Theme>`.

Ручная правка до пасса — через `egui_winit::State::egui_input_mut()` или свой `RawInput` (например, отфильтровать `Event::Key`, когда текстовый фокус не нужен: см. `Context::egui_wants_keyboard_input` — «if true, egui is currently listening on text input»).

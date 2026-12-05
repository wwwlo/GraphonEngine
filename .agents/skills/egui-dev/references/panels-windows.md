# Panel, CentralPanel, Area, Window (egui 0.36)

Источники: docs.rs [containers::panel::Panel](https://docs.rs/egui/0.36.2/egui/containers/panel/struct.Panel.html), [CentralPanel](https://docs.rs/egui/0.36.2/egui/containers/panel/struct.CentralPanel.html), [Area](https://docs.rs/egui/0.36.2/egui/containers/struct.Area.html), [Window](https://docs.rs/egui/0.36.2/egui/containers/struct.Window.html).

## egui::Panel — единый тип док-панелей

`TopBottomPanel`/`SidePanel` в 0.36 отсутствуют; взамен один тип:

```rust
pub fn left(id: impl Into<Id>) -> Panel;   // + right, top, bottom
```

Билдеры (все `self -> Self`):

- `resizable(bool)` — по умолчанию `true`, **но** конструкторы `top`/`bottom` создают панель «by default NOT resizable».
- `default_size(f32)` — начальный размер, «including margins»; `min_size`, `max_size`, `exact_size`, `size_range(Rangef)`.
- `show_separator_line(bool)` — по умолчанию `true`, разделитель на внутренней кромке.
- `drag_to_open(bool)` — по умолчанию `true`, требует resizable.
- `frame(Frame)` — фон, поля и т.д.

```rust
pub fn show<R>(self, ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> InnerResponse<R>;
```

`show` принимает **`&mut Ui`** — панели вкладываются друг в друга (панель внутри панели — штатный сценарий). Deprecated-реликты: `show_inside` → `show`, `show_animated_inside` → `show_collapsible`, `show_animated_between_inside` → `show_switched`.

### Порядок панелей (дословно из доков)

- «The first panel you add will always be the outermost, and the last you add will always be the innermost».
- «⚠ Always add any CentralPanel last» — центральная зона получает только то, что осталось после боковых панелей.

## CentralPanel

Конструктора `new` нет:

- `CentralPanel::no_frame()` — «no margin or background color» (прозрачно поверх вьюпорта).
- `CentralPanel::default_margins()` — фон + внутренние поля.
- `CentralPanel::default()` + билдер `frame(Frame)`.

`show(&mut Ui, …) -> InnerResponse<R>` (`show_inside` deprecated → `show`). «Windows and Areas will render on top of the top-level CentralPanel».

## Area — оверлей

```rust
pub fn new(id: Id) -> Area;          // «The id must be globally unique»
```

- `order(Order)` — `Order::Foreground` = «always on top».
- `fixed_pos(impl Into<Pos2>)` — позиционирует «and prevents it from being moved».
- `anchor(Align2, impl Into<Vec2>)` — прибить к углу экрана; «Anchoring also makes the window immovable»; задать и anchor, и позицию — ошибка.
- `movable(bool)`; `interactable(false)` — «clicks go straight through to what is behind us».
- `constrain(bool)` — по умолчанию `true` (ограничение `Context::content_rect`); `constrain_to(rect)`.
- `sense(Sense)` — по умолчанию: drag если movable, click если interactable, hover иначе.
- `show(&Context, |ui| …) -> InnerResponse<R>` — Area, в отличие от Panel, принимает **`&Context`**.
- Area «forms the base of the Window container»; прошлый rect — `Memory::area_rect()`.

## Window — плавающее окно

```rust
pub fn new(title: impl IntoAtoms<'_>) -> Window;   // title = уникальный Id
```

- Заголовок — это Id: «must be unique, and should not change»; если заголовок динамический — фиксированный `.id(...)`.
- `open(&mut bool)` — добавляет кнопку закрытия: при `*open == false` окно скрыто, крестик ставит `false`; fade-out при закрытии работает только через `open()`.
- `default_width(f32)`; `vscroll(bool)` — **false по умолчанию**; `collapsible(bool)` (при `title_bar(false)` — ни коллапса, ни крестика); `resizable(impl Into<Vec2b>)` — по умолчанию true, `[true, false]` = ресайз только по X; даже при false окно может авторесайзиться под контент.
- `anchor(Align2, Vec2)` / `fixed_pos(Pos2)` — как у Area (immovable; вместе с позицией — ошибка).
- Возвращаемое: `show(&Context, …) -> Option<InnerResponse<Option<R>>>` — `None` = закрыто через `open(&mut false)`, `Some(inner: None)` = свёрнуто.
- Это не нативное окно; нативные — через `Context::show_viewport_deferred`.

## Ui derefs в Context

Доки Ui: «since `Ui` derefs to `Context`», методы контекста (например `input`) доступны прямо на `ui`. Явный `ui.ctx()` предпочтительнее для читаемости.

## Layout внутри Ui

- `with_layout(Layout, |ui| …)` — «The new layout will take up all available space».
- `horizontal` (центрирование по Y), `horizontal_top`, `horizontal_centered`, `horizontal_wrapped`, `vertical`.
- `add_space(f32)` — не поддерживается в grid-layout.
- `columns(n, |uis| …)` — существует, в 0.36 не помечен deprecated.

## Центрирование по главной оси — main_align игнорируется (проверено по исходнику 0.36.2)

В `Layout::next_frame_ignore_wrap` (egui-0.36.2/src/layout.rs) горизонтальная компонента `align2` захардкожена направлением: `LeftToRight → Align2([Align::LEFT, …])`, `RightToLeft → RIGHT`. `main_align` учитывается только у вертикальных направлений (TopDown/BottomUp берут `horizontal_align()`). Следствия:

- `Layout::left_to_right(Align::Center).with_main_align(Align::Center)` и `allocate_ui_with_layout(полный_rect, …)` **не центрируют по горизонтали** — контент уходит влево (вертикальное центрирование через cross_align работает).
- `ui.centered_and_justified` растягивает каждый виджет на всю ширину (main_justify) — для кнопки не годится.

Рабочий способ отцентрировать ряд: измерить галеи (`ui.painter().layout_no_wrap(text, font_id, color).size().x`; ширина кнопки = галлей + 2·`ui.spacing().button_padding.x`) и сдвинуть `ui.add_space((available − ряд)/2)` внутри `ui.horizontal_centered`. Либо `Area` с `.anchor(Align2::TOP_CENTER, …)`.

Ещё: `Context::fonts(|f| …)` отдаёт `&Fonts`, а `Fonts::layout_no_wrap` требует `&mut` — E0596. Мерить через `ui.painter().layout_no_wrap(...)`.

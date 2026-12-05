---
name: egui-dev
description: Справочник по egui 0.36, целиком выверенный по официальной документации (docs.rs egui / egui-wgpu / egui-winit 0.36.2, egui-snarl 0.12): единый egui::Panel, Context::run_ui, egui-wgpu Renderer (update_buffers+render), TexturesDelta-контракт, Response/Event/InputState, DragAndDrop, шрифты, нодовые графы snarl. Применять при ЛЮБОЙ работе с egui-кодом GraphonEngine и других Rust GUI — «добавь панель/кнопку/окно/виджет», «egui», «док», «snarl», «нодовый редактор», «UI редактора» — даже если слово egui не прозвучало.
---

# egui-dev (egui 0.36, по документации)

Справочник по egui 0.36.x. Каждый факт выверен по официальным докам соответствующей версии — без туториалов, без памяти о старых API.

## Источники (эталоны для этой версии)

| Крейт | Документация |
|---|---|
| egui 0.36.2 | <https://docs.rs/egui/0.36.2> (гайд внутри: immediate mode, viewports, panels, шрифты) |
| egui-wgpu 0.36.2 | <https://docs.rs/egui-wgpu/0.36.2> |
| egui-winit 0.36.2 | <https://docs.rs/egui-winit/0.36.2> |
| egui-snarl 0.12 | <https://docs.rs/egui-snarl/0.12> |
| epaint (ре-экспорт из egui) | TexturesDelta, FontData и пр. — через доки egui |

Живое демо всех виджетов: <https://www.egui.rs/#demo> (исходники — `crates/egui_demo_lib`). При апгрейде версии первым делом — `CHANGELOG.md` в репо emilk/egui.

## Документированные переименования/изменения к 0.36

| В старых туториалах | egui 0.36 (по докам) |
|---|---|
| `TopBottomPanel`, `SidePanel` | нет: один тип `egui::Panel` (`top/left/right/bottom`) |
| `Panel::show_inside` | deprecated → `show` |
| `Panel::show_animated_inside` / `show_animated_between_inside` | deprecated → `show_collapsible` / `show_switched` |
| `CentralPanel::new()` | нет конструктора: `no_frame()` / `default_margins()` / `default()` |
| `panel.show(ctx, …)` | `show(&mut Ui, …)` — и Panel, и CentralPanel принимают **`&mut Ui`** |
| `ctx.run(input, …)` | `Context::run_ui(input, \|ui\| …) -> FullOutput` (или `begin_pass`/`end_pass`) |
| `ui.close_menu()` | `ui.close()` — «Find and close the first closable parent» (меню, попап) |
| `Response::drag_released` | `drag_stopped` |
| `DragValue::update_while_dragging` | `update_while_editing` |
| `ComboBox::from_id_source` | `from_id_source` нет — `from_id_salt` |
| `egui_wgpu::Renderer::paint(_and_update_textures)` | разобрано: `update_buffers` + `render` |
| `egui_wgpu::Callback::new_paint` | `Callback::new_paint_callback(rect, callback)` |
| `DragAndDrop::payload` → `Option<Payload>` | возвращает `Option<Arc<Payload>>`; есть `take_payload`, `has_any_payload` |

## Цикл кадра без eframe (кратко; детали — references/integration-wgpu.md)

```rust
// egui-winit::State — «Handles the integration between egui and a winit Window», один на окно
let state = egui_winit::State::new(ctx.clone(), ViewportId::ROOT, window,
                                   Some(window.scale_factor() as f32), None, None);

// каждый кадр:
state.on_window_event(window, &event);            // по мере прихода событий -> EventResponse
let raw  = state.take_egui_input(window);          // RawInput (time + screen_rect)
let full = ctx.run_ui(raw, |ui| { /* UI */ });     // FullOutput
state.handle_platform_output(window, full.platform_output);
let prims = ctx.tessellate(full.shapes, full.pixels_per_point);
// интеграция ОБЯЗАНА применить full.textures_delta.set до рисования и free — после
```

## Документированные ловушки (все — из текста доков)

1. **Порядок панелей**: «The first panel you add will always be the outermost, and the last — innermost», и «⚠ Always add any CentralPanel last» — иначе панель не получит остаток места.
2. **`Panel::show` принимает `&mut Ui`** — панели вкладываются друг в друга; у `top`/`bottom` по умолчанию **не** resizable (у `left`/`right` — resizable).
3. **TexturesDelta-контракт**: «Apply before painting» (`set`), «free after painting» (`free`); `set` — `HashMap<TextureId, SmallVec<[ImageDelta; 1]>>` — применять все кусочки.
4. `Renderer::render` требует `RenderPass<'static>`; `update_buffers` **обязателен до** `render` — иначе паника.
5. **Deadlock**: `Context` лочится изнутри (`input`, `Response` клонирует контекст) — не использовать Context внутри context-locking closures (`ctx.input(|i| …)` — только короткое чтение).
6. `Response::clicked()` — true и от **Space/Enter** и от accessibility-активации, если виджет sense-ит клики (`Label` — нет).
7. `Response::hovered()` — false, пока тащат другой виджет, и у disabled-виджетов.
8. `Area::new(id)` — «id must be globally unique»; `anchor` + `fixed_pos`/position вместе — ошибка; anchoring делает окно immovable.
9. **Клавиатура**: `Event::Key.physical_key` — «mainly for games… it is not recommended»; логический `key` уважает keymap и сам падает на физический для не-латинских раскладок (Ctrl+V работает). `key_pressed` включает авто-повтор.
10. **Шрифты**: дефолтные покрывают **только latin/cyrillic** (доки `Context::set_fonts`); CJK и пр. — `set_fonts(FontDefinitions)` или `add_font(FontInsert)`, активны со следующего пасса.
11. `ScrollArea::auto_shrink` — по умолчанию true («egui will add blank space outside the scroll area»).
12. egui-Window — не нативное окно; нативные — `Context::show_viewport_deferred`.
13. `load_texture` — «Make sure to only call this ONCE… NOT in your main GUI code» (не immediate-safe).
14. `Ui::allocate_rect(rect, sense)` **продвигает курсор лейаута** (expand min_rect + регистрирует в layout) — виджет, добавленный после него, встаёт правее/ниже. Иконки-кнопки в шапках нод (egui-snarl и пр.): рисуйте ШАПКУ сначала, клик-зону иконки — после (allocate от её реекта), иначе текст уплывает и клиппится у крайних нод. Родственный случай: `available_width()` в теле ноды snarl = ширина ноды прошлого кадра — аллокация «во всю ширину» даёт петлю роста (+px каждый кадр); размеры виджетов в нодах задавайте только фиксированными.

## Роутинг

| Задача | Читать |
|---|---|
| Интеграция с winit/wgpu, State, Renderer, текстуры, колбэки | [references/integration-wgpu.md](references/integration-wgpu.md) |
| Panel/CentralPanel/Area/Window, порядок, размеры | [references/panels-windows.md](references/panels-windows.md) |
| Виджеты, RichText, TextEdit, DragValue/Slider, ScrollArea, Painter | [references/widgets.md](references/widgets.md) |
| Response, InputState, Event, DragAndDrop, файлы из проводника | [references/input-response.md](references/input-response.md) |
| Нодовые графы egui-snarl 0.12 | [references/snarl.md](references/snarl.md) |

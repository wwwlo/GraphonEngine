# Виджеты и рисование (egui 0.36)

Источники: docs.rs [Ui](https://docs.rs/egui/0.36.2/egui/struct.Ui.html), [RichText](https://docs.rs/egui/0.36.2/egui/widget_text/struct.RichText.html), [TextEdit](https://docs.rs/egui/0.36.2/egui/widgets/text_edit/struct.TextEdit.html), [DragValue](https://docs.rs/egui/0.36.2/egui/widgets/struct.DragValue.html), [Slider](https://docs.rs/egui/0.36.2/egui/widgets/struct.Slider.html), [ComboBox](https://docs.rs/egui/0.36.2/egui/containers/struct.ComboBox.html), [ScrollArea](https://docs.rs/egui/0.36.2/egui/containers/scroll_area/struct.ScrollArea.html), [Painter](https://docs.rs/egui/0.36.2/egui/struct.Painter.html).

## Базовые методы Ui

С 0.36 текстовые параметры виджетов принимают `impl IntoAtoms` (текст, иконки-эмодзи и пр.):

```rust
if ui.button("Куб").clicked() { ... }                  // button(impl IntoAtoms) -> Response
ui.label("текст");                                     // label(impl Into<WidgetText>)
ui.heading("заголовок");                               // heading(impl Into<RichText>)
ui.separator();
ui.checkbox(&mut flag, "включён");
ui.radio_value(&mut mode, Mode::A, "режим A");         // клик присвоит alternative
ui.selectable_label(selected, "пункт");                // для списков/табов
ui.selectable_value(&mut value, val, "пункт");         // (select_value не существует)
ui.group(|ui| { ... });                                // рамка вокруг группы
ui.menu_button("Файл", |ui| { ... });                  // вложенный = подменю
ui.add(widget);                                        // любой impl Widget
ui.add_sized([140.0, 18.0], egui::TextEdit::singleline(&mut s));
```

## RichText (`egui::widget_text::RichText`)

```rust
RichText::new("текст")
    .color(color32)          // цвет текста (метода text_color НЕ существует)
    .background_color(color) // заливка за текстом
    .strong()  .weak()       // сильнее/слабее цвет
    .heading() .small() .small_raised() .monospace() .code()
    .size(f32)               // pt, перекрывает text_style
    .text_style(TextStyle) .family(FontFamily) .font(FontId)
    .underline() .strikethrough() .italics() .raised()
```

## Числовые виджеты

```rust
ui.add(egui::DragValue::new(&mut f)
    .speed(0.05)                        // изменение за пункт драга; конечное и > 0
    .range(0.0..=1.0)                   // клампит значение по умолчанию;
                                        // отключить: .clamp_existing_to_range(false)
    .prefix("x: ").suffix(" m"));       // тоже IntoAtoms
// min_decimals/max_decimals — обычно не нужны (smart aim подбирает «круглые» шаги);
// update_while_editing(bool) — обновлять при наборе (по умолчанию true);
// custom_formatter(Fn(f64, RangeInclusive<usize>) -> String) + custom_parser
// from_get_set(|v: Option<f64>| -> f64) — без &mut-ссылки

ui.add(egui::Slider::new(&mut f, 0.0..=1.0)
    .text("blending")                   // лейбл рядом
    .logarithmic(true)                  // по умолчанию off
    .integer()                          // = precision(0).smallest_positive(1.0)
    .step_by(0.25)                      // минимальный шаг (0 = off)
    .smart_aim(true)                    // по умолчанию on
    .vertical());                       // ориентация (SliderOrientation)
```

## TextEdit

```rust
let resp = ui.add(egui::TextEdit::singleline(&mut s).hint_text("поиск…"));
// multiline: Enter вставляет перевод строки; singleline: Enter снимает фокус
// hint_text(impl IntoAtoms); desired_rows (1/4 по умолчанию);
// desired_width: 0.0 = минимум, f32::INFINITY = растянуть и отключить перенос;
// code_editor() — моно-шрифт + Tab вставляет таб (не двигает фокус);
// font/text_color/interactive/event_filter/lock_focus/char_limit/prefix/suffix;
// layouter — для подсветки: доки советуют мемоизировать (вызывается каждый кадр).
// show(ui) -> TextEditOutput { cursor_range: Option<TextCursorRange>, .. } — расширенный вывод
// &mut &str — read-only selectable текст
```

Фокус/Enter: `resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))`;
программный фокус — `resp.request_focus()`.

## ComboBox

Конструкторы: `ComboBox::new(id_salt, label)`, `from_label(label)`, `from_id_salt(id_salt)` (метода `from_id_source` в 0.36 нет).

```rust
egui::ComboBox::from_id_salt("material")
    .selected_text(format!("{sel:?}"))
    .show_ui(ui, |ui| {                       // InnerResponse<Option<R>>, None = закрыт
        ui.selectable_value(&mut sel, Mat::Base, "Base");
    });
// show_index(ui, &mut usize, len, |i| текст) — по индексу
// нет метода show; есть width/height/icon/wrap/close_behavior
```

## ScrollArea

```rust
egui::ScrollArea::vertical()          // + horizontal(), both(), neither(), new(Vec2b)
    .auto_shrink(false)               // default true: «blank space outside the scroll area»
    .stick_to_bottom(true)            // держать низ, пока юзер сам не проскроллит
    .id_salt("log")
    .show(ui, |ui| { ... });          // -> ScrollAreaOutput<R>
// для очень длинных списков: show_rows(ui, row_height, total_rows, |ui, range|)
```

## Painter (кастомная графика)

```rust
let p = ui.painter();          // клип всей Ui-области
let p = ui.painter_at(rect);   // клип = пересечение rect с родительским клипом

p.line_segment([a, b], stroke);                          // [Pos2; 2]
p.line(points, stroke);                                  // Vec<Pos2>, PathStroke
p.rect_filled(rect, corner_radius, color);
p.rect_stroke(rect, corner_radius, stroke, stroke_kind); // нужен StrokeKind
p.circle_filled(pos, radius, color);
p.circle_stroke(pos, radius, stroke);
let end_rect = p.text(pos, egui::Align2::LEFT_CENTER, "текст", font_id, color);
p.add(shape);                       // «NOTE: all coordinates are screen coordinates!»
p.extend(shapes_iter);              // батчем быстрее множественных add
p.galley(pos, galley, fallback_color);
// clip_rect()/set_clip_rect: расширение клипа «might cause unexpected results» —
// предпочитайте shrink
```

## Свой интерактивный виджет

```rust
let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::click_and_drag());
// или ui.allocate_response(size, sense) -> Response
// взаимодействие — через Response (clicked/dragged/drag_delta/...),
// рисование — painter_at(rect)
```

## Шрифты (латиница/кириллица есть, остальное — добавлять)

`Context::set_fonts(FontDefinitions)` — «Default fonts cover only latin/cyrillic»; новые шрифты активны со следующего пасса. `Context::add_font(FontInsert)` — добавить, не затирая существующие. `FontDefinitions { font_data: BTreeMap<String, Arc<FontData>>, families: BTreeMap<FontFamily, Vec<String>> }` — порядок в `families` и есть порядок fallback'ов; `FontDefinitions::builtin_font_names()` — список встроенных.

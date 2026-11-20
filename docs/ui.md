# Игровой UI — дизайн и план

Основа: **LyShine** (O3DE, Apache-2.0) — модель элементов/компонентов, anchors/offsets,
slices-префабы, UI-анимация; **FyroxEd** (MIT/Apache) — UI-документ как сцена в Rust-редакторе.
Код не портируем, портируем модели. Полный план — Этапы 0–4 (11-16).

## Кастомный курсор игры (11-20, меню «как в Сталкере»)

OS-кастомный курсор через winit `CustomCursor` (не спрайт поверх кадра):
`crates/graphon_app/src/cursor.rs` — декод PNG/.gtex в RGBA8 (кламп 2048px,
`tex_codec::resize_rgba`), кеш по (path, hotspot), apply в **конце App::frame**
(после egui `handle_platform_output`, иначе перезапишет).

- **Источник:** `project.gproj` — `cursor` + `cursor_hotspot` (секция «Курсор»
  окна «Проект»); смена в рантайме — нода `ui-set-cursor` (path/hotspot_x/
  hotspot_y, пустой path — системный курсор).
- **Показ в Play:** курсор по умолчанию захвачен и скрыт — нода
  `ui-cursor-captured` (false = отпустить для кликабельного меню, true =
  захватить обратно). Авто-возврат бесплатен: вход в Play захватывает,
  выход отпускает (app.rs).
- Запросы мира → main: one-shot поля `World::cursor_request` /
  `cursor_capture_request`, drained в конце кадра; создание CustomCursor
  отложенное (`ActiveEventLoop::create_custom_cursor`) — ensure в resumed и
  на RedrawRequested. Реестр 128 → 130 (счётчик combat_tests), app-тест
  `ui_cursor_nodes_write_world_requests`.

## Зафиксированные решения (11-16)

- **Shaping текста:** `cosmic-text` (чистый Rust).
- **Глифы:** MSDF. Не обычный SDF: чёткие углы на малых кеглях. Волна 3
  (11-19) закрыта: тул `font_bake` (glyphux — чистый Rust, ttf-parser уже
  в дереве), формат — см. «MSDF-шрифты» ниже.
- **Атлас UI-текстур:** крейт `etagere` (аллокатор из экосистемы WebRender).
- **Слоение:** отдельная `ui overlay`-текстура (`Bgra8UnormSrgb`, полный размер,
  вне render scale). Композит в `blit.wgsl` (`output_final`) — ui_tex **до**
  egui-оверлея: игровой UI под редакторским в PIE. Бленд premultiplied
  (ONE / ONE_MINUS_SRC_ALPHA), кадр фото (`frame.output.y`) — без UI.
  Очистка `LoadOp::Clear(TRANSPARENT)` каждый кадр (урок «призрака интерфейса»:
  персистентность в ui-текстуру не переносить).
- **Бандинг:** проверяется на спайке градиентным квадом на 10-битном выводе
  (Rgb10a2 + ручной sRGB-EOTF). Дизер в blit добавлять только если бандинг
  виден глазом.

## Формат `.gui` (эскиз, уточняется в Этапе 1.1)

YAML через `serde_yaml_ng` (как `.ges`/`.gmat`). Дерево элементов; элемент =
`transform2d` + список компонентов-данных (LyShine-модель):

```yaml
version: 1
canvas:
  name: hud
elements:
  - name: root
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [40, 40, -40, -40] }
    components:
      - layout_box: { kind: vertical, spacing: 8 }
  - name: health_panel
    parent: root
    transform: { anchor_min: [0, 1], anchor_max: [0, 1], offsets: [0, -80, 260, 0] }
    components:
      - panel: { color: [0.02, 0.02, 0.03, 0.85] }
      - nine_slice: { sprite: "ui/panel.gtex", border: [8, 8, 8, 8] }
  - name: health_label
    parent: health_panel
    components:
      - text: { font: "ui/roboto_msdf", size: 18, value: "HP 100" }
```

Рантайм-компоненты Этапа 1: `Image`, `NineSlice`, `Text`, `Panel`, `Button`,
`CheckBox`, `Slider`, `ProgressBar`, `LayoutBox(V/H/Stack/Grid)`, `ClipRect`,
`Canvas`; волна 11-18 добавила `ScrollView`, `RadioButton`, `Tabs`
(см. «Волна 11-18» ниже).
Layout: anchors (нормированные к родителю) + собственные контейнеры
LayoutBox (taffy отложен — не потребовался).
События: `EV_UI_*` (`graphon_behavior/src/host.rs`), data — путь элемента;
обратно — set-element-prop (путь + свойство + BgValue).

## Волна 11-18: ScrollView/RadioButton/Tabs, Grid, инструменты дизайнера

### Новые виджеты (graphon_ui)

- **ScrollView** `{scroll_x, scroll_y, wheel_step, bar_width, bar_track,
  bar_handle}` — скроллируемая зона: дети смещаются на (−scroll_x, −scroll_y)
  пост-проходом раскладки, экстент контента пишется в `rects[i].content`;
  клип — общая ветка с ClipRect (bake + clip_chain_allows). Колесо над зоной
  скроллит БЛИЖАЙШИЙ ScrollView (`UiRuntime::on_mouse_wheel`, хит не требует
  интерактивности — как в вебе); scroll зажимается в [0, контент−вид] на
  колесе и пост-проходом `ensure_layout` (resize). Роутинг колеса в app.rs
  (Play; мировые канвасы — ближайший рейкаст-хит); в дизайнере колесо —
  зум. Полосы рисуются при `bar_width > 0`, контент больше вида.
- **RadioButton** — как CheckBox (`checked`, `group` + общие поля), включение
  снимает `checked` у всех радио документа с тем же НЕПУСТЫМ group; Change
  «true» только при фактической смене. Фокус/Enter/Space — общий путь.
- **Tabs** `{labels, active, header_height, colors}` — заголовки равными
  долями по верхней кромке rect'а; ИНТЕРАКТИВНА ТОЛЬКО ПОЛОСА заголовков
  (hit режет rect по header_height). Клик по x → вкладка, Change — индекс
  строкой; стрелки по фокусу переключают вкладку вместо перехода (по образцу
  Slider'а), Enter/Space циклит. `active` зажимается к последней вкладке при
  раскладке; из графов пишется числом (`tabs.tabs.active`). Содержимое
  вкладок — обычные элементы рядом/детьми; переключение их видимости —
  свойством `visible` через ui-set-*/биндинги (MVP).
- Property-пути: `scroll_view.scroll_x/scroll_y/wheel_step/bar_width/...`,
  `radio_button.checked/text/group/...`, `tabs.active/header_height/...`.

### TextInput / Dropdown (вторая часть волны 11-18)

- **TextInput** `{value, placeholder, colors: normal/hover/active/caret...}` —
  однострочное поле. Редактирование — транзиентное состояние рантайма
  (`edit: {idx, caret(байты), focus_value}`): клик ставит каретку по
  границам глифов (глиф ≈ символ, MVP), ввод текста — `on_text_input`
  (хост шлёт Ime Commit; 
/\р отфильтрованы), Backspace/Delete/стрелки/
  Home/End — расширением UiNavKey (хост маршрутизирует их в UI только при
  `has_text_edit`), пробел вставляется. Enter — коммит Change + blur; Tab/
  BackTab — коммит (если value изменилось с входа) + шаг фокуса; клик мимо —
  коммит при изменении. Блинк каретки ~1.5 Гц от `advance_time(dt)` (рядом
  с tick_anims в play.rs и в canvas_ui дизайнера; в дизайнере ввод текста
  не роутится — каретка только от клика). Путь: `text_input.value`.
- **Dropdown** `{options, selected, row_height, colors, open(transient,
  skip-serialize)}` — клик открывает список строк ВНИД от кнопки (оверлей
  в z документа; hit() расширяет rect на список, клик мимо закрывает без
  выбора). Выбор строки/стрелки по фокусу шлют Change с ТЕКСТОМ опции и
  `index` выбранного пункта (UiEvent.index → data «index» EV_UI_CHANGE);
  Enter/Space открывают/закрывают; `selected` зажимается при раскладке и
  пишется из графов числом (`dropdown.selected`). В дизайнере варианты —
  многострочный редактор (по строке). Пункты целиком на рантайме меняет
  нода **«UI: пункты списка»** (путь — имя элемента; берёт слоты хоста
  «Перечислить сейвы», пункты «слот — дата»; selected зажимается, список
  закрывается) — через `UiRuntime::set_dropdown_options`, потому что
  `UiValue` не умеет списки. Выбор читается нодой **«UI: при изменении»**
  (событие `ui-change`, фильтр — имя элемента): выходы «значение»,
  «индекс», «путь» — generic-нода «При событии» это не умеет (её
  payload-пины читают фиксированные ключи «f32»/«flag»/…, а UI-шина кладёт
  «value»/«index»).

### LayoutBox::Grid

`kind: grid` + `columns: u16` (0 — авто ceil(√N)) + `row_height: Option<f32>`
(None — равные доли зоны; skip-serialize оба). Ячейки — равные доли зоны
минус spacing; дети-точки без explicit/measured размера занимают ячейку
целиком. Поля только с дефолтами — документы волн 4.1–4.15 читаются без
миграции.

### Инструменты дизайнера (ui_panel.rs)

- **Превью анимаций**: секция «Анимации» боковой колонки (▶/■ на имя),
  тик `tick_anims(stable_dt)` в canvas_ui. Рантайм-мутация — в undo не идёт;
  гасится на смене документа; undo/redoc пересобирает рантайм из документа.
- **Duplicate**: Ctrl+D на канвасе (топовые выделенные: чей родитель не
  выделен) + пункт контекст-меню дерева; ядро `UiDocument::duplicate_subtree`
  (BFS-клоны, свободные имена «panel_2» → база «panel»; ВНИМАНИЕ: вставка
  в вектор сдвигает индексы — собирать клоны, не индексы). Выделение едет
  на копии; undo — общий путь (Command::UiDocument).
- **Align/distribute**: панель «Выровнять» при мульти-выделении (края,
  центры, равные промежутки H/V по bounds выделения). Сдвигает offsets обоих
  краёв на одну дельту — anchors и размер не трогаем.
- **Snap к сетке**: тогл «Сетка» + шаг в шапке; дельта драга квантуется шагом
  (поверх округления к px); линии сетки рисуются по видимой области канваса.
- Страж `ui_panel_wave3_sections_visible` (плавающее окно, высокий экран:
  мульти-выделение + сингл — два прогона).

### Клавиатурная навигация (хвост 4.15 → единый стек)

Навигация идёт в экранный мега-рантайм (Tab/стрелки/Enter/Space, поглощение
по режиму Ui/GameAndUi; редактирующие клавиши — только при текстовом
фокусе). Ранее существовавшая маршрутизация в мировые канвасы
(world_ui_nav по клику) выпилена вместе с самим режимом «В мире».
## Волна 2 (11-19, UX дизайнера): resize-гизмо, превью разрешений, easing из .gecv

### Resize-гизмо (ui_panel.rs)
- 8 ручек (углы + середины краёв) по экранному rect'у единичного выделения
  (зум-независимые квадраты 7 px; мульти-выделение — без ручек, паритет
  anchor-box). Захват ручки идёт ДО проверки «драг над выделенным»;
  курсор меняется по ручке (ResizeEw/Ns/Nwse/Nesw).
- Семантика: край = anchor + offset — ручка правит ТОЛЬКО свои offsets
  (`resize_offsets`: L→offsets[0], R→[2], T→[1], B→[3], углы — пару),
  anchors не трогаются; зажим минимального размера 1 px (край не
  «перепрыгивает» противоположный). Snap и округление px — общие с драгом
  перемещения. Undo: doc_text-снапшоты мерджатся по rel (push_ui_document)
  — драг сливается в одну команду автоматически.

### Превью разрешений + safe-area
- `PanelState.resolution` (по умолчанию 1920×1080): root-size раскладки/
  бейка в дизайнере — смена зум-вписывания (zoom=0 → refit) и
  `set_viewport` (перераскладка anchors нормированы к новому root).
  Пресеты в шапке: 1920×1080 / 1280×720 / 2560×1440 / 1366×768 /
  1170×2532 (портрет) / 800×480. В игре не влияет — канвас на весь экран.
- Safe-area: тогл рисует рамку с отступами 4%/6% по долям (ориентир, не
  абсолют px устройства).

### Easing из .gecv
- `AnimEase::Curve { asset }` — кастомная кривая: хост грузит .gecv и
  отдаёт рантайму LUT (`UiRuntime::set_ease_curve`, 256 сэмплов, паритет
  CURVE_LUT_SAMPLES частиц; Between-режимы детерминированно по r=0.5).
  Загрузка: `world::ui::load_doc_ease_curves` (rebuild_ui И set_doc
  дизайнера — превью сэмплит как игра). Нет LUT — линейный фолбэк.
- Сериализация AnimEase ручная (паритет Component): юниты строкой,
  Curve — `curve: {asset: ...}`; serde_yaml_ng требовал бы `!`-теги.
- Редактора ключей в дизайнере нет (tracks пишутся в YAML) — Curve
  авторится там же; редактор ключей/кривых — отдельная задача.

### Не взято (зафиксировано)
- Растущие VB/IB пасса ui_overlay: device в пассы не проведён (FrameContext
  несёт queue/encoder), нужна инфраструктурная правка стадии; потолок
  8192 квадов кадра недостижим до текстовых списков.

### Тесты
ui_panel +2 (resize_offsets, handle_hit_zones), страж wave1 расширен
опорами волны 2 (Safe area, 1920×1080 — оба варианта окна), graphon_ui
+1 (custom_curve_easing_uses_lut: LUT, фолбэк, round-trip).

## Волна 11-19: Tooltip/ScrollBar/RichText + ноды управления

### Новые виджеты (graphon_ui)

- **Tooltip** `{text, delay_ms(500), font, size, bg, text_color}` — подсказка
  элемента-носителя: после `delay_ms` hover/фокуса рисуется ПОВЕРХ ВСЕХ
  (пост-пас `UiRuntime::emit_tooltip`), бокс = метрики текста + отступы 8px,
  позиция над элементом, у верхнего края — под элементом; кламп по экрану.
  Часы — `advance_time(dt)` хоста (в Play и дизайнере уже гоняются). Пути:
  `tooltip.text/delay_ms/size/bg/text_color`.
- **ScrollBar** `{value 0..1, vertical(true), thickness(10), wheel_step(0.1),
  track, handle}` — самостоятельный 0..1-виджет (внутренние полосы ScrollView
  не тронуты). Драг/клик по треку (прыжок к курсору, как Slider), колесо над
  полосой (фолбэк `scrollbar_hit` после `scroll_hit`), стрелки по фокусу
  (вертикальная — Up/Down, горизонтальная — Left/Right, шаг 0.1); на
  отпускании/колесе/шаге — Change со значением. value зажимается 0..1 в
  `ensure_layout`. Ручка — квадрат `thickness` (доля контента полосе без
  data-source неизвестна — frac-ручки у внутренних полос ScrollView).
  Пути: `scroll_bar.value/vertical/thickness/wheel_step/track/handle`.
- **RichText** `{font, size, segments:[{text, color}], align, wrap}` — текст с
  цветными сегментами: единый шейпинг по склейке сегментов (переносы/кернинг
  через границы честные), глиф красится по байтовому смещению кластера
  (`LayoutGlyph.start`, partition_point по границам сегментов); кэш-ключ
  включает цвета. Тинт глифа = цвет компонента × цвет сегмента (у Text
  сегмент — белый, механика общая). Метрики == plain-раскладка склейки.
  Пути: `rich_text.size/font` (сегменты — только из дизайнера).
- **Text: трекинг и свечение** `{…, letter_spacing(0), glow([0,0,0,0])}` —
  трекинг (letter-spacing, px между глифами; глиф i сдвинут на spacing·i, в
  ширину линии входит замыкающий интервал — как в CSS) и свечение в стиле
  Crysis-меню: `glow` с alpha>0 рисует ПОД основным текстом дубль тех же
  глиф-квадов полупрозрачным цветом (мягкие края MSDF/растра читаются как
  ореол). Кэш раскладок ключуется по spacing; при свечении оба прохода идут
  в прозрачную группу батчера (порог opaque 0.999: основной опущен до
  0.998 — иначе opaque-first сортировка рисовала бы дубль поверх). Пути:
  `text.letter_spacing` / `text.glow`.
- **Panel/Button/Tooltip: скругление углов** `{…, corner_radius(0)}` — px,
  CSS border-radius (эмит зажимает до min(w,h)/2). Раскладка на 7 квадов:
  прямые части — обычные заливки, углы — четверть-диски из процедурной
  SDF-плашки атласа (AtlasKey::CornerPlate, поле 64² + 2px паддинга, диск
  у нижнего правого угла плашки) тою же MSDF-веткой шейдера/CPU-растра,
  что глифы: uv зеркалится под каждый угол (TL/TR/BL/BR), extra =
  (1, r/8) — AA-градиент ~1 px при любом радиусе. Плашка печётся один раз
  при первом скруглённом эмите, дельта уходит в атлас первым bake'ом.
  Общий хелпер emit_rounded_fill (runtime.rs): Panel — заливка целиком,
  Button — фон по hover-состоянию (подпись — глифы поверх), Tooltip — фон
  бокса (текст поверх). Пути: `panel.corner_radius`, `button.corner_radius`,
  `tooltip.corner_radius`.
- **Button: текстуры состояний** `{…, image(""), hover_image(""),
  pressed_image("")}` (11-20, меню как в сталкере) — пути от assets/ (png).
  Задана `image` — фон состояния рисуется текстурой, затинтованной цветом
  состояния (normal/hover/pressed; белый = без тинта); пустая текстура
  состояния падает по цепочке pressed→hover→image; все пусты — цветная
  заливка (прежний путь, corner_radius работает только там). Текстура —
  прямоугольный квад, скругление с ней не работает. Загрузка в атлас —
  вместе с Image/NineSlice при rebuild_ui (load_doc_images); set-путь
  `button.image`/`hover_image`/`pressed_image` из графов работает с уже
  загруженными (упомянутыми в документе) текстурами.
- **Фейд смены сцены** (11-20): нода «Загрузить сцену» имеет data-пин
  «фейд, с» — >0: затемнение → своп на чёрной точке → проявление новой
  сцены (симметрично, линейно). Движок: `World.scene_fade` (SceneFade/
  Phase) тикается в начале play_bg_tick, своп ставит scene_load_request
  тем же тиком (дренаж в конце); `SceneFade::alpha()` пишется в конце тика
  в `UiRuntime.set_fade` — квад поверх ВСЕГО UI (вкл. тултип), полный
  экран, альфа зажата до 0.998 (opaque-first батчера). Сцена без UI: на
  время фейда создаётся синтетический пустой рантайм (пустой doc бывает
  только у него — rebuild_ui пустой мега-док гасит в None; на фини фейда
  синтетический рантайм убирается). В редакторе PIE квад покрывает всё
  окно (UI оконный), не только вьюпорт. Мир между запросом и свопом живёт
  (как в SoC). stop_play гасит недошедший фейд; фаза In переживает
  replace_with_scene (load_play_scene восстанавливает поле — своп
  пересоздаёт World). fade 0/не подключён — прежнее мгновенное.
- Element-level пути: **`элемент.visible`** (бул) — атрибут элемента, не
  компонент; двухчастные пути в set/get_property.

### Рецепт: ScrollBar ↔ ScrollView

Полоса не знает долю контента — синк из графов/биндингом:
`scroll_view.scroll_y = scrollbar.value × (контент − вид)`, контент —
`rects[i].content[1]` (экстент из раскладки); обратно при колесе над зоной.
Для фиксированного контента достаточно константы множителя.

### Ноды .geb (реестр 121 → 124)

- `ui-set-visible` (бул, дефолт-путь `panel.visible`… точнее `элемент.visible`)
  и `ui-set-color` (vec3 → RGB, **альфа=1.0**; точную альфу правит дизайнер)
  — по образцу ui-set-text/number, категория «Интерфейс».
- `ui-get-bool` — чтение булева свойства (дефолт-путь `check.checkbox.checked`).
- Мост BgValue→UiValue в world.rs дополнен Vec3→Color; обратный Color→Vec3
  был (альфа теряется — чтение цвета в граф даёт RGB).

### Тесты

graphon_ui +4 (тултип задержка/кламп/переворот, скроллбар ввод/зажим/пути,
richtext тинты/метрики/round-trip, пути волны), app +1 сквозной
(ui_wave1_widgets_and_nodes_end_to_end), страж
ui_panel_wave1_widget_editors_visible (док+float, полную длину — float).

## Этап 4 — волна 4.13: native-текстура канваса дизайнера (СДЕЛАНО 11-18)

Канвас панели `.gui` рисует GPU вместо CPU-растра `graphon_ui::rasterize`
(тот остался в ядре для тестов):

- **`graphon_render::ui_designer::UiDesignerBaker`** — печать кадра
  `RenderFrame` панельного рантайма в `Rgba8Unorm`-текстуру ТЕМ ЖЕ
  `shaders/ui.wgsl` (премультиплай в fs, бленд ONE/ONE_MINUS_SRC_ALPHA);
  egui-wgpu требует Rgba8Unorm для пользовательских текстур, байты
  совпадают с прежним CPU-растром. Вид — scale+offset панели
  (out_px = design_px·zoom + offset), scissor батчей трансформируется так
  же (паритет rasterize).
- **Ёмкость текстуры растёт удвоением** (старт 1024, предел 8192): пан/зум
  не дергают аллокации; панель сэмплит uv [0..used/cap]. ОЧИСТКА: load-clear
  пасса чистит весь аттачмент (сциссор clear не уважает) — ранний кадр не
  оставляет «фона».
- **КЛЮЧЕВОЙ баг разработки**: NDC конверсия вершин делится на ЁМКОСТЬ
  текстуры, не на используемый кусок — иначе дизайн растягивается на весь
  аттачмент, а uv-подrect сэмплит пустой угол (выловлено нулями в
  readback-смоуке).
- **Канал**: `UiDesignerBakeRequest` едет в `Job::Frame` (≤1/кадр,
  coalesce берёт свежайший); рендер-поток бейкает ДО кодирования кадра
  (submission раньше overlay-пасса egui, который текстуру сэмплит),
  регистрирует/обновляет нативную текстуру (`register_native_texture` /
  `update_egui_texture_from_wgpu_texture` при росте) и отвечает TextureId +
  ёмкостью. Панель держит один pending + рисует прошлую текстуру, пока
  свежая в пути (1 кадр латентности).
- **Атлас панели — ОТДЕЛЬНАЯ 2048² текстура** от игрового `ui_atlas_tex`
  (свой UiRuntime → своя раскладка слотов; инвариант «дельта раньше
  использования», white pixel — первая дельта — смена документа безопасна).
- **Смоук `cargo run --bin ui_designer_smoke`**: headless device, readback
  байтов — премультиплай, глиф-дельты, scissor, очистка между бейками,
  вид (zoom+offset), рост. Атлас кадра СТРОГО 2048² (паритет
  ATLAS_TEX_SIZE; UV нормированы к своей стороне — несовпадение сэмплит
  пустоту). Редакторный смоук GRAPHON_PANEL=ui: панель жива, валидаций нет.

Тесты: app 1101 (страж панели зелёный), build ок. Открытым осталось: >1
world-канвас, полный геймпад-инпут.

## Этап 4 — волна 4.1: порядок канвасов, все типы сущностей, откат мутаций (СДЕЛАН 11-17, закоммичено 8065beb)

- **SceneCanvas { doc, order }** — авторская модель канваса; `GesCanvas`
  в .ges + `order: i32` (0 не пишется — сцены Этапа 3 читаются без миграции).
- **Canvas на всех типах сущностей**: объект, пустышка, камера (огни/декали/
  эмиттеры — по запросу; схема та же: поле + ветки convert/load + инспектор).
  Сбор канвасов в rebuild_ui идёт по трём пулам, сортировка (order, id) —
  выше order выше в z; World::canvas_of(entity) общий для пулов (BgHost,
  реимпорт). Инспектор: общий виджет canvas_section_ui в трёх инспекторах
  (объект через ObjectEdits, пустышка/камера — entity-правка + rebuild);
  DnD .gui — на любой из трёх типов. Префаб-шаблоны несут canvas объектов/
  пустышек.
- **stop_play пересобирает рантайм** (rebuild_ui из ui_src): мутации нод
  ui-set-* за сессию Play сброшены, документы дизайнера из ui_src не тронуты.

Тесты: app 1087 (+order-сортировка canvas_order_sorts_merged_document, +сквозной
канваса пустышки, +откат в stop_play внутри сквозного, round-trip с order и
канвасами на всех трёх типах; страж секции расширен пустышкой/камерой).

### Открыто (Этап 4, следующие волны)

- world-space Canvas (проекция мировых позиций в ui_overlay).
- slices-префабы с overrides, геймпад-ввод (маппинг на UiNavKey), локализация, damage rects,
  native-texture канвас дизайнера.

## Этап 4 — волна 4.2: data-binding var↔свойство (СДЕЛАН 11-17, закоммичено 2340740)

Декларативный мост «переменная графа → свойство элемента канваса» — HP-бары
и счётчики без единой ноды ui-set-*. `CanvasBinding { var, path }` в
`SceneCanvas.bindings` (в .ges — `bindings: [{var, path}]`, пусто не пишется).
Синхронизатор `World::sync_ui_bindings` — в конце play_bg_tick (после тиков
графов): читает `bg_var(entity, var)`, конвертирует BgValue→UiValue
(F32/Str/Bool/Vec3→Color) и пишет `set_property("#<id>/<path>")`. Кеш
`ui_binding_cache` — запись только при изменении (иначе каждый кадр инвалидил
бы раскладку); чистится в rebuild_ui (стоп Play/правки дизайнера = свежая
синхронизация, починенные пути оживают). Ошибки пути — WARN с кешированием.
Инспектор: список биндингов в секции канваса (строки var→path, ✕, «+ биндинг»).

Тесты: app 1088 (+canvas_binding_syncs_var_to_property — OnStart→SetVar 0.42 →
progress_bar.value, повторный тик кеш-стабилен, stop сбрасывает; round-trip
bindings; страж — опоры «+ биндинг» снизу секции).

## Этап 4 — волна 4.3: UI-анимация, ключи по свойствам (СДЕЛАН 11-17, закоммичено 50082a1)

Анимации живут в `.gui` (UiDocument.animations, пусто не пишется):

```yaml
animations:
  - name: fill
    duration: 1.0
    tracks:
      - path: bar.progress_bar.value     # элемент.компонент.поле
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
      - path: panel.panel.color
        keys: [{ t: 0.0, value: [0,0,0,0] }, { t: 1.0, value: [0,0,0,1] }]
```

`AnimValue` — untagged (число → F32, seq×4 → Color; как BgValue). Сэмпл:
зажим крайними ключами, линейная интерполяция (Color по компонентам).
Однократное проигрывание (loop — отложен). Мерж канваса префиксует имена
(`#<id>/fill`) и пути треков — коллизий между документами нет. Запуск —
ноды «UI: анимация»/«UI: стоп анимации» (реестр 117): хост маршрутизирует
имя через canvas_of (префикс #id), тик — UiRuntime::tick_anims из
World::update (те же часы, что у аниматоров; пауза замораживает).
Не биндить анимируемое свойство data-binding'ом — писатели конфликтуют
(последний записавший побеждает; кеш биндинга не спасает).

Тесты: graphon_ui 20 (+sample/lerp/зажим/merge-префиксы), app 1089
(+ui_anim_plays_from_graph: OnStart → ui-play-anim → update(0.5) середина
трека → update(0.6) финал).

## Этап 4 — волна 4.4: клавиатурная навигация фокусом (СДЕЛАН 11-17, закоммичено fc0b649)

Основа геймпад-навигации (геймпад маппится на те же UiNavKey, когда
появится ввод геймпада). Ядро: `UiRuntime::focus` + `on_key(UiNavKey)` —
Tab/Shift+Tab/стрелки двигают фокус по видимым кнопкам (цикл по порядку
документа = порядок табуляции), Enter/Space рождают событие Click по
фокусу; `has_focus`/`has_focusable` для хоста. Визуал: Focused = hover-цвет
кнопки; мышь важнее — наведение на элемент снимает фокус. Маршрутизация
(app.rs, только Play): режим Ui — навигационные клавиши съедаются целиком;
GameAndUi — UI играет параллельно без поглощения, а Enter/Space без фокуса
не съедаются (пробел остаётся игре). Маппинг по PhysicalKey (раскладка не
важна).

Тесты: graphon_ui 21 (+keyboard_focus_navigates_and_activates), app 1090
(+keyboard_focus_click_reaches_graph: Tab→Enter → EV_UI_CLICK → граф
меняет label — путь событий идентичен мыши).

## Этап 4 — волна 4.5: loop/ping-pong анимаций (СДЕЛАН 11-17, закоммичено 7211dff)

`UiAnim.mode: AnimPlayMode` (once — дефолт, не пишется; loop; ping_pong —
snake_case serde). Тик: loop — часы по модулю duration, ping_pong —
треугольная волна (cycle % 2d, вторая половина развёрнута). Циклические
анимации не снимаются с активных сами — только stop/rebuild (stop_play).
Сэмпл-фаза всегда в [0, duration] — ключи зажимаются как раньше.

Тесты: graphon_ui 22 (+ui_anim_play_modes — YAML mode, фазы loop 1.4→0.4,
ping_pong 1.5→0.5/2.5→0.5, once прежний зажим). app 1090 не изменился.

## Этап 4 — волна 4.6: easing + события по оси анимаций (СДЕЛАН 11-17, не закоммичено)

Easing на ключах (`ease:` на сегмент к следующему ключу; linear дефолт не
пишется; ease_in/ease_out — квадратичные, ease_in_out — smoothstep, step —
дискретный переход). События оси: `events: [{t, name}]` в UiAnim — в момент
прохода уходят в шину .geb как EV_UI_ANIM_EVENT (data.path = имя события,
data.value = имя анимации; «При событии» ловит по имени, target = сущность
канваса). Стрельба по фазам: loop — каждый цикл, ping_pong — на обоих
проходах (пересечение offset + k·period ∈ тику).

Тесты: graphon_ui 24 (+ui_anim_easing_shapes_interpolation: ease_out выше
линейной, step держит ключ; +ui_anim_events_fire_on_axis: once/loop/
ping_pong стрельба), app 1091 (+ui_anim_event_reaches_graph: ось → шина →
«При событии» → смена label).

## Этап 4 — волна 4.7: Image + NineSlice (СДЕЛАН 11-17)

Компоненты картинок в UI-атласе. `image: { texture, color }` — квад слота +
тинт; `nine_slice: { texture, insets: [l,t,r,b] (px исходника), color }` —
сетка 3×3: углы 1:1 в px, рёбра/центр растянуты; insets, не влезающие в rect
по сумме, сжимаются пропорционально (fit_edges — углы не налезают). Точечные
элементы меряются в натуральный размер слота (пустые offsets → auto-size).

Загрузка: путь — от `assets/` (паритет ключей шрифтов; не assets/-префикс
читателя .ges — .gui читают как написано). `rebuild_ui` собирает уникальные
rel из мега-документа, декодит PNG (`gltf::decode_png_rgba_bytes`, png 0.18
уже в app) и кладёт в атлас ДО первой раскладки (`Atlas::image_slot`, ключ
`AtlasKey::Image(rel)`); битый файл — WARN, квад не печётся. `set_property`
покрывает `image.color`/`nine_slice.color` (текстуру из графа менять нельзя —
нужна загрузка файла; insets — только дизайнер, UiValue без vec4).

Дизайнер: редакторы в component_editor (текстура + тинт / текстура + кромки +
тинт), добавление через «＋ Компонент». Страж
ui_panel_inspector_component_fields_visible расширен: хвост «Кромки» — опора
нижнего сгиба; полную длину гоняет только плавающее окно (док — нижняя
панель 440 px, хвост под валиком по определению), окну — persist-rect
1100×1300 на экране 1400 (ловушка №7: окно клэмпится к screen_rect).

Тесты: graphon_ui 27 (+image_component_roundtrip_and_quad_uv: round-trip,
квад после invalidate при поздней загрузке слота, auto-size 8×6;
+nine_slice_bakes_nine_quads_with_inset_uvs: сетка {0,10,90,100}×{0,8,52,60},
4 UV-грани по оси; +nine_slice_insets_shrink_to_fit: 10+10>12 → кромки по 6),
app 1092 (+ui_image_loads_into_atlas_on_rebuild: rebuild_ui грузит PNG в
атлас и печёт квад; битый путь — без слота; тест под cwd-гардами CWD_LOCK +
set_current_dir в корень воркспейса — параллельные cwd-тесты крутят каталог
процесса, load_ui_image резолвит assets относительно cwd).

## Этап 4 — волна 4.8: локализация UI (СДЕЛАН 11-17)

`SceneData.ui_lang` (дефолт "ru", в .ges не пишется) — код языка словаря
`assets/ui/loc/<lang>.yaml` (flat map ключ→строка, serde_yaml_ng).
`rebuild_ui` после мержа мега-документа проходит Text.value/Button.text:
значение с '@' резолвится по словарю (проход ДО сборки шрифтов — шейпится
переведённая строка); нет ключа/словаря — WARN раз на rebuild, ключ
остаётся. Секция «Интерфейс» в инспекторе «Мира» («Язык UI»): правка
мутирует world.ui_lang + touch + rebuild (undo нет — паритет секции
«Небо»); страж `ui_lang_section_visible_headless_both_variants` (панель
«Сведения» при выделенном узле «Мир», док-экран 4000 — список секций
длиннее стража тумана, опоры «Язык UI»+«Полномочия» снизу сгиба).

Рефактор загрузок UI (кровью флака): `ui_assets_root()` — в cfg(test)
абсолютный путь от CARGO_MANIFEST_DIR, в проде — относительный assets.
Тесты 4.7/4.8 сняты с chdir+CWD_LOCK: chdir-тесты флакали соседние UI-тесты
(чужой cwd ломал загрузку demo.gui → рантайм без элементов). Ловушка
test-infra-cwd дополнена: новые UI-загрузки обязаны идти через
ui_assets_root, не через голый ASSETS_ROOT.

Тесты: app 1095 (+ui_lang_round_trip: дефолт не пишется/en round-trip/
старый .ges без поля → ru; +ui_loc_resolves_at_keys_on_rebuild: словарь на
диске → резолв @start/@quit, @missing остаётся, смена словаря + rebuild →
новые строки), страж секции — оба варианта окна.

## Этап 4 — волна 4.9: геймпад-навигация UI (СДЕЛАНО 11-17)

`gilrs` в graphon_app: App хранит `Option<Gilrs>` (new → warn при ошибке
бэкенда, навигация просто неактивна). Опрос в `App::frame` внутри Play
(до play_update): ButtonPressed/ButtonRepeated → `pad_button_nav`
(DPad×4 → стрелки, South → Enter; East/North/Start не маппим — «отмена/
меню» конвенции игры), оси LeftStick копятся за кадр и применяются одним
пакетом через `PadStick` (квантование 8-way порогом 0.5 по доминантной
оси, +Y вниз; автоповтор своим таймером 400/120 мс — у осей в gilrs
повторов нет, дробный поток AxisChanged иначе дёргал бы фокус). Клавиатура
и геймпад идут общим `ui_nav_dispatch` (паритет 4.4: режим Ui съедает,
GameAndUi параллельно, активация без фокуса не съедается). Игра геймпад
пока не читает — поглощение только в режиме Ui. Полный инпут-стек
(InputState/триггеры/rumble) — отдельной задачей. Ловушка: в gilrs 0.11 у
Gilrs нет update() — next_event сам обновляет состояние.

Тесты: app 1097 (+2: маппинг кнопок — DPad/South маппятся, East/Start/
триггеры нет; квантование стика — порог/доминантная ось/повтор 400/120/
сброс в мёртвой зоне).

## Этап 4 — волна 4.10/4.15: world-space Canvas — ВЫПИЛЕН (11-18)

Режим «В мире» (CanvasSpace::World, квад в 3D-мире, ввод рейкастом,
пассы ui_world_bake/ui_world_quad, отдельная текстура на канвас) выпилен
по решению пользователя: единственный реальный случай использования за
историю — случайный квад из live-сессии (инцидент 11-18); стоимость
содержания второго стека (двойная маршрутизация каждой фичи UI, 2 пасса,
текстура + квад-VB на канвас) не окупалась. Остался ОДИН экранный стек
(Screen Space – Overlay, паритет дефолта Unity). Снесено: SceneCanvas.
space/world_size (старые .ges с этими ключами читаются — serde игнорирует
неизвестные поля, канвас становится экранным), World.ui_world/WorldCanvas,
world_canvas_pointer + мировые ветки ввода app.rs (мышь/колесо/Ime/nav),
пассы 8d/8e и ресурс «ui world» (RENDER_PIPELINE §4), шейдер ui_quad.wgsl,
data-binding/хост-маршрутизация по space, чекбокс «В мире» в аутлайнере,
тесты мировых канвасов. Если «интерфейс на объекте» понадобится —
делать точечно (billboard-якорь для экранного канваса), не вторым стеком.

## Этап 4 — волна 4.11: damage-skip неизменного кадра (СДЕЛАНО 11-17)

`UiRuntime.dirty` (Этап 4.11): мутации ставят — set_property/invalidate/
set_viewport/on_mouse_move/on_mouse_button/on_key/play_anim/stop_anim/
tick_anims при непустых активных; bake сбрасывает и пишет флаг в
`RenderFrame.changed`. Пасс ui_overlay при
changed=false пропускает upload VB/IB и Clear — таргет хранит прошлый
кадр (статичный UI: ноль записей в GPU; hover/анимации делают кадр
грязным сами). CPU bake кадра по-прежнему каждый кадр (extract) — дёшево.

Тесты: graphon_ui 28 (+bake_reports_changed_only_on_mutations: два bake
подряд — второй unchanged; set_property/hover/play/tick/stop/навигация —
changed). Гигиена: временный tmp_dump_terrain_fragment помечен #[ignore]
(паниковал после записи дампа по дизайну — Suite красная с ним).

### Открыто (Этап 4, следующие волны)

- (пусто — волны 4.7–4.11 закрыты)
- native-texture канвас дизайнера (отложено — CPU-растр 60 fps, риски
  register_native_texture).

## Этап 4 — волна 4.12: CheckBox/Slider + фикс «Сохранить» дизайнера (СДЕЛАНО 11-18)

**CheckBox/Slider** — первые интерактивные виджеты после Button:
- `checkbox: { checked, text, font, size, box_size, normal, hover, check,
  text_color }` — бокс слева по центру, при checked внутренняя заливка
  `check`-цветом (галка-символ шрифтом не гарантируется). Клик/Enter/Space
  по фокусу тоглят и шлют Change; Click (подпись) уходит как у кнопки.
- `slider: { value, min, max, step (0 — непрерывно), track_height,
  handle_size, fill, back, handle }` — drag мышью (value с нажатия, трек
  кликабелен), стрелки на фокусе шагают ±step (±1% диапазона при step=0),
  Change на отпускании/шаге. Значение зажимается в диапазон (безопасный
  порядок min>max), квантуется по step.
- `UiEventKind::Change` → `EV_UI_CHANGE` (host.rs): data.path — элемент,
  data.value — "true"/"false" или число строкой; у Dropdown также
  data.index — индекс выбранного пункта (число F32).
- Пути свойств: `checkbox.checked` (первый bool-путь — макрос bool_field!),
  `checkbox.text`, `slider.value/min/max/step/...`. Фокус-навигация
  (Tab/геймпад) охватывает оба виджета (is_interactive вместо is_button).
- Дизайнер: редакторы в component_editor, «＋ Компонент» — оба вида.

**Фикс «Сохранить»**: resolve_asset_path_in (gltf.rs) для НОВОГО файла
фолбэчился в голый относительный путь — сейв бланк-документа писал
`<CWD>/ui/*.gui` мимо assets/ (файл «не появлялся»; тот же паттерн у
behavior_panel). Фолбэк → root.join; абсолютные пути не тронуты. Тест
resolve_asset_path_new_file_goes_under_root.

Гигиена: get_component_field "button.pressed" возвращал text_color — попутно
исправлено (реальный баг того же match'а).

Тесты: graphon_ui 31 (+checkbox_click_toggles_and_emits, +slider_drag_
updates_value_clamped, +checkbox_slider_property_paths), app +1
(resolve_asset_path_new_file_goes_under_root).

## Этап 3 — компонент Canvas на сущности (СДЕЛАН 11-17, закоммичено 0728e01)

Модель: `SceneObject.canvas: Option<String>` (rel-путь `.gui`) → в файле
`GesNode.canvas: Option<GesCanvas>` (uid+path по образцу behavior-ссылок;
дефолт не пишется — golden и старые сцены не тронуты). Пока только у объектов
(kind: mesh). WorldObject.canvas — зеркало для рантайма.

**Архитектура — один рантайм-мега-документ** (а не N рантаймов: у них были
бы конфликтующие атласы в одной GPU-текстуре и дубли ввода/бейка). Мир
собирает `World.ui_src: BTreeMap<rel, UiDocument>` (глобальный ui_doc +
канвасы объектов; правки дизайнера кладутся туда же строкой) и `rebuild_ui()`
сливает всё в один UiRuntime: глобальный документ первым, канвасы в порядке
возрастания id с префиксом `#<id>/` (`UiDocument::append_prefixed` — ядро):
synthetic-root на весь экран + переименование имен/parent'ов. Рендер-пасс,
бейк, ввод (app.rs) и viewport — БЕЗ изменений: канвас позже в векторе =
выше в z. События: путь `#<id>/btn` в шине разбирается на target=сущность
(«При событии» на ней ловит, чужие с target-фильтром отсекают) и path без
префикса. Ноды ui-set-*/ui-get-* берут `entity` (self_id графа): у сущности
с Canvas адресуют `#<id>/<путь>`, иначе глобальный UI (паритет Этапа 1).

Инструменты редактора: секция «Игровой UI» в инспекторе объекта (пикер .gui
по asset_db + «Снять»; правка через ObjectEdits — undo бесплатно, ребилд
рантайма в apply), DnD .gui из браузера на объект (AssetKind::UiDocument,
undo push_entity_edit), реимпорт .gui вотчером ловит и канвасы
(reload_ui_doc_if_active).

Сквозной тест: `canvas_click_through_graph_relabels` — клик по кнопке канваса
→ EV_UI_CLICK target=сущность → «При событии» → ui-set-text → текст label'а
своего канваса сменился (путь с префиксом). Страж: `canvas_section_visible_
headless_both_variants` (док + плавающее окно; экран 1400 и saved_rect окна
1300 — секция в хвосте инспектора). graphon_ui 19 тестов (+append_prefixed:
префиксы/перелинковка/атомарный конфликт/z-порядок).

### Открыто (Этап 4)

- Мутации UI, сделанные в Play, после Stop не откатываются (паритет Этапа 1,
  снимок мира UI не касается) — пересбор в stop_play, если станет мешать.

### Ловушки Этапа 3

- **Читатель .ges даёт assets/-префикс**: asset_key_into дописывает "assets/",
  писатель asset_ref снимает — round-trip симметричен, но в памяти после
  чтения путь с префиксом (как у behavior_graph — не путать с apply_patch,
  который ставит голый).
- **Страж хвостовой секции**: инспектор объекта длинный — секция ниже валика
  скролла при 900 px; док-проверка на высоком экране (1400), плавающему
  окну — capture_float_rect высокого rect.

## Этап 2 — дизайнер `.gui` (СДЕЛАН 11-17, закоммичено cbf47d3)

Панель «Интерфейс» (`crates/graphon_app/src/ui_panel.rs`), пара док/окно по
образцу behavior_panel: `PanelState { ensure_loaded, save, check_external }`,
DockSpec «ui_editor_dock», тоггл в рельсе, персистентность (ui_editor_open/
docked в UiPrefs, GRAPHON_PANEL=ui), двойной клик по .gui в браузере.

- **Канвас — CPU-растеризатор бейка** (`graphon_ui::rasterize`), НЕ readback:
  ядро renderer-agnostic, атлас и так на CPU — rasterize кладёт кадр в
  egui::TextureHandle (60 fps, ноль GPU-пайплайна; плановый «offscreen +
  readback» из п. 2.2 заменён, v2 native texture остаётся открытым).
  Блендинг «over» с прямой альфой — паритет с fs_ui.
- Референс-разрешение канваса DESIGN_RES 1920×1080 (anchors нормированы к
  нему); зум колесом к указателю, панорама СКМ (перехват в frame.rs, как у
  шейдер-графа), вписывание при первом кадре.
- Превью-состояния бесплатно: рантайм дизайнера гоняется теми же
  on_mouse_move/on_mouse_button, что и в игре (hover/pressed кнопок), события
  дренятся в никуда.
- Выделение: клик по канвасу (element_at — любой элемент, z = порядок в
  векторе), ctrl/shift — мульти; драг двигает offsets всех выделенных (снап
  к целым px экрана), undo-командой сливается по rel.
- Гизмо: рамка элемента + anchor-box (parent·anchors, оранжевый) с линиями
  углов к rect'у (визуализация offsets, как Godot/LyShine).
- Дерево: корни→дети, выделение, контекстное меню (добавить дочерний любого
  шаблона / удалить поддерево), D&D-репарент (драг строки → отпускание над
  целью, защита от циклов в UiDocument::reparent).
- Инспектор: имя (rename с перелинковкой детей), видимость, anchors/offsets,
  редакторы полей всех 7 компонентов (color_edit_linear из sg_blackboard —
  единый sRGB↔linear с остальным редактором), добавление/удаление
  компонентов без дубликатов одного вида.
- Регистрация формата: MetaKind::UiDocument + classify «gui» (meta_kind_of) +
  AssetKind::UiDocument (браузер: иконка, тайл, фильтр, subdir `ui`);
  reimport-arm в world/assets.rs — активный ui_doc пересобирает рантайм
  (reload_ui_doc_if_active), чужой — только запись в базе; rename в fs_ops
  ведёт за ui_editing.
- Undo: Command::UiDocument (merge по rel) — применение пересобирает рантайм
  активного документа из снапшота (без диска; файл пишет «Сохранить»).
  Ограничение паритетно behavior-панели: открытая панель после undo/redo
  держит свой документ до перезахода.
- Стражи egui-layout-guard: `ui_panel_visible_headless_both_variants`
  (док+плавающее, опорные снизу сгиба) и `ui_panel_inspector_component_fields_visible`
  (полная длина инспектора — плавающее окно: док 440 px упрётся в валик
  скролла, хвост под ним по определению не рендерится).

Тесты: graphon_ui 16 (+растеризатор 5, мутации документа), app 1082
(+стражи 2). Билд debug чист по новым файлам.

### Ловушки Этапа 2 (кровью выжжено)

- **etagere-прямоугольник ≠ запрошенный размер**: полка (shelf) выделяется
  с запасом по высоте; UV-rect слота по `rectangle` растягивал глиф на
  пустоту (GPU и CPU рисовали нижнюю часть глифа пустотой). Слот хранит
  запрошенные w/h. Пойман растеризатором (ожидание 200 → факт 100).
- **white_uv диапазон «центр..край»**: большой квад заливки под LINEAR
  семплил соседний тексел на дальней кромке (панели тусклели по краю у
  GPU-пасса тоже!). Фикс — вырожденный UV (все углы в центре тексела):
  любой фрагмент квада любого размера = ровно белый тексел.
- ScrollArea боковой колонки внутри `ui.horizontal` режет контент по высоте
  строки (ловушка №1 скилла) — колонка через `egui::Panel::right` (как у
  shader_graph_panel), канвас берёт остаток.
- Хвост инспектора в доке 440 px под валиком скролла не существует в shapes
  (ScrollArea не раскладывает невидимое) — страж полной длины только на
  высоком плавающем окне, у дока опорные из видимой части.
- `TextureHandle::set` требует &mut — из-за `&panel.tex` нужен локальный
  `let mut tex = tex.clone()` (клон — дешёвый Arc).
- Двойной заём session в show_core: add_toast мутирует session целиком —
  тосты собирать локально и публиковать после последнего использования
  panel (паттерн behavior_panel).
- Рамка/растр канваса «отставали» от переноса плавающего окна: origin
  абсолютен и считался один раз. Фикс — дельта-перенос origin за движением
  canvas_rect каждый кадр (приём snarl_viewport_shift шейдер-графа).
- Вылет при сильном зуме: растр рос как design·зум (зум 4× → 7680×4320 ≈
  132 МБ на каждый кадр в TextureHandle::set) — выше лимита текстуры
  адаптера. Финальное решение: растеризуется только ВИДИМЫЙ кусок дизайна
  (canvas_rect ∩ design в дизайн-координатах) в полном зуме — размер вывода
  ограничен экраном, чёткость на любом зуме, лимит недостижим.

## Этап 1 — рантайм-ядро (СДЕЛАН 11-17, закоммичено cbf47d3)

Крейт `crates/graphon_ui` (renderer-agnostic, deps: etagere + cosmic-text):
- **model**: `.gui` (serde_yaml_ng); Component — ручная serde (одиночная map
  `panel: {...}`, без `!`-тегов); Panel/Text/Button/ProgressBar/LayoutBox(V/H/
  Stack)/ClipRect; Image/NineSlice/CheckBox/Slider — следующие волны.
- **layout**: anchors LyShine (offsets y-down `[left, top, right, bottom]`,
  край = anchor-точка + offset) + контейнеры; точечные дети (anchor min==max)
  в LayoutBox кладёт контейнер (explicit offsets > measured > stretch).
- **batch**: квады → VB/IB (px, конверсия в NDC — в пассе по rt.full_size!),
  opaque-first, сплиты по scissor (ClipRect-цепи).
- **text**: cosmic-text (FontSystem с пустой fontdb — шрифты из assets/fonts,
  «default» → roboto-regular.ttf, Apache-2.0 через jsdelivr; family первого
  шрифта — дефолт, пустая db не резолвит sans-serif-fallback!). Глифы двух
  путей: bitmap (swash-растр 1:1) и MSDF-плашки — см. «MSDF-шрифты».
- **runtime**: UiRuntime (RefCell в World) — hittest/click/hover с учётом
  clip-цепи, set/get_property "элемент.компонент.поле", bake → RenderFrame.

Интеграция: `settings.ui_doc` в .ges → World (load.rs) → extract bake →
RenderSnapshot.ui → пасс ui_overlay (дельты атласа write_texture, VB/IB
write_buffer, scissor-батчи) → blit.wgsl (ui_tex binding 3 bgl_blit И bgl_rcas,
бленд premultiplied ДО egui). Ввод: app.rs window_event (только Play,
режим UiInputMode: Ui поглощает попадания). События: EV_UI_CLICK/HOVER → шина
play_bg_tick; ноды ui-set-text/ui-set-number/ui-get-text/ui-get-number
(BgNodeCategory::Ui, реестр 115). Демо: assets/ui/demo.gui (панель по центру —
углы заняты панелями egui, которые рисуют поверх игрового UI!).

### MSDF-шрифты (волна 3, 11-19)

Пайплайн: `cargo run --bin font_bake -- assets/fonts/roboto-regular.ttf
assets/fonts/default.gtex [--plate 48] [--range 4] [--chars "строка"]`
(glyphux — чистый Rust, генерация редкая). Набор по умолчанию: printable
ASCII + кириллица. Выдача — `.gtex` (level 0 = атлас квадратных плашек,
RGB = поля расстояний, A = 255, **srgb = false — поля данные, не цвет**) +
хвостовой чанк `GFNT` (таблица: plate-rect, inner-rect в плашке, bounds в em
y-up, advance, range_em). Старый `read_gtex` чанк игнорирует — чтение
старых файлов не ломается.

Подключение: ключ шрифта в `.gui` ищет `{key}.ttf` (шейпинг cosmic-text) и
опционально `{key}.gtex` (плашки) в assets/fonts. Глиф, есть он в таблице,
кладётся квадом из em-bounds (носик origin'а swash не участвует — малые
кегли ровнее bitmap-пути); глифа нет — bitmap-фолбэк.

Рендер: плашка копируется в etagere-атлас ОДИН раз на (шрифт, glyph_id) —
на все кегли; вершина несёт `extra = (msdf-флаг, screen px_range)`,
stride 40 (pos2/uv2/color4/extra2; три места в graphon_render: пайплайн
frame_init, упаковка passes/ui, бейкер ui_designer). Край —
median-триселект ПОСЛЕ билинейного сэмпла: `a = clamp(0.5 + (median −
0.5)·range)`, rgb из тинта (поля — не цвет). CPU-растр дизайнера —
та же формула (`graphon_ui::rasterize`), паритет проверен GPU-смоком
`ui_msdf_smoke` (8 пикселей внутри штриха, ±2 байта).

Ловушки (кровью): (1) inner-rect = проекция bounds БЕЗ поправок на
полпикселя — texel-координаты glyphux (центры в n+0.5) совпадают с
непрерывными image-координатами uv (±0.5 плашки = систематический сдвиг
края на дробный px); (2) строки readback кратны 256 (stride ≠ W·4);
(3) первый bake смока нельзя бросать — дельты атласа пропадут (в приложении
каждый bake едет в пасс); (4) image-строки плашки top-to-bottom, y-down —
совпадает с etagere/uv, инверсии не нужно (font-шейпы glyphux y-up,
`inverse_y = false`).

Тесты: graphon_ui 54 (+5: em-bounds-квад, слот-плашка в bake, median3,
CPU median внутрь/наружу/край), app +3 (GFNT round-trip, выпечка 2 глифов
+ round-trip до MsdfFont, glyph_id == cosmic glyph_id).

Тесты: graphon_ui 10 (anchors/layout/батчер/клик/clip/props/шейпинг), app
1080 (+ui_doc roundtrip, мост BgHost↔UiRuntime, события в шине), render 611.

### Ловушки Этапа 1 (кровью выжжено)

- **Координаты UI — оконные, не вьюпортные**: панель в (24,24) оказывается
  ПОД левой панелью egui «Параметры». Дебаг readback текстуры vs скриншот.
- **rt.full_size ≠ target_size**: при SSAA (render_scale 2) internal ×2 —
  конверсия px→NDC и scissor только по full_size.
- **serde_yaml_ng enum'ы**: требуют `!`-тегов — Component сериализуется ручной
  map'ой; TextAlign/LayoutKind — rename_all snake_case.
- **cosmic-text 0.19**: set_text БЕЗ font_system; LayoutRun.glyphs напрямую,
  line_top для высоты (боксы глифов baseline-относительные — по ним высота 0);
  swash Image: data/content/placement (left, -top).
- **write_texture/write_buffer из пасса**: FrameContext таскает queue.
- egui overlay и ui overlay — ОБА Bgra8UnormSrgb, premultiplied, ручной
  sRGB-EOTF в blit для 10-битного свопчейна.

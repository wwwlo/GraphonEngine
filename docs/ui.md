# Игровой UI — дизайн и план

Основа: **LyShine** (O3DE, Apache-2.0) — модель элементов/компонентов, anchors/offsets,
slices-префабы, UI-анимация; **FyroxEd** (MIT/Apache) — UI-документ как сцена в Rust-редакторе.
Код не портируем, портируем модели. Полный план — Этапы 0–4 (11-16).

## Зафиксированные решения (11-16)

- **Shaping текста:** `cosmic-text` (чистый Rust).
- **Глифы:** MSDF. Офлайн-тул — Rust-порт msdfgen (генерация редкая; конкретный
  крейт выбирается в Этапе 1.4). Не обычный SDF: чёткие углы на малых кеглях.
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
`CheckBox`, `Slider`, `ProgressBar`, `LayoutBox(H/V/Stack/Grid)`, `ClipRect`, `Canvas`.
Layout: anchors (нормированные к родителю) + `taffy` внутри LayoutBox.
События: `EV_UI_*` (`graphon_behavior/src/host.rs`), data — путь элемента;
обратно — set-element-prop (путь + свойство + BgValue).

## Этап 2 — дизайнер `.gui` (СДЕЛАН 11-17, не закоммичено)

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

## Этап 1 — рантайм-ядро (СДЕЛАН 11-17, не закоммичено)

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
  шрифта — дефолт, пустая db не резолвит sans-serif-fallback!). Bitmap-растр
  в атлас (shortcut: без MSDF — волна текста).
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

---
name: editor-ui-topic
description: Редактор GE — действующие правила, нерешённые UX-задачи и опасные места
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# UI редактора

Сжато 2026-11-29; 89 старых журнальных блоков заменены актуальной сводкой. Резервная копия сохранена.

## Действующие решения
- Esc вне Play не закрывает редактор; Ctrl+O открывает rfd `.ges` через dirty guard (`cd0d116`). В Play Esc — игровая клавиша, не выход; см. [[game-ui-implementation-plan]].
- Ребиндинг ~50 редакторских хоткеев хранится в `EditorSettings.hotkeys` (`6da25cd`), matching по `PhysicalKey`/Chord. Волна 2 не закрыта: панельные SG Ctrl+C/V/D, outliner Delete/F2, browser Delete, UI Ctrl+D перевести на общую карту.
- Play menu умеет стартовую сцену и последний save. `PlayReturn` должен сохранять identity сцены, camera views и UI до подмены; dirty после «не сохранять» не сбрасывается.
- Outliner footer удалён, спавн — в ribbon. Не использовать платформенные emoji: часть символов отсутствует в editor fonts; иконки — `RibIcon`/Painter.
- Snarl `NodeId` — slab slot, не model `node.id`; удаление/замену нод делать по фактическому слоту (`c756596`).
- Консоль: ring buffer 1000, `windows_subsystem="windows"`, stdout→Info, stderr→Error через `CreatePipe/SetStdHandle` (запись 11-26 была uncommitted). env_logger редактора нельзя направлять обратно в redirected stderr — дублирование. Chunk reader публикует неполную строку сразу и дополняет запись по seq.
- Windows cursor Locked: использовать `DeviceEvent::MouseMotion`; `CursorMoved` и SetCursorPos не работают. Синтетические UI-тесты и CUA-ограничения — [[live-ui-testing-cua-traps]].
- Любая layout-правка — dock+floating guard, ppp=2 для window-growth регрессов, опоры ниже сгиба: [[egui-layout-guard-skill]]. Наличия `TextShape` в `full.shapes` недостаточно: для ширинного клипа проверять `Rect::from_min_size(t.pos, t.galley.size()) ∩ c.clip_rect`; тест должен сохранять штатную ширину панели, а не маскировать обрезку широким float-rect.
- Окно «Частицы» удалено 2026-11-30 (`911d924ea`): настройки выбранной системы и `.gecv`-пикеры живут в `editor/inspector/inspect_particles.rs` внутри «Параметров»; Ctrl+P/ToggleParticles и старые UiPrefs-поля сняты. После спавна система выделяется и открывает «Параметры», удаление — общее `delete_selected`. Пикер разнесён по строкам/`horizontal_wrapped`, params-правка сохраняет поворот/масштаб `local`. Проверки: 1365 lib-тестов, clippy all-targets и GPU curve_smoke зелёные; живой редактор не запускался. Подробности [[particles-topic]].
- Asset Browser DnD 2–8 закоммичен `3dcd700` 2026-11-30: transient `AssetDropPreview`, финализация drop в конце UI-кадра, цели папок/Hierarchy/Inspector/viewport, batch move и Ctrl/command-copy всего файлового выделения, свежий UID у копий, перенос `.meta`/`.paint`/runtime, selection remap и auto-scroll tree/grid. Папки в batch не переносятся; AnimationClip поля нет; Inspector canvas только заменяет существующий. Полный `cargo test --workspace` зелёный (76 suite, 0 failed), `git diff --check` чистый; финальные clippy/debug build и живой drag не выполнялись. Все 48 файлов включены по явному «закоммить всё»: также иконка панели задач, `test_terrain`, новые PNG и `.runtimes`.
- Ловушки пакета: headless drop-target тест должен прогреть UI, нажать на ИСТОЧНИКЕ и затем двигать зажатый pointer к цели — press непосредственно на новой цели дал ложный `contains_pointer=false`. `report_assignment(session, assign_drag_to_viewport(..., session))` даёт двойной mutable borrow — результат вычислять в local. При переносе runtime на Windows `ReadDir` должен быть dropped через scope до `remove_dir`; нельзя двигать iterator в `flatten()` и затем вызывать `drop(entries)`.

- Footsteps UI (2026-11-30, `040ed929c`): «Проект» → «Поверхности» содержит каталог walk/run/land, RGBA-палитру и бюджеты; инспектор объекта — object/submesh bindings и `FootstepRig`; `.gmat` — sound surface combo; кисть — RGBA-пресеты. Стабильные ID read-only и уникальны при создании, удаление только через подтверждение с очисткой default/palette. Clip picker сохраняет uid, использует короткую подпись пути и resolver для preview; длинный путь не выталкивает ▶/✕. Пресеты принудительно включают Paint и меняют не только surface data, но и визуальные RGB/альфу — это отражено в подсказке/docs. Dock+floating guards раскрывают набор с длинным клипом; delete test реально проверяет подтверждение и очистку ссылок.

## Цвет навмеша (2026-12-03; в master `b7f38602`)

- «Настройки» → «Вьюпорт» → «Цвет навмеша» редактирует сохраняемый
  `ViewportPrefs.navmesh_color: [u8; 4]`; дефолт `[217, 97, 97, 255]` с serde-default,
  поле проходит через `EditorSession.viewport_snapshot/apply_ui_settings` и тестовые
  конструкторы. Острова получают hue-сдвиг золотого сечения от базы в `Hsva`.
  Ахроматическая база законно даёт одинаковые оттенки; tooltip это оговаривает.
- По визуальному отзыву пользователя слабый навмеш усилен: alpha настройки теперь
  масштабирует заливку 112 (44%, раньше 46/18%); границы — не белые 90, а цвет
  соответствующего острова с alpha 220, ширина 0.6 вместо 0.4. Причина — низкий
  контраст на светлой сцене; не возвращать бледную заливку/белые грани.
- Использовать `color_edit_button_srgba_unmultiplied` прямо с `[u8; 4]`, не
  ручной `Color32::from_rgba_unmultiplied → to_srgba_unmultiplied`: первый вариант
  теряет RGB при alpha=0 и допускает неподходящий additive-режим. Окно только
  плавающее; guard покрывает новую строку на 1280×720 и 4K, нижние секции —
  на полном окне (содержимое под ScrollArea не обязано целиком входить).
  Полный прогон: 1504 passed / 8 ignored; после контраст-фикса overlay tests,
  `navmesh_smoke`, clippy, fmt и debug build зелёные, свежий PNG просмотрен.
  Живой picker не проверен из-за недоступного CUA.
  Документация — `docs/BEHAVIOR_GRAPHS.md`; связано с [[ai-topic]].

## Обновление 2026-12-18
- A-Life editor UI: overhead-nameplates и именованные активности; глобальный граф перенесён в Debug ribbon/Simulation LOD (`editor/simulation_lod_panel.rs`).
- Deformable editor Stage 24: Create-меню, attachments, SDF/Wind, vertex/pin painting, Inspector, Behavior-ноды; правки undoable (`docs/DEFORMABLE_EDITOR_STAGE24.md`).

## Открыто
- Asset Browser DnD: живой drag, финальные clippy/debug build. Post-commit review оставил непроверенные follow-up: возможный мёртвый `move_asset`, протухшие ключи в `file_drag_rels` вопреки docs, устаревшая ссылка на строки в `ASSETS.md`, теоретический clamp-паник визора на крошечном viewport. Отдельно остаются undo файлового move, рекурсивный перенос папок и меню неоднозначного texture drop на выделенную декаль.
- Detached player получает null stdio, чтобы не наследовать editor pipe; если он не может создать `player.log`, stderr fallback отключён и fallback UI отсутствует.
- Над gizmo handle мёртв wheel zoom: ветка wheel должна пропускать `editor_gizmo_drag` так же, как связанный путь.
- 4K resize input lag: кандидат — debounce `ensure_size`, рендер временно в старом размере.
- Surface placement: scatter brush реализован `editor/scatter_window.rs` (`454ea0c2`, `64f2ec49`, `e822afe5`, 2026-12-14); остаются drop-to-floor (End), per-prefab slope align, vertex-to-vertex snapping.
- SG node previews: cap 96; skeleton preview/подсветка пока bind pose.
- Пользователь не подтверждал удаление большого `artifacts/`, `_research/`, дубликатов curves и отдельных `.genla` — не удалять по старой инвентаризации.
- Изолированный prefab mode, VCS integration, audio file editor, GPU particles, terrain splats остаются крупными гэпами; runtime saves и behavior debugger уже реализованы — старый аудит 11-18 в этой части устарел.
- Undo не покрывает APV/navmesh bake, file writes и ряд черновиков `.gecv/.genla/.geam/.geim`.

## Относительно Unity/UE/Godot (аудит 2026-12-03)
- Нет SDK плагинов/расширений (всё вкомпилировано в `graphon_app`), VCS-интеграции, изолированного prefab mode, единого `.pak`/export-профилей, GPU-симуляции частиц, аудио-редактора и видеодекодера.
- Есть и не считать гэпом: локализация UI (`assets/ui/loc/<lang>.yaml`, `world/ui.rs`), behavior debugger/breakpoints, runtime saves, Shader Graph, дизайнер `.gui`.
- Сознательные отличия, не пробелы: один merged `World`, in-process редактор/плеер, только Screen Space Overlay.
- Проверено в коде: `SceneCamera` хранит только `orbit_radius/height/target` — free-cam поза и зум в `.ges` не пишутся.

## Старые записи «готово, но uncommitted»
Не считать их текущим состоянием: перед работой сверять код/git. К ним относятся browser view modes, camera bookmarks и clip ribbon, rails/main scroll, full F-focus, gizmo visible handles, outline contour, play toolbar/window title/scene overlays, SG palette/plain-wheel/ASE nodes/reroute/previews, texture DnD, outliner expansion, play cursor centering, APV UI. Повторно реализовывать по памяти нельзя.

# Editor Camera Controller — гибрид UE5 / Unity / UNIGINE

**Цель:** отдельный контроллер навигации редактора, свободная и pivot-ориентированная камера с предсказуемыми жестами, стабильной проекцией и сохранением старых ракурсов.

## Ограничения
- Только master, существующие изменения других задач сохраняются. Debug `target/debug/graphon_app.exe`, без commit/push до отдельной команды.
- Play, CameraNode, Camera Post, gizmo/selection/кисть и сохранённые камеры остаются совместимы. Вертикальный Q/E и Shift применяются в контексте захвата, не конфликтуют с инструментами вне него. Короткий ПКМ — прежнее контекстное меню; непрерывные жесты не сбрасывают историю кадра.
- 1..9 и Ctrl+1..9 остаются закладками; скорость — Ctrl+Alt+1..3. G не переназначается с ToolScatter.

## Реализация
- [x] World/EditorCameraController: normalized 6-axis movement, smoothing/braking opt-in, pivot orbit, screen-plane pan, dolly и zoom; math RED/green.
- [x] App input: explicit gesture ownership, UI capture/release/focus, wheel speed in Fly, Shift boost, сохранение контекстного меню и Alt gestures.
- [x] Проекция: общая с CameraNode, perspective/orthographic, 6 осевых видов, корректные picking rays, CameraNode takeover preserves pose, FOV/roll/clip.
- [x] Settings: additive prefs, speed presets, acceleration/braking, сохранение per-scene camera and bookmarks, обособленные Play/Editor. Discrete camera cuts for history.
- [x] Приёмка: focused tests, layout guard, broad regression, проверка Debug и native UI, protected hashes. V1 — 106 camera + 7 hotkeys, 0 failures. V2 включает дополнительные review fixes.

## Результаты
- V3: all-targets cargo check exit 0; Debug build exit 0. SHA 4D8AD2ED6FA8EB4232D718250CB82FB360A7D1CF1660AD8B9357ABDE630561AA.
- 110 camera, 7 hotkeys, 28 ribbon; 12 settings tests all passed, including original Blender guard and real popup click. Whole app: 2605 + 9 isolated picker + 1 serial flaky pass = 2615 distinct successes (existing foliage failure, 42 ignored, 1 excluded Crystal).
- Actual Debug on separate test_terrain copy: WASD, strict vertical Q/E, Shift speed, preset3 + wheel = 25 m/s, 9 bookmarks, restart exact pose, all QA exit 0. Projection button visible at 2400×1260; raw pointer orbit/dolly/axis selection on private desktop could not be validated natively, covered by headless egui click and math tests instead.
- 4/4 protected files unchanged. No commit/push.

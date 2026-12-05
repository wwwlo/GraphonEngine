---
name: live-ui-testing-cua-traps
description: Ловушки живых визуальных тестов редактора GraphonEngine через
  computer-use (CUA) — что работает, что нет, критический блокер фокуса окна
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_e785b06b-b300-4aff-a296-3712923c601a
---

# Живые UI-тесты редактора через computer-use — ловушки (11-21, сессия мульти-выхода Custom WGSL)

Запуск: `target/debug/graphon_app.exe` из корня репо (браузер с корня `assets/`), окно «GraphonEngine · <сцена> · debug», лог → stdout background-задачи (grep WARN/ERROR; шум терраина «без UV» и wgpu/процедурных текстур — норма). Шейдер-панель — Ctrl+G (ToggleShaderGraph, ребиндимый). Контекст для повторного захвата: `agent.computerUse.getApp({pid})` по list_apps; скриншот 1280×698 при окне 2560×1397 (масштаб ×2 — CUA сам транслирует координаты растра).

**Работает:**
- одиночные клики: навигация по дереву браузера (папки), комбобоксы («Класс» в «Детали»), скролл;
- Ctrl+G и клавиатура — ТОЛЬКО когда окно АКТИВНО (foreground): иначе `activation_failed`, ничего не отправляется.

**НЕ работает (egui не распознаёт синтетический ввод):**
- двойной клик по тайлу браузера (double_clicked) — не сработали ни clickCount:2 CUA, ни два последовательных app.click, ни strategy:"event";
- `strategy:"event"` вдобавок ТЕРЯЕТ масштаб координат (клик уезжает ×2) — не использовать;
- DnD тайла на холст панели (egui drag_started не приходит от CUA drag); Worse: `app.drag` браузер может понять как ПЕРЕНОС АССЕТА в папку дерева — файл физически переехал (live_multi.gsf: functions/ → examples/) — после CUA-драгов проверяй git status на переезды;
- ПКМ-контекст-меню тайла — не появляется;
- селекция ноды снarla снаружи недоступна в принципе (приватный `SelectedNodes` в temp egui-snarl; body_ui перетирает panel.selected каждый кадр — только синтетический клик по rect ноды на живом холсте).

**Критический блокер CUA:** редактор, запущенный через Bash run_in_background, НЕ получает фокус Windows сам → CUA отдаёт «Screenshot unavailable … hidden or unrendered», has_image:false, pressKey refused. Перезапуск не помогает; get_app_state include_screenshot тоже. **Обход без CUA (проверен 11-26):** PowerShell `SetForegroundWindow(MainWindowHandle)` + `GetWindowRect` + GDI+ `CopyFromScreen` успешно фокусирует и снимает такое окно; `Process.CloseMainWindow()` + `WaitForExit(30000)` штатно закрывает его с сохранением настроек (не taskkill). Для двухзапусковых smoke использовать изолированный `GRAPHON_SETTINGS=<target-путь>` и сравнивать status/diff дерева до/после. При `native_frame=true` `GetWindowRect` возвращает OUTER-размер (inner 1200×800 → outer 1216×841), поэтому позицию и client size проверять раздельно.

**Трансформ кликов ломается в перезапущенном инстансе даже на активном окне (auto-стратегия):** клики уходят в ЧУЖИЕ места UI — клик (203,561) (вкладка «Мешы») выделил «_Terrain.006» в аутлайнере; 5 кликов по комбо «Класс» не открыли его; при этом pressKey (ctrl+g) доходил честно, а клики по области аутлайнера/деталей сцены срабатывали. Диагностика — пробный клик по цели с различимым исходом (вкладка браузера). «Клик принят» ≠ «клик попал»: каждый клик проверяй видимым эффектом. Лечится только новым сеансом.

**`agent.computerUse.stop()` НЕОБРАТИМ для сеанса** («Computer control was stopped… Start a new session»): setupComputerUseRuntime заново не поднимает, requestAccess не помогает, новый node_repl-call тоже. Не вызывать как «ресет» — сломанный трансформ не чинится, сеанс умирает.

**Вывод:** полноценные визуальные проклики живого редактора через CUA ограничены (навигация + клики по кнопкам на активном окне, пока трансформ жив); для double-click/DnD/ПКМ-фич — только ручная проверка пользователем или headless-стражи (egui-layout-guard). Живой редактор при этом ВАЛЮТНАЯ проверка: спалил реальный краш, который 1197 тестов не ловили — смена класса шейдер-графа била в чужой слот снarla, фикс c756596 см. [[editor-ui-topic]] class-change-snarl-slot-fix и [[running-editor-dirties-meta]] (живой редактор грязнит .meta; перед коммитом tasklist).

**Дополнено 11-23 (сессия «чёрный низ в SSR»):**
- Консоль редактора (актуально 11-26): CUA pressKey("`") открывает/закрывает её, токен "grave" не поддержан; background stdout пуст из-за GUI/stdio-capture — лог читается из буфера редактора. Smoke: `GRAPHON_STDIO_SMOKE=1 GRAPHON_PANEL=console`, поиск `stdio-smoke`; ожидание = Ошибки(1)+Сообщения(2). Если видна только stderr-строка, проверить чип «Сообщения»: поиск НЕ включает выключенный уровень. Кольцо 1000 записей (~15 с при 60 fps!), старые утекают — фильтровать ПОИСКОМ сразу. Поиск: клик в поле + CUA typeText (typeText по canvas-полям egui РАБОТАЕТ, когда поле сфокусировано; клик по полю — только после SetForegroundWindow из PowerShell, CUA-клик по фоновому окну мимо). **Ловушка интерпретации: «поиск дал 0 записей» ≠ «события не было» — сообщения старта редактора к моменту поиска уже вытеснены из кольца; отсутствие свежих повторов события — слабое доказательство.** Уровень Отладка всегда (0) — логгер с max info, log::debug не доходит (строка free-cam в консоль не попадёт).
- Координатные клики: СНАЧАЛА PowerShell SetForegroundWindow + сон, потом SetCursorPos+mouse_event (экранные коорд = коорд-растер CUA ×2). Клики по пунктам egui-меню работают; скролл внутри комбо — mouse_event 0x0800, dwData=-120 (int, не uint).
- Состояние дебаг-вью / закладок / сцен: %APPDATA%/graphon/editor_settings.yaml (debug_view, ssr_enabled, scene_bookmarks) — читается при старте редактора.

**Дополнено 11-30 (автоматический запуск и Win32-проверки окна):**
- Сразу после `Start-Process` `Process.MainWindowHandle` может указывать на временное окно и затем измениться. Проверка иконок по первому ненулевому HWND дала ложные `ICON_SMALL=0 ICON_BIG=0`, а `CloseMainWindow()` не закрыл редактор. Ждать одновременно `MainWindowTitle -like 'GraphonEngine*'` и ненулевой `MainWindowHandle`, затем делать `Refresh()`/перечитывать HWND перед действием. CUA `getApp({pid})` показывает уже настоящее окно; native accessibility-кнопка «Закрыть» через `AXPress` штатно закрыла тестовый редактор.
- Windows PowerShell 5 читает `.ps1` UTF-8 без BOM как ANSI: кириллица в путях/строках превратилась в mojibake и сломала парсер. Тестовые скрипты держать ASCII-only и выводить путь репо из `$PSScriptRoot` (либо писать BOM). Кавычки `powershell.exe -Command` из Git Bash экранировать отдельно: Bash иначе съедает `$p`; надёжнее готовый ASCII-скрипт в `target/`.

**Дополнено 2026-12-03 (Browser Use / IAB, статический website):**
- `domSnapshot()`, page `evaluate` для layout/resources и обычные viewport-скриншоты работают. Playwright `.click()` дважды таймаутил даже на видимых кнопках, а CUA-клик не дал наблюдаемого эффекта. Для логики обработчиков сработали `locator.evaluate(el => el.click())` и синтетический `KeyboardEvent`; это НЕ доказывает реальный pointer-path, поэтому ограничение указывать в отчёте.
- Реальная запись Clipboard API/execCommand во встроенном предпросмотре была заблокирована. Успешная ветка с подменённым `navigator.clipboard` проверяет только обработчик, не системный буфер. Отдельно проверять fallback: команда выделяется, статус предлагает Ctrl+C.
- `screenshot({fullPage:true})` дал tiled/дублированное повреждённое изображение; для артефактов использовать обычные viewport-снимки после прокрутки. После reload браузер мог восстановить старую прокрутку поверх `scrollTo(0)`: перед финальным снимком задавать `history.scrollRestoration="manual"` и проверять фактический `scrollY`.

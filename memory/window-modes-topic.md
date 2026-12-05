---
name: window-modes
description: Режимы окна (окно/без рамки/полный экран/эксклюзивный) — реализация
  11-20, закоммичена 59c8892; ключевые решения архитектуры и открытый ручной
  смок
metadata:
  node_type: memory
  type: project
  originSessionId: sess_352cdf40-1da0-4bc5-bcff-f9f5bcdd667a
---

Режимы окна ЗАКОММИЧЕНЫ 11-20 (59c8892): окно / без рамки / полный экран / эксклюзивный (выбор видеорежима W×H@мГц из списка монитора), редактор + плеер, Alt+Enter (ребиндимый EditorAction::ToggleFullscreen, контекст Both — работает и в Play).

**Почему:** раньше режим фиксировался только при создании окна (плеер — стартовый borderless из player.cfg, редактор — кастомный кэпшен), рантайм-переключения не было.

**Ключевые решения (неочевидное):**
- Surface НЕ пересоздаётся: set_fullscreen/set_decorations шлют Resized → Job::Resize → Gfx::resize; добавлен ScaleFactorChanged → Job::Resize (смена DPI раньше не обрабатывалась вообще).
- Единый рельс применения: App::frame диффит session.window_prefs.mode против App.window_mode и применяет расхождение — UI («Настройки → Окно») и хоткей сходятся в одной точке, зацикливания нет (фактический режим зеркалится обратно в рабочую копию).
- Arc<Window> засеян в EditorSession (поле window) — панели egui живут на главном потоке, мутации окна только оттуда; headless-тесты видят None.
- saved_window_size: размер запоминается перед входом в fullscreen и восстанавливается при возврате (в winit 0.30 set_inner_size нет — request_inner_size).
- sync_settings НЕ снимает size/pos/maximized, пока window.fullscreen().is_some() — иначе окно после выхода из fullscreen размером с монитор.
- PlayerCfg: mode: Option<WindowMode> приоритетнее legacy fullscreen: bool (skip_serializing — старые конфиги читаются, в новые не пишется); persist_player_window_mode пишет player.cfg при выходе ТОЛЬКО если режим меняли (иначе создавали бы файл, который package намеренно не кладёт при дефолте).
- apply_window_mode: exclusive без найденного VideoMode → WARN + откат на borderless (возвращает фактический режим).
- Стенд вне воркспейса подтвердил: попап ComboBox открывается кадр ПОСЛЕ клика → [[egui-layout-guard-skill]]; stash-игры при живом редакторе → [[build-and-commit-workflow]].

**ФИКС 11-20 №2 (081d5f0): чёрная панель при СТАРТЕ в fullscreen (mode из настроек/player.cfg).** winit creation звонит MarkFullscreenWindow на ещё не активированном окне — shell игнорирует → панель поверх fullscreen, не перерисована. Фикс: по первому Focused(true) повторный set_fullscreen(None → Some) — перезвон MarkFullscreenWindow на активном окне. Без topmost.

**КРОВАВЫЕ ЛОВУШКИ (день экспериментов, 11-20):**
- `set_window_level(AlwaysOnTop)` на СТАРТУЮЩЕМ окне (активном или нет, до или после set_fullscreen, по Focused или в resumed) ЛОМАЕТ КОМПОЗИЦИЮ: чёрный клиент на весь экран + белый прямоугольник начального win_size в углу, персистентно до перезапуска. Topmost — ТОЛЬКО в рантайм-переходах из активного окна (apply_window_mode: level строго ПЕРЕД set_fullscreen — порядок доказанно НЕ причина, но рабочий вариант такой).
- Старт «оконным → apply_window_mode по Focused» даёт тот же белый квад — дело не в attrs-fullscreen самом по себе, а в fullscreen+topmost при инициализации рендера.
- Гипотеза «порядок level→fullscreen» ОПРОВЕРГНУТА: отложенный apply с правильным порядком дал тот же сломанный кадр.
- Диагностика скриншотами: PowerShell CopyFromScreen + Read PNG; EnumWindows по PID молчит на топмост-окнах winit (не использовать); GetWindowRect/GetWindowLongPtr(-20) для topmost-флага (бит 0x8); keybd_event Alt+Enter может тогглить дважды — контролировать rect.
- Воспроизведение: player.exe смоук (GRAPHON_PROJECT/GRAPHON_SCENE env, player.cfg в CWD) или редактор с mode в %APPDATA%\graphon\editor_settings.yaml. ВАЖНО: taskkill //F не даёт CloseRequested — sync_settings не пишется; править yaml руками.

**Иконки winit/Win32 (11-30):** в winit 0.30.13 `WindowAttributes::with_window_icon` на Windows устанавливает только `ICON_SMALL`; панель задач читает отдельный `ICON_BIG`, поэтому для неё дополнительно нужен `WindowAttributesExtWindows::with_taskbar_icon` (можно передать тот же `winit::window::Icon`). Встроенного ресурса `.exe` и рабочего декодирования `.ico` недостаточно. Живой контроль: `WM_GETICON` с `ICON_SMALL=0` и `ICON_BIG=1` на реальном HWND должен вернуть ненулевые одинаковые HICON, плюс визуальный кроп панели задач. См. [[live-ui-testing-cua-traps]] для ожидания правильного HWND.

**How to apply:** ручной смок выполнен скриншотами (агент): старт windowed/fullscreen, рантайм Alt+Enter в обе стороны, maximize→Alt+Enter — все чисто. Пользователю: пересобрать и проверить свой сценарий.

**How to apply:** ручной смок НЕ выполнен (агенту недоступен запуск редактора): перебор 4 режимов в «Настройки → Окно», Alt+Enter в редакторе и в Play (F5), после выхода из fullscreen размер окна восстановлен, editor_settings.yaml содержит актуальный mode; плеер: exclusive-старт → Alt+Enter → Esc → data/player.cfg с новым режимом → повторный запуск в нём.

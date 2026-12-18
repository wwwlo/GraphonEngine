---
name: play-in-separate-window-plan
description: План 11-19 «Играть в отдельном окне» (как UE PIE) — выбран in-process вариант: второе winit-окно + play_clone мира + второй Renderer в рендер-потоке; план готов, ExitPlanMode отклонён, реализация не начата
metadata:
  type: project
---

# План: «Играть в отдельном окне» (11-19)

Запрос: запуск игры в отдельном окне, как в Unity/UE, редактор остаётся интерактивен.
AskUserQuestion: пользователь ВЫБРАЛ in-process «второе окно в процессе» (отвергнут
вариант spawn player.exe — тот был почти бесплатным, но не выбран).

**Статус:** план полностью составлен и представлен через ExitPlanMode, но вызов
вернул Permission denied — реализация НЕ начата (сверено 2026-12-18: код отсутствует).
При продолжении: план ниже готов к исполнению, но ссылки на строки кода надо обновить.

## Выбранная архитектура

- **Игровой мир** — отдельный экземпляр `World` через новый `World::play_clone(&self)`
  (world/play.rs рядом со snapshot/restore): лёгкая оболочка БЕЗ `World::new()` (он
  грузит демо и сканирует ассеты) → копия шаред-полей (assets, project, asset_db,
  ui_src, scene_path/name, рендер-тоглы) → `restore(self.snapshot())` → `start_play()`.
  Редакторский мир в Play не входит; взаимоисключение: пока `play.is_some()`, F5/
  toggle_play заблокированы (toast), и наоборот.
- **Состояние** — `App.play: Option<PlayWin>` `{ window, world, input: InputManager,
  mouse_delta }`; поле объявить ДО `render` (порядок Drop: сначала окно игры, потом
  рендер-поток).
- **Рендер** — один рендер-поток, два surface-прохода за итерацию (редакторский как
  сейчас, затем игровой). `PlayTarget { window, surface, config, renderer }` в рендер-
  потоке, device/queue общие из `Gfx`. Цена: второй `Renderer` = удвоение GPU-памяти
  на время открытого окна.
- **Ввод** — демукс по `WindowId` в `window_event` (сейчас `_id` игнорируется);
  DeviceEvent::MouseMotion → игровой менеджер только когда игровое окно в фокусе;
  геймпад (gilrs глобальный) → игровой мир пока окно открыто; курсор: захват при
  фокусе игрового окна, отпуск при потере; **Esc в игровом окне = закрыть его**
  (как в плеере); F6/F10 маршрутизируются по фокусу.

## Фактура (проверена чтением кода 11-19)

- `World::snapshot()` / `restore()` — play.rs:2713/2731; снимок мутируемого контента
  (9 пулов + time_s), restore делает touch() + recompute_hierarchy.
- `Renderer::render(device, queue, snapshot, target: &TextureView, size, photo)` —
  stage/renderer_service.rs:767, target-агностичен (оффскрин-бины доказывают).
- `wgpu::Instance` клонируем — surface2 создаётся на главном потоке (Instance уже
  переехал в рендер-поток → держать клон в `App.gfx_instance`, создан в resumed
  app.rs:1282 до spawn рендер-потока).
- `Job::Frame` — render_thread.rs:36-65 (snapshot/photo/ui/previews/…); coalesce/
  Pending — :136+, вотчдог redraw — :612-631, minimized-ветка с continue — :695-706
  (DXGI блокируется на иконном окне), пересоздание Renderer при смене формата — :672-685.
- `InputManager::new(map)` — input_map.rs:159; state/state_mut/end_frame/release_all.
- Тик Play в app.rs frame(): play_update до update (app.rs:564-646), sim_dt с паузой
  (STEP_DT 1/60, app.rs:655), extract → snapshot → Job::Frame (app.rs:860, 960).
- occlusion_slot.take() потребляет флаги (app.rs:857) — игровому миру не достаётся,
  v1 без окклюзионного куллинга (безопасно).
- Один аудио-устройство: слушатель следует за фокусом (звуки play-мира → тот же
  audio, слушатель = камера фокусированного окна).
- Лента: попап RibbonPopup::Play — ribbon.rs:1577-1659; хоткеи — app/hotkeys.rs
  (RunEditorAction, ребиндимая карта, дефолт для нового действия PlayWindow = F7).
- Страж-тест egui-layout-guard ОБЯЗАТЕЛЕН для правки попапа (док + плавающее окно).

## Волны

1. Ядро: World::play_clone (+тесты независимости симов), App.play + open/close
   (create_window 1280×720 + create_surface2 + Job::OpenPlayWindow/ClosePlayWindow/
   ResizePlayWindow), render thread PlayTarget + двухпроходный кадр + поле
   play_snapshot в Job::Frame (протащить через coalesce), тик play-мира в frame(),
   демукс window_event/device_event, ослабить вотчдог при свёрнутом редакторе
   (`is_minimized != Some(true) || play_target.is_some()`) и не рубить кадр целиком,
   а пропускать только редакторский GPU-проход.
2. UX: пункты ленты «▶ Играть в отдельном окне»/«⏹ Стоп отдельное окно» + F7 +
   страж egui-layout-guard + docs (поведение Esc/фокус/пауза; ограничения v1:
   GPU×2, нет occlusion-флагов у игры, фототест только редакторское окно).

Тесты: play_clone_independent_sim (редакторский снапшот байт-идентичен после тиков
игры), physics built after play_clone, демукс WindowId, coalesce с play_snapshot;
потом ПОЛНЫЙ прогон всех крейтов (см. [[build-and-commit-workflow]]).

## Ловушки

- Порядок Drop `App`: `play` ДО `render` (рендер-поток не должен пережить окно игры
  с surface2).
- Minimized-ветка рендер-потока (:701) делает continue до конца тела — переструировать,
  а не копировать.
- `World::new()` нельзя использовать для оболочки (демо-сцена + скан ассетов).
- fmt-шум крейта не коммитить; живой редактор грязнит .meta (tasklist перед коммитом).

## Обновление 2026-12-18 (сверка)
- Не реализовано: `PlayWin`, `play_clone`, `PlayTarget`, `OpenPlayWindow` в `crates/` отсутствуют (grep по `.rs`).
- Пути/строки плана устарели и требуют пересчёта: `World::snapshot/restore` — `world/play.rs:5402/5433`; `Renderer::render` — `crates/graphon_render/src/stage/renderer_service.rs:1575` (файл переехал из `graphon_app/src/stage`); `InputManager::new` — `input_map.rs:296`; попап `RibbonPopup::Play` — `ribbon.rs:2082`; `Job::Frame` — `render_thread.rs:53`; номера строк `app.rs` не соответствуют текущим (файл 2875 строк).
- Архитектурные допущения подтверждены частично: `Renderer::render` по-прежнему target-agnostic (`target: &TextureView`, `target_size`) и возвращает `CommandBuffer`.
- `Job::Frame` теперь несёт cloth/soft_body/rods-кадры; `play_snapshot` придётся протаскивать вместе с ними через coalesce.
- В `app/hotkeys.rs` нет дефолта F7 и `RunEditorAction` — хоткей нового действия назначить перед реализацией.

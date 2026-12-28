# Архитектура приложения (graphon_app)

Каркас приложения: окно, главный цикл, `World`, extract, рендер-поток,
Play/Stop и ввод. Редакторские панели и игровые подсистемы (behavior,
анимация, партиклы, игровой UI) описаны профильными документами — здесь они
только точки входа в цикле.

## Большие панели редактора

В «Иерархии» `outliner/viewport.rs` хранит в сессии дерево и плоский порядок
раскрытых строк. При прокрутке egui создаёт виджеты для видимого диапазона
с запасом в одну строку. Активное поле переименования остаётся доступным
за пределами окна до Enter, Escape или потери фокуса. При удалении узла
или скрытии его ветки черновик отменяется. Переход к выделению использует
индекс строки, Shift охватывает весь диапазон, а завершение перетаскивания
работает по ID даже после ухода источника за край панели.

В каждом кадре остаётся обход пулов для сверки ID, родителей, принадлежности
к сценам и фильтров. Undo и загрузка сцены могут повторно использовать
индексы и номера версий. Изменение топологии перестраивает дерево,
изменение раскрытия или фильтра обновляет плоский порядок. При включённом
отборе по камере видимость вычисляется заново с учётом движения объектов.
Для проверки служат тесты `outliner::viewport` и `--test hierarchy_viewport`.

См. также [виртуализацию браузера ассетов](ASSET_BROWSER_VIEWPORT.md),
[кэши инспектора](INSPECTOR_CACHE.md) и [A/B тесселяции egui](EGUI_RAYON.md).

## Сценовое время и освещение

`world/time_of_day` отделяет авторские настройки, подтверждённый игровой
календарь, временный предпросмотр и вычисленное освещение. Часы не зависят
от графического кадра; extract использует `resolved_daylight()` и передаёт
единые параметры в `RenderSnapshot`. Ручное освещение остаётся прежним.
Подробнее: [Time of Day / Astronomy](TIME_OF_DAY.md).

## Постоянные сущности симуляции

`graphon_simulation::SimulationEntityStore<D>` хранит записи домена и объекты
сцены с общим распределителем ID. Реестр владеет индексом узлов сцены,
проверяет пакетную регистрацию, перенос, смену резидентности и удаление.
При восстановлении индекс строится по живым объектам, а удалённые записи
сохраняют свои ID. Домен может использовать `SimulationEntityHeader` без NPC.

`World.simulation_session` хранит `world::simulation::SimulationSession`.
Внутри неё координатор `LivingWorld` содержит `system` типа
`graphon_simulation::SimulationSystem<SimulationRuntime, OnlineBridge, NavigationSystem>`.
В системе находятся runtime с реестром и планировщиком, мост привязок NPC,
навигация, резидентность регионов, менеджер канальных LOD и очереди семи представлений.
Хост хранит физические ресурсы и снимки приостановленных адаптеров.
Модуль `world::alife` остаётся доступен как путь к определениям и DTO.

Система получает единственный реестр через `SimulationEntities`.
В автономном режиме достаточно `SimulationEntityStore<SimulationEntityHeader>`.
В Play `SimulationRegistry` содержит общее хранилище заголовков и объектов.
Таблицы NPC и добычи выделяются при регистрации первого NPC или загрузке
сейва с персонажами. `NpcDomain` сохранён как совместимое имя реестра.
Внутренний `AgentRegistry`
содержит вторичные индексы. Запись NPC и хранилище разделяют один
`Arc<SimulationEntityHeader>`. Домен публикует обновлённый заголовок после
проверок, ранее выданные снимки сохраняют прежнее значение. Для изменений
объектов сцены ядро использует ограниченный доступ `SceneObjectsMut`.

`World::start_simulation` запускает обычную сцену без определения мира
A-Life. `SimulationSystem::for_scene` регистрирует базовый регион и его узлы,
закрепляет регион на время Play и возвращает систему только после успешной загрузки.
UID берётся из пути активной сцены Play, путь редактора сохраняется для Stop. Для дополнительных сцен
доступны `simulation_register_region`, `simulation_request_region` и
`simulation_unload_region`. Очереди представлений и завершения загрузок
обрабатываются и при выключенной игровой симуляции. В этом режиме старт
и сохранение не требуют инициализации cognition, стратегии и квестов.
Общий координатор Play по-прежнему компилируется в `graphon_alife`.

Система проверяет поколение и владельца узла при постановке запроса
и заново при подтверждении. Удаление блокируется выданной операцией.
При выгрузке и переносе очищаются привязки всех каналов. При окончательном
удалении система также забывает канальный LOD и освобождает узел региона.

При создании `ResidencyRegistry` выделяется новая `SimulationEpoch`.
Менеджер представлений сессии и запросы GPU для обхода соседей используют
ту же эпоху. Загрузка сейва создаёт новую эпоху даже при совпадении ID
и поколений. Старый `RegionToken` нельзя использовать для завершения
загрузки, выгрузки или отката в новом мире.

Адаптивный `AlifeBatchExecutor` измеряет стоимость одного задания отдельно
для последовательного прохода и для пула, включая подготовку и сбор
результатов. Первый проход последовательный. При оценке менее 120 мкс на
пакет используется последовательный путь. Для более дорогих пакетов при
наличии обоих замеров выбирается меньшая оценка, а на границе периода
из 32 непустых пакетов обновляются обе оценки на соседних тактах.
Каждая проба выполняет задание один раз.

## Карта модулей graphon_app

Точка входа редактора — `crates/graphon_app/src/main.rs:6` (логгер консоли →
`app::run(Mode::Editor)`), плеера — `crates/graphon_app/src/bin/player.rs:14`
(переход CWD в `data/` → `app::run(Mode::Player)`). Окно и цикл живут в
библиотеке, поэтому их переиспользуют бины (`crates/graphon_app/src/lib.rs:6`).

| Модуль | Роль |
|---|---|
| `app.rs`, `app/hotkeys.rs` | `App`, `EventLoop`, фазы кадра, Play-клавиши, диспетч хоткеев |
| `main.rs`, `lib.rs` | вход редактора; публичный API библиотеки для бинов |
| `render_thread.rs` | рендер-поток, `Job`, coalesce, пейсер вывода |
| `world.rs`, `world/*` | `World`: сущности, иерархия, Play, extract (`world/extract.rs`), сейвы (`world/save_data.rs`), шаги и звуковые поверхности (`world/footsteps.rs`, `world/surface.rs`) |
| `scene.rs`, `scene/*` | модель `.ges` (`SceneData`), конвертация «сцена ↔ мир» |
| `project.rs` | `project.gproj`: стартовая сцена, слои, коллизии, теги, сборка |
| `asset_ids.rs`, `asset_db.rs`, `watcher.rs`, `refs_index.rs` | реестр uid, отпечатки ассетов, вотчер `assets/`, индекс ссылок |
| `asset_mounts.rs`, `mods.rs` | loose-моды `<exe>/mods`: порядок загрузки, overlay путей, объединение uid — [MODS.md](MODS.md) |
| `input.rs`, `input_map.rs`, `input_overrides.rs`, `input_window.rs`, `input_trace.rs` | `InputState`, карта `.geim`, per-user ребинды, окно «Ввод», трасса |
| `editor_hotkeys.rs`, `editor_settings.rs` | карта хоткеев и `editor_settings.yaml` |
| `editor.rs`, `editor/*`, `caption.rs`, `rails.rs`, `ribbon.rs`, `theme.rs`, `toast.rs` | весь UI редактора — см. [docs/ui.md](ui.md), [docs/EDITOR_ROADMAP.md](EDITOR_ROADMAP.md) |
| `behavior_graph.rs`, `behavior_graph/*`, `behavior_debug.rs`, `behavior_panel.rs` | runtime `.geb` и редактор графов — [docs/BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md) |
| `anim_editor.rs`, `anim_machine.rs`, `nla_editor.rs`, `machine_editor.rs`, `curve.rs`, `curve_editor.rs` | анимация, NLA, машины `.geam`, кривые `.gecv` |
| `sequence.rs`, `sequence_editor.rs`, `world/sequence.rs` | таймлайн постановочной сцены `.geseq`: модель, панель, Play-рантайм |
| `particles.rs`, `editor/inspector/inspect_particles.rs`, `scatter_noise.rs` | симуляция частиц и их настройки в «Параметрах» |
| `ui_panel.rs` (+ `graphon_ui`) | дизайнер игрового UI `.gui` — [docs/ui.md](ui.md) |
| `graphon_material.rs`, `material_instance.rs` | материалы `.gmat` / инстансы `.gsm` |
| `gltf.rs`, `gem_convert.rs`, `texture_import.rs`, `tex_codec.rs`, `importer.rs`, `blend.rs`, `speedtree.rs` | импорт и runtime-формы ассетов |
| `sky_env.rs`, `fog_noise.rs`, `probe.rs`, `probes/` | HDRI-небо, шум тумана, пробы координат и объёмы проб |
| `audio_mixer.rs`, `waveform.rs` | микшер и waveform-превью (сам звук — `graphon_audio`) |
| `background.rs` | bounded-очередь фоновых owned CPU/IO-задач |
| `photo.rs`, `rt_preview.rs`, `profiler_panel.rs`, `render_graph_panel.rs` | обратная связь GPU: фото, миниатюры, профиль, DAG конвейера |
| `console.rs`, `nav/`, `navmesh_window.rs`, `outliner.rs`, `details.rs`, `content_browser.rs` | служебные панели и редакторские окна |
| `build.rs` (корень пакета), `build/` | ресурсы exe (иконка) и сборка игры — [docs/BUILD.md](BUILD.md) |

`crates/graphon_app/Cargo.toml` объявляет только `graphon_app` (`src/main.rs`);
остальные 56 файлов `src/bin/*.rs` — авто-обнаруживаемые бины.

## Потоки и каналы

```
главный поток (winit EventLoop)
  window_event: ввод → editor.on_window_event → маршрутизация UI/Play
  RedrawRequested → App::frame()
    Play-ввод → World::play_update
    World::update (фиксированный шаг физики внутри)
    editor.build (egui, мутирует World)
    audio / gilrs
    World::extract → RenderSnapshot
  ── mpsc<Job> ──►  рендер-поток
                     acquire → encode → submit → present
                     readback фото/превью/окклюзии
  ◄── слоты/сторы ── ReportSlot, OcclusionSlot, RtPreview, previews
  ◄── request_redraw (после present)  ─── темп кадра задаёт рендер
```

Канал — `std::sync::mpsc`, по нему летят только `Job` с owned-данными
(`crates/graphon_app/src/render_thread.rs:46`, `:100`). Модель владения
подробно — [docs/THREADING.md](THREADING.md).

## Главный цикл: окно и старт

`App::run` создаёт `EventLoop` и `App` (`crates/graphon_app/src/app.rs:163`).
`App::new` собирает мир и настройки до создания окна
(`crates/graphon_app/src/app.rs:361`):

- `World::new()` — реестр uid (`uids.map` либо скан `assets/`), `project.gproj`,
  стартовая сцена (`crates/graphon_app/src/world.rs:2845`).
- `editor_settings.yaml` только для редактора; восстановление последней сцены
  (`crates/graphon_app/src/app.rs:367`, `:376`).
- Плеер читает `player.cfg` и стартовую сцену проекта
  (`crates/graphon_app/src/app.rs:421`, `load_start_scene` — `:2421`).
- Вотчер `assets/` — только редактор (`crates/graphon_app/src/app.rs:468`).

Окно создаётся в `resumed`
(`crates/graphon_app/src/app.rs:1490`): атрибуты окна из настроек/`player.cfg`
(`:1499`), `create_window` (`:1569`), затем `Gfx::create_surface` — surface
обязан родиться на главном потоке (`:1598`), и только после этого
`RenderThread::spawn` (`:1604`). Далее создаётся `EditorUi` (`:1617`) или
плеер сразу входит в Play (`:1717`). `GRAPHON_PLAY=1` — тот же вход в Play для
редактора (`:1710`).

`RedrawRequested` — единственный вызов `frame()` (`crates/graphon_app/src/app.rs:2319`).
`Resized`/`ScaleFactorChanged` шлют `Job::Resize` и `request_redraw`
(`:1922`, `:1938`).

## Фазы кадра (`App::frame`)

Код в таблице сокращён до имени файла — все они лежат в
`crates/graphon_app/src/`.

| # | Фаза | Код |
|---|---|---|
| 1 | `dt` с клампом 0.1 с | `app.rs:735` |
| 2 | Play: синк карты `.geim`, автозахват курсора только на переходе | `app.rs:743`, `:753` |
| 3 | Play: дельта мыши → `look`, геймпад (gilrs) → UI-навигация и менеджер ввода | `app.rs:756`, `:770` |
| 4 | Play: `world.play_update(input, dt)` — камера и ввод игровых поведений | `app.rs:811` |
| 5 | Выход из Play: отпускание курсора, сброс флага паузы | `app.rs:817` |
| 6 | `world.update(sim_dt)`; на паузе `STEP_DT = 1/60` | `app.rs:826`, `:827` |
| 7 | Заголовок окна (только при смене строки) | `app.rs:832` |
| 8 | Авто-серия фототеста | `app.rs:835` |
| 9 | Редакторская камера: синк near/far, взгляд, WASD-полёт | `app.rs:852` |
| 10 | Viewport/`origin` игрового UI (дырка между доками в PIE) | `app.rs:896` |
| 11 | Вотчер ассетов: реимпорт/рескан до сборки UI | `app.rs:917` |
| 12 | `editor.build(...)` — egui-кадр, мутации мира | `app.rs:979` |
| 13 | Дифф vsync/глубины/лимита FPS → `Job::RenderSettings` | `app.rs:1004` |
| 14 | Синк режима окна из сессии | `app.rs:1024` |
| 15 | Звук: one-shot из мира, `audio.update(audio_frame)`; вибрация геймпада | `app.rs:1036`, `:1046` |
| 16 | `view_params()`; приём флагов окклюзии из слота | `app.rs:1063`, `:1065` |
| 17 | `world.extract(aspect, fov, near, far)` | `app.rs:1069` |
| 18 | Дополнение снапшота редакторским состоянием: выделение, сетка, вспышка поверхности | `app.rs:1074`, `:1094`, `:1114` |
| 19 | `render.send(Job::Frame { snapshot, ui, photo, previews, ... })` | `app.rs:1191` |
| 20 | Курсор: `ui-set-cursor` / `ui-cursor-captured`, применение после egui | `app.rs:1215` |

`frame()` не заказывает следующий кадр: после `present` это делает рендер-поток
(`crates/graphon_app/src/render_thread.rs:1263`, комментарий
`crates/graphon_app/src/app.rs:1208`). Поэтому очередь заданий не растёт, а
extract идёт по свежему состоянию мира.

### Порядок внутри `World::update`

Единый шаг симуляции — `crates/graphon_app/src/world/play.rs:22`:

1. гейт паузы (`:27`): на паузе кадр замирает, `prev_transform` синхронизируется
   для TAA; `step_frames` (F10) пропускает фиксированный шаг;
2. часы мира и UI-анимаций (`:41-50`), sync-группы анимаций (`:59`);
3. аниматоры: слои/NLA/машины, события и кривые кадра (`:102`, `:447`);
   там же по клипам/маркерам собираются footstep-cues
   (`crates/graphon_app/src/world/footsteps.rs:359`, `crates/graphon_app/src/world/play.rs:376`);
4. частицы: матрицы эмиттеров и шаг симулятора (`:456`);
5. поведения кадра `play_bg_before_physics` (`:473`);
6. физика: аккумулятор 1/60, `play_physics_step` + fixed-графы
   (`crates/graphon_app/src/world/play.rs:531`, константа
   `crates/graphon_app/src/world.rs:26`); движение персонажа фиксирует
   скорость/stride/land (`crates/graphon_app/src/world/play.rs:2617`);
7. `recompute_hierarchy` (`:502`), `process_footsteps` (`:518`) и
   `sync_play_camera_to_node` (`:524`).

## World и компоненты

`World` — единственный владелец игрового состояния
(`crates/graphon_app/src/world.rs:1251`). Сущности лежат в отдельных пулах;
стабильный id — `u64`, тип и слот адресуются через `EntityId`/`EntitySlot`
(`crates/graphon_app/src/world.rs:79`, `:94`): object, light, decal, emitter,
particles, group, camera, post-volume, fog-volume, reflection-probe.
`prefab_instances`/`prefab_links` — происхождение сущностей из шаблонов
(`crates/graphon_app/src/world.rs:1860`).

Иерархия v2: родителем может быть сущность любого пула, `parent: Option<u64>`
+ `local: Mat4`, мировой `transform` композируется в
`recompute_hierarchy` (`crates/graphon_app/src/world/hierarchy.rs:146`).
`set_parent`/`reparent` валидируют циклы и сохраняют мировой трансформ
(`crates/graphon_app/src/world/hierarchy.rs:611`, `:707`). Именование
трансформов и порядок поворотов — `trs` (`crates/graphon_app/src/world/hierarchy.rs:33`).

| Компонент | Тип (`crates/graphon_app/src/<файл>:строка`) | Что задаёт |
|---|---|---|
| Объект/меш-инстанс | `WorldObject` + `MeshInstance` (`world.rs:516`, `:361`) | `id/name/parent/local`, меш, материал, тени, LOD, мультиматериалы, кастомные параметры |
| Трансформ | `local`/`instance.transform`/`prev_transform` | поза кадра и предыдущая (velocity/TAA), композит через иерархию |
| Материал | `MaterialSnapshot`, `SurfaceMat`, `.gmat` (`world.rs:259`) | PBR, текстуры, прозрачность, fade, `sg_params`, оверрайды поверхностей |
| Свет | `PointLight` (`world.rs:727`), `sun: DirectionalSnapshot` (`:1615`) | точечные/прожекторы и солнце; тени — `shadow_settings` |
| Камера | `CameraNode` (`world.rs:623`) + `view_camera` (`:1342`) | fov/near/far, перспектива/ортография, `active/fly`, поведение `.geb` |
| Физика | `physics: Option<BodyParams>` (`world.rs:529`), `PhysicsJoint` (`:611`), `play_physics` (`:1371`) | тела Play, джойнты, гравитация, реплей |
| Ragdoll | `ragdoll: bool`, `world/ragdoll.rs`, `ragdolls` (`world.rs:1374`) | куклы скин-нод и костные позы |
| Аниматор | `Animator` (`world.rs:1074`), `world/anim.rs` | слои клипов, NLA `.genla`, машина `.geam`, скелет |
| Партиклы | `ParticlesNode` (`world.rs:974`) + `particle_sim`/`particle_frame` (`:1486`, `:1558`) | авторская система; CPU кладёт в кадр глобально отсортированные 112-Б записи с `system_index`, предыдущими мировыми осями билборда для velocity + storage-параметры систем; flipbook/normal/distortion |
| Behavior | `behavior_graph: Vec<u64>` (`world.rs:536`), `behavior_graphs` (`:1394`), `play_bg` (`:1384`) | визуальные скрипты `.geb` и их рантайм |
| Игровой UI | `ui_doc`, `ui_src`, `ui` (`world.rs:1822`, `:1826`, `:1830`) | документы `.gui` и рантайм `UiRuntime` |
| Звук | `AudioEmitter` (`world.rs:927`), `bg_sounds` (`:1294`) | эмиттеры сцены и лупы поведений |
| Шаги | `sound_surfaces`/`footsteps` (`world.rs:564-569`), `World.footsteps` (`world.rs:1402`) | привязки/риг объекта и рантайм cues, поверхности, бюджеты; звук исполняет `graphon_audio` |
| Декаль/пост-объём/туман/проба | `DecalNode` (`:1005`), `post_volumes` (`:1848`), `fog_volume_nodes` (`:1850`), `reflection_probe_nodes` (`:1854`) | эффекты кадра, локальные объёмы и отражения |
| Пустышка | `GroupNode` (`world.rs:568`) | transform-only нода иерархии и хост attach |
| Префаб-связи | `PrefabInstance` (`world.rs:815`) | развёрнутые шаблоны и патчи |

Библиотеки ассетов — `Arc` на мир: `meshes`, `textures`, `textures_data`,
`audio_buffers` (`crates/graphon_app/src/world.rs:1278`–`:1285`); словари по
uid — материалы, шейдер-графы, `.geb`, кривые, NLA, машины, скелеты
(`:1394`–`:1552`). Идентичность и форматы ассетов — [docs/ASSETS.md](ASSETS.md).

Мир собирается из данных сцены в `from_scene_in`
(`crates/graphon_app/src/world/load.rs:50`); замена контента с сохранением
проекта/ассет-базы/рендер-тоглов — `replace_with_scene`
(`crates/graphon_app/src/world/load.rs:26`).

## Extract → RenderSnapshot

Контракт: `World` не знает о GPU; рендер получает immutable-снимок кадра
`RenderSnapshot` (`crates/graphon_render/src/snapshot.rs:881`), а
`graphon_render` не зависит от `graphon_app` (проверяется по
`crates/graphon_render/Cargo.toml:10`).

`World::extract` (`crates/graphon_app/src/world/extract.rs:262`) собирает:

- камеру и `reset_history` при смене источника вида (`:264`, `:269`);
- палитру скиннинга: `skin_palette`/`skin_base` из аниматоров, NLA и ragdoll
  (`:283`–`:365`);
- `Arc`-библиотеки мешей и текстур (`:909`);
- инстансы с разрешёнными материалами/вариантами шейдер-графов (`:923`);
- `ui` — испечённый `RenderFrame` из `UiRuntime::bake` (`:929`);
- частицы (`:932`), декали (`:941`), солнце и точечные света (`:981`, `:984`),
  reflection-пробы (`:1027`), объёмы проб (`:1057`), туманные объёмы (`:1140`);
- рендер-тоглы и настройки стадий (тени, SSAO/SAO, окклюзия, GI, SSR, planar).

Фильтр видимости — `visible_in_editor`
(`crates/graphon_app/src/world/view_filter.rs:17`); флаги окклюзии кадра N−1
приходят из `OcclusionSlot` и только фильтруют инстансы в рендере
(`crates/graphon_app/src/app.rs:1065`). Порядок стадий и семантика полей —
[docs/RENDER_PIPELINE.md](RENDER_PIPELINE.md).

## Рендер-поток

`RenderThread::spawn` поднимает поток `graphon-render`, `Drop` шлёт `Job::Exit`
и делает `join` (`crates/graphon_app/src/render_thread.rs:89`, `:140`). В цикле
(`crates/graphon_app/src/render_thread.rs:683`):

1. ожидание задания с watchdog-таймаутом, который перезаказывает `redraw`
   (`:784`);
2. `coalesce` — из очереди выживает только свежий кадр/ресайз (`:808`);
3. `sync_size`, `acquire_frame` с ретраями на `Outdated` (`:885`, `:890`);
4. кодирование кадра (split/parallel encode — [docs/THREADING.md](THREADING.md));
5. `queue.present` и `pacing.on_present` (`:1139`);
6. readback фото/превью/окклюзии и публикация `FrameReport`
   (`:1248`–`:1258`);
7. `request_redraw` (`:1263`).

Свёрнутое окно пропускает GPU-путь, но доводит дельты UI (`:875`). Подробности
таймингов, readback и параллельного encode не дублируются —
[docs/THREADING.md](THREADING.md).

## Play / Stop

- Play (`F5`, `EditorAction::TogglePlay` — `crates/graphon_app/src/editor_hotkeys.rs:886`,
  `crates/graphon_app/src/app/hotkeys.rs:721`): редактор берёт
  `WorldSnapshot` (`EditorSession::play_snapshot`,
  `crates/graphon_app/src/editor/session.rs:305`) и вызывает
  `World::start_play` (`crates/graphon_app/src/editor/scene_io.rs:162`).
- `start_play` собирает `ReplayWorld`, тела по `physics:`, ragdoll-план и
  рантаймы поведений (`crates/graphon_app/src/world/play.rs:1433`); рендер
  идёт из активной камеры, редакторский ввод отключён (`World::playing`,
  `crates/graphon_app/src/world.rs:1346`); footstep-рантайм очищается
  (`crates/graphon_app/src/world/play.rs:1614`). Ядро физики и реплей —
  [docs/PHYSICS.md](PHYSICS.md).
- Stop — `stop_play`: дамп реплея в `artifacts/replay/last.grpl`, снос
  физики/поведений/партикл-рантайма, очистка `footsteps` и `rebuild_ui`
  (`crates/graphon_app/src/world/play.rs:1765`, `:1826`); редактор затем
  восстанавливает мир из снимка (`crates/graphon_app/src/editor/scene_io.rs:175`).
- Снимок содержит только мутируемый контент (пулы, время, UI-документы), но не
  библиотеки ассетов и рендер-режимы (`crates/graphon_app/src/world.rs:2727`,
  `crates/graphon_app/src/world/play.rs:3097`).
- Play не пишется в undo-историю; сейвы `.gesave` — отдельная подсистема
  ([docs/SAVES.md](SAVES.md)), загрузка сейва не ломает редакторский снимок
  (`crates/graphon_app/src/world/save_data.rs:554`).
- Пауза симуляции — `F6` (`SimPause`), шаг кадра — `F10`
  (`crates/graphon_app/src/app/hotkeys.rs:726`, `:743`), `STEP_DT` фиксирован
  (`crates/graphon_app/src/app.rs:218`).
- Плеер: вход в Play сразу после создания окна, автосейв и «продолжить» из
  последнего слота (`crates/graphon_app/src/app.rs:1717`, `:543`).
- Выход из приложения из графа (`quit-app`): плеер закрывается штатным путём,
  редактор только стопит Play (`crates/graphon_app/src/app.rs:2331`).

## Ввод

События приходят в `App::window_event` (`crates/graphon_app/src/app.rs:1758`) в
фиксированном порядке воронок:

1. `editor.on_window_event` — клик по панели съедается (`:1762`);
2. игровой UI в Play: `UiInputMode::Ui` поглощает попадания (`:1778`);
3. `input_capture_key` — окна «Ввод»/«Настройки» перехватывают нажатие
   (`crates/graphon_app/src/app/hotkeys.rs:110`);
4. Play: клавиатурная навигация UI (`ui_nav_dispatch`) и `play_key`
   (`crates/graphon_app/src/app.rs:1968`, `crates/graphon_app/src/app/hotkeys.rs:62`);
5. редактор: `held_chords`, Esc вне карты (`viewport_esc`), диспетч аккорда
   (`crates/graphon_app/src/app/hotkeys.rs:258`, `:47`).

Клавиши разбираются по `PhysicalKey::Code` — раскладка не влияет на WASD
(`crates/graphon_app/src/input.rs:1`). Клавиатура/мышь Play складываются в
`InputManager` по карте `.geim` (`crates/graphon_app/src/input_map.rs:148`);
снимок `InputState` уходит в мир одним пакетом за кадр и сбрасывается
`end_frame` (`crates/graphon_app/src/app.rs:811`,
`crates/graphon_app/src/world/play.rs:3020`). Дельты мыши при захвате берутся из
raw `DeviceEvent::MouseMotion` (`crates/graphon_app/src/app.rs:2401`).

Полная карта действий и ребинды — [docs/HOTKEYS.md](HOTKEYS.md); формат `.geim`
и окно «Ввод» — [docs/ui.md](ui.md).

## Камеры

Источник вида выбирает `World::camera` (`crates/graphon_app/src/world/camera.rs:482`):
Play → активная камера-сущность (active → первая `fly` → первая), Edit →
`view_camera` либо редакторская орбита/свободная камера (`view_params` —
`crates/graphon_app/src/world/camera.rs:554`, `play_source_camera` — `:578`).
Проекция ноды — `CameraNode::proj_mat` (`:30`), NDC z ∈ [0, 1]. Модель данных,
`.ges`-формат и поведение Play — [docs/CAMERAS.md](CAMERAS.md).

## Игровой UI overlay

Игровой UI — только Screen Space – Overlay: `UiRuntime` живёт в
`World::ui` и печётся в `RenderSnapshot.ui` при extract
(`crates/graphon_app/src/world/extract.rs:929`). Пасс `ui_overlay` рисует его в
отдельную sRGB8-текстуру, финальный блит блендит premultiplied **до**
egui-оверлея редактора; фотокадр остаётся без UI
(`docs/RENDER_PIPELINE.md:151`, `docs/ui.md:916`). Viewport/`origin` в PIE
подгоняются под дырку между доками (`crates/graphon_app/src/app.rs:896`),
рантайм пересобирается на Stop (`crates/graphon_app/src/world/ui.rs:82`).
Дизайн, ввод и ограничения — [docs/ui.md](ui.md).

## Что читается при старте

Код в таблице сокращён до имени файла — все они лежат в
`crates/graphon_app/src/`.

| Что | Источник | Код |
|---|---|---|
| Реестр uid | `uids.map` (плеер) либо скан `assets/` + `.meta` | `world.rs:2850` |
| Проект | `GRAPHON_PROJECT` либо `project.gproj` рядом с `assets/` | `world.rs:2875`, `project.rs:464` |
| Сцена | `GRAPHON_SCENE` либо `assets/scenes/demo.ges` | `world.rs:2881`, `scene/defs.rs:47` |
| Последняя сцена (редактор) | `editor_settings.last_scene` | `app.rs:376` |
| Стартовая сцена (плеер) | `project.start_scene` (uid → путь) | `app.rs:2421`, `project.rs:348` |
| Настройки редактора | `%APPDATA%\graphon\editor_settings.yaml` | `editor_settings.rs:779` |
| Конфиг плеера | `data/player.cfg` | `app.rs:127` |
| Звуки шагов каталога | `project.gproj.surfaces` → `reload_surface_audio` после старта/смены сцены | `world.rs:2917`, `world/load.rs:62` |

Ошибки проекта/сцены не роняют запуск: мир живёт на дефолтах, а текст ошибки
показывается окном загрузки (`crates/graphon_app/src/app.rs:1659`).

## bin-таргеты

Все файлы `crates/graphon_app/src/bin/*.rs` — отдельные бины. Категории:
инструменты (пишут артефакты/ассеты), headless-смоуки GPU-пассов (рендер без
окна, PNG в `artifacts/`), диагностика и A/B-замеры.

| Бин | Назначение |
|---|---|
| `graphon_app` | редактор (`src/main.rs`) |
| `player` | плеер: `data/` рядом с exe, сразу Play |
| `player_smoke` | N кадров Play на стартовой сцене без окна |
| `screenshot` | offscreen-рендер тест-сцены по debug-видам |
| `scenedump` | запись встроенной демо-сцены в `.ges` |
| `pathtrace` | CPU-эталон освещения для валидации GI |
| `ptmetrics` | численные метрики шума/размытия PNG |
| `pt_trail_smoke` | след temporal-накопителя трассировщика |
| `gi_accum_smoke` | накопление SSRTGI |
| `screen_indirect_smoke` | поздний custom-indirect проход |
| `async_compute_smoke` | split-encode и native async compute |
| `upload_belt_smoke` | A/B upload-ring |
| `occlusion_smoke` | Hi-Z окклюзионный куллинг |
| `z_prepass_perf_smoke` | цена/выгода Z-prepass |
| `tess_smoke` | GPU-тесселяция |
| `mesh_blend_smoke`, `depth_fade_smoke` | depth fade / mesh blend |
| `hashed_alpha_smoke` | hashed alpha на deferred-пути |
| `cloth_two_sided_smoke`, `sg_two_sided_smoke` | двусторонние поверхности |
| `custom_lighting_smoke`, `unlit_scene_smoke` | custom lighting / unlit |
| `decal_smoke` | декали A/B |
| `point_shadow_smoke`, `shadow_probe` | тени: A/B и облёт сцены |
| `ssao_smoke` | настройки GTAO |
| `ssr_hiz_perf_smoke`, `ssr_temporal_smoke`, `ssr_terrain_smoke` | SSR: Hi-Z, стабильность, репро |
| `reflection_probes_smoke`, `probe_volume_smoke` | cube-пробы и объёмы световых проб |
| `planar_mirror_content_smoke`, `planar_perf_smoke` | planar-отражения: контент и цена |
| `fog_bands_smoke`, `fog_temporal_smoke` | туманные ленты и temporal-стабильность |
| `light_complexity_smoke` | debug-view сложности света |
| `sg_smoke` | шейдер-графы: кадр и превью шара |
| `curve_smoke`, `nla_smoke` | кривые `.gecv` и NLA `.genla` |
| `navmesh_smoke` | запекание навмеша и агент в Play |
| `ai_demo_smoke` | готовая AI-арена: патруль, восприятие, chase и слоты отряда |
| `scatter_camera_smoke`, `terrain_grass_smoke` | расселение/трава при движении камеры |
| `terrain_smoke`, `terrain_bake` | тайловый терраин: смоук и нарезчик |
| `speedtree_smoke` | импортёр SpeedTree raw XML |
| `survarium_character_smoke` | конверсия персонажа FBX/DDS → GE |
| `ui_designer_smoke`, `ui_msdf_smoke`, `ui_wave1_smoke` | бейк `.gui`, MSDF-текст, виджеты |
| `input_smoke` | карта `.geim`, оверрайды, окно «Ввод» (без GPU) |
| `profiler_smoke` | история `FrameReport` и панель «Профайлер» |
| `preview_probe` | 3D-превью Content Browser |
| `user_scene_repro` | репро пользовательской сцены |
| `font_bake` | TTF → MSDF `.gtex` |
| `glbin` | генератор glTF-ассета |
| `icon_gen` | процедурная иконка `player_icon.ico` |

## Инварианты

- `World` не знает о GPU; рендер получает только `RenderSnapshot`
  (`crates/graphon_app/src/world.rs:2`, `crates/graphon_app/src/world/extract.rs:261`).
- Surface создаётся на главном потоке; acquire → encode → submit → present
  живут в рендер-потоке (`crates/graphon_app/src/app.rs:1598`,
  `crates/graphon_app/src/render_thread.rs:683`).
- Между потоками — только owned-`Job` через канал; по каналу не передаются
  ссылки на стек кадра или `World`. Общие `ReportSlot`/`OcclusionSlot` —
  отдельные `Arc<Mutex>` для скалярных снимков отчёта и флагов окклюзии
  (`crates/graphon_app/src/render_thread.rs:1`, [docs/THREADING.md](THREADING.md)).
- Кадр заказывает рендер-поток после `present`; главный поток не копит очередь
  (`crates/graphon_app/src/app.rs:1208`).
- Клавиши — по `PhysicalKey`, игровой ввод — снимком `InputState` за кадр.
- Один вход в Play и один снимок мира: Stop всегда откатывает к состоянию до
  F5 (`crates/graphon_app/src/editor/scene_io.rs:162`); сейвы вне undo.
- Шаги — часть Play: вне Play очередь cues очищается, рантайм не сериализуется,
  авторские привязки/риг живут в `.ges` (`crates/graphon_app/src/world/footsteps.rs:172`,
  `crates/graphon_app/src/world/play.rs:1614`).
- Экранный `origin` игрового UI совпадает с видимой областью вьюпорта, а не
  окна (`crates/graphon_app/src/app.rs:896`).
- Игровой UI блендится premultiplied до egui-оверлея; фото — без UI
  (`docs/RENDER_PIPELINE.md:151`).
- Порядок стадий рендера фиксирован `graphon_render::stage::default_stages()`
  и не строится в рантайме — [docs/RENDER_PIPELINE.md](RENDER_PIPELINE.md),
  [docs/RENDER_GRAPH.md](RENDER_GRAPH.md). Pass-list многопроходного
  материала исполняется внутри трёх фиксированных anchor-стадий —
  [docs/MATERIAL_PASSES.md](MATERIAL_PASSES.md).

## Связанные документы

- [docs/THREADING.md](THREADING.md) — владельцы потоков, readback, параллельный encode.
- [docs/SAVES.md](SAVES.md) — `.gesave` и семантика сохранения в Play.
- [docs/ASSETS.md](ASSETS.md) — uid, `.meta`, `.runtimes/**`, форматы ассетов.
- [docs/AUDIO.md](AUDIO.md) — `graphon_audio` и снимок `AudioFrame`.
- [docs/PHYSICS.md](PHYSICS.md) — `graphon_jolt`/`graphon_physics`, Play и реплей.
- [docs/CAMERAS.md](CAMERAS.md) — камеры сцены и Play.
- [docs/HOTKEYS.md](HOTKEYS.md) — карта действий и ребинды.
- [docs/ui.md](ui.md) — редакторский egui-UI и игровой UI.
- [docs/EDITOR_ROADMAP.md](EDITOR_ROADMAP.md) — этапы редактора.
- [docs/RENDER_PIPELINE.md](RENDER_PIPELINE.md) — стадии кадра.
- [docs/RENDER_GRAPH.md](RENDER_GRAPH.md) — DAG ресурсов и пассов.
- [docs/BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md) — `.geb` и поведенческий рантайм.
- [docs/SHADER_GRAPH.md](SHADER_GRAPH.md) — шейдер-графы `.gsg`.
- [docs/HANDWRITTEN_WGSL.md](HANDWRITTEN_WGSL.md) — рукописные WGSL и биндинги.
- [docs/GRASS_RENDERING.md](GRASS_RENDERING.md) — трава/расселение.
- [docs/BUILD.md](BUILD.md) — сборка игры и раскладка `data/`.

<!-- Список бинов сверён с src/bin/ и содержимым target/debug/*.exe; часть exe
     в target/debug (encoder_diagnosis, gsgdump, __main_menu_preview) не имеет
     исходников в src/bin — наследие прошлых ревизий, в документ не включены. -->

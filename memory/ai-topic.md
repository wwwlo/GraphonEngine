---
name: ai-topic
description: ИИ в GE — P0–P5 и ai_demo закоммичены в 084869b; дальше perf, nav correctness и новые возможности
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# ИИ (2026-12-02)

Отдельного AI-модуля нет только в старом смысле: есть крейт `graphon_alife`
(goap, cognition, needs, utility, knowledge, behavior, terrain) — актуальное
описание в [[alife-topic]]. Разделы ниже — исторические записи 2026-12-02/03
о стеке ИИ на behavior-графах:

- **Логика** — `.geb` behavior-графы: типизированные exec/data-связи,
  149 видов нод ядра (было 145; 116 `core_registry` + 29 домен app; фиксирует
  `combat_tests::registry_core_plus_domain_count`). Домен app — 11 групп,
  включая `alife_nodes` и `simulation_nodes`. Blackboard — переменные
  графа (`vars`) + entity vars (`get/set-entity-var`) + групповые переменные
  отряда (`get/set-group-var`, `get/set-group-entity`); на сущность можно
  повесить список графов. `on-fixed-update` — фикс-шаг 1/60 после физики,
  `on-update` — покадрово (до физики; камерные — после). Подробности —
  [[behavior-graph-v2]].
- **Движение** — навмеш `.genav` v4 (было v2; Recast-подобное запекание
  вынесено в `graphon_navigation`, в `crates/graphon_app/src/nav/` остался
  фасад), A* по полигонам + funnel. Нода `move-to`
  строит путь через `BgHost::nav_path`, шагает капсульным контроллером,
  репланит при сдвиге цели >0.2 м; состояние пути — в `.gesave`.
- **Бой/цели** — `chase` ищет ближайшую сущность по тегу
  (`find_by_tag_cached`, иерархические теги `ai.enemy` → `ai.enemy.ranged`),
  идёт к ней по навмешу и бьёт с кулдауном `attack_rate`; без навмеша —
  прямое движение. Плюс `find-target` (восприятие), `damage/heal/set-health/raycast/weapon/reload/ragdoll`.
- **Анимация** — `.geam`-машины с условиями/Any State, параметры пишут те
  же ноды ([[animation-topic]]).

## Проверенные ограничения (2026-12-02)

- `chase` ходит по `nav_path` (fallback — прямая при отсутствии навмеша/пути).
  World-тест `chase_moves_then_attacks_with_cooldown` без `.genav` опирается
  на fallback — его нельзя убирать.
- Восприятие есть — `find-target` (категория Combat, не отдельный enum):
  тег + дальность + конус XZ + LOS. `cast_ray` бьёт только по телам физики
  Play, а игрок-капсула телом не является; поэтому блокировка — только если
  попадание ближе цели на запас (0.05 м), а не «попал в другой id».
- `BgHost` отдаёт `entity_transform` (дефолт None); `World` — через
  `world_transform_of`; forward = `-z_axis`.
- Троттлинг есть: `tick_interval` плюс дистанционный LOD
  (`lod_distance`/`lod_interval`); Fixed-графы не троттлятся, пропущенные
  события и `dt` накапливаются (docs/BEHAVIOR_GRAPHS.md §3 AI-LOD).
- Crossing-aware ranking реализован: `rerank_by_crossings` и
  `crossings_with_budget` в `graphon_behavior/src/arrange.rs`.
- `find_by_tag_cached` кеширует по `tag_version`. Путь `nav_path` первым
  waypoint содержит поднятый старт (паритет MoveTo) — первый тик обычно
  только переключает индекс без шага.
- `FakeHost` (graphon_behavior::testutil) двигает позицию сам при
  `move_character`, `ray` — один законсервированный ответ на все лучи;
  добавлено поле `nav_calls` для тестов реплана.

- Отряды, групповые переменные, GOAP и экономика больше не «отсутствуют»:
  persistent squads, фракции, экономика, торговля, территории, население и
  квесты реализованы в `graphon_alife` ([[alife-topic]]).

## Статус реализации

P0+P1 реализованы 2026-12-02 (два параллельных субагента, файлы разделены),
вошли в `084869b`. `docs/BEHAVIOR_GRAPHS.md` обновлён (§1/§3/§4). Два раунда
`code-reviewer`: первый нашёл 8 замечаний (5 мест тег-списков, self-hit
луча, A* каждый кадр, паника битого сейва, self-target, «видна»,
пробелы тестов, docs) — все исправлены; второй подтвердил закрытие и
попросил world-тест исключения стрелка и тест `find-target` в тег-списках
— добавлены (`raycast_from_own_body_excludes_shooter`,
`tag_ops::rename_flow_hits_scene_and_graph` с v2 `find-target`).
Проверки: `graphon_app --lib` 1393 passed / 8 ignored, `graphon_behavior`
73/1, `graphon_physics` 38, debug `cargo build` зелёный. Наблюдался
посторонний флейк `shader_graph_panel::tests::arrange_undo_redo_refreshes_graph_and_function`
(1 падение на 9 полных прогонов, 0/20 изолированно) — к P0/P1 отношения
не имеет, не чинился. P2 реализован и review закрыт 2026-12-02
(закоммичено `084869b`). P3 реализован в коде (nav.rs: watchdog/`avoid_tag`,
`nav/path.rs::find_path_partial`; отдельного review-прогона в этой
сессии не было). P4 реализован 2026-12-02 и review закрыт (закоммичено `084869b`).
P5 (off-mesh links) также реализован и вошёл в `084869b`.

### P0. Chase по навмешу (реализовано, закоммичено `084869b`)

- Общий шаг вынесен из `move-to` в `nav.rs`:
  `MoveToPathState::step(pos, arrive, speed, dt) -> PathStep { step: Option<Vec3>, arrived: bool }`;
  семантика MoveTo сохранена (`arrive.max(0.05)`, при смене waypoint шага
  нет, на последнем — `arrived`).
- Chase: `ChaseState { cooldown, path: Option<MoveToPathState> }` в `local`;
  путь через `nav_path`, реплан при сдвиге цели >0.5 м или исчерпании
  пути; атака только в `attack_range`. Нет навмеша/пути — прежнее прямое
  движение. Старый сохранённый local (голое число) читается как cooldown
  без пути.
- Тесты — в `combat_tests.rs`: обход угла, реплан, fallback без навмеша.

### P1. Восприятие (реализовано, закоммичено `084869b`)

- `BgHost::entity_transform(id) -> Option<glam::Mat4>` — дефолт `None`;
  World реализует через `world_transform_of`, `FakeHost` — по карте
  `transforms`.
- Нода `find-target` в `behavior_graph/perception.rs`, категория Combat
  (enum не расширяем). Exec-вход; выходы: exec «далее», `target(Entity)`,
  `dist(F32)`, `visible(Bool)`. Параметры: `target_tag` (SRC_TAGS),
  `include_children`, `range` (20), `fov_deg` (120, 0..=360),
  `eye_height` (1.6), `require_los` (true). Результат — в `rt.local`, как
  у `Raycast`, `eval_out` читает; нет цели → 0/0/false.
- FOV: forward по XZ из `-z_axis`; при `entity_transform == None` проверка
  пропускается (совместимость с хостами без трансформа). LOS — от
  `eye = pos + Y*eye_height` к глазу цели; блокирует только попадание
  ближе цели на 0.05 и не в саму цель.
- Реестр 139→140; тесты inline в `perception.rs`.

### P2. AI-LOD (реализовано, review закрыт, закоммичено `084869b`)

`BehaviorGraph.tick_interval: f32` (serde default 0 = каждый кадр,
непишется при 0) → `BgPlan.tick_interval`. Нормализация одна:
`BG_MAX_TICK_INTERVAL=10`, `normalize_tick_interval` (NaN/inf→0, clamp
0..10) в `from_geb_str`/`canonicalize`/compile/панели. В `PlayBg` —
`tick_accum`/`pending_events`/`skipped_frame`; `play_bg_run_schedule`
копит dt, на тике отдаёт `pending + current` и dt разом; в конце прохода
пропустившим дописывается финальная шина (события поздних графов);
interval=0 — старый путь без клонов шины; fixed не троттлится.
`load/store_behavior_graph` сбрасывают `bg_plans[uid]` — новый интервал
применяется со следующего Play. Поле «Тик:» в шапке (0..10) + guard.
Тесты: core normalize/round-trip/plan, app throttle/dt/events/fixed/zero,
поздний публикатор, camera pass, exact pending count, cache invalidation,
panel. Первый review: 2 major (кеш bg_plans, события поздних графов) +
3 minor (клоны шины, тесты camera/late, clamp inf) — исправлены; второй
review: ship, добавлены тест кеша и проверки длины очереди. Проверки:
`graphon_app --lib` 1401/8 ignored, `graphon_behavior` 74/1, debug build
зелёный. Distance-LOD и глобальный бюджет не входили.

### P3. Расталкивание и частичный путь (реализовано, закоммичено `084869b`)

В общем шаге пути (`nav.rs`) — `separate_step` по параметру `avoid_tag`
(пусто = выкл, радиус 1.2, без соседей за спиной), watchdog прогресса
(1 с → реплан, 3 неудачи → «не удалось») в `MoveToPathState`
(`last_pos/stuck/tries/needs_replan`), `find_path_partial` в
`nav/path.rs` (A* до ближайшего достижимого полигона + `complete`);
`BgHost::nav_path_partial` (дефолт — полный `nav_path`); `MoveTo`/`Chase`
идут им. Тесты: separation, обход/реплан/недостижимая цель,
`partial_path_*`.

### P4. Отряды (реализовано, review закрыт, закоммичено `084869b`)

- Групповой blackboard: `BgHost::group_var/set_group_var` (дефолт
  None/false), `World.bg_group_vars` — BTreeMap `(tag, key) → BgValue`,
  сброс в start/stop Play, в сейвы не входит. Ноды `get/set-group-var`
  (f32) и `get/set-group-entity` (entity + выход «есть»; 0 у потребителей
  через `own_or` = своя сущность).
- `claim-slot`: `BgSlotClaim{claimant,index,expires}` +
  `graphon_behavior::host::claim_slot_in` (кольцо slots×radius; повторный
  claim сохраняет индекс и продлевает TTL; ttl=0 → эпсилон на тик; при
  сжатии кольца устаревший индекс пересаживается; slots=0 → None).
  `World.bg_slots` + освобождение слотов удалённых агентов до TTL.
- Нода: входы цель/слотов/радиус, параметр TTL (2 с), выходы позиция +
  «получил»; `FakeHost` — паритетные `group_vars/slots/now`.
- Review (code-reviewer): 3 should-fix (TTL=0 схлопывал заявки, stale
  index при уменьшении slots, «0 = цель» у get-group-entity) + 1
  nice-to-have (двойной clamp slots) — все исправлены, добавлены тесты
  host.rs/group.rs. Проверки: `graphon_app --lib` 1414/8 ignored,
  `graphon_behavior` 77/1, clippy обоих крейтов и rustfmt чистые.

### Демонстрационная AI-карта (2026-12-02, закоммичено `084869b`)

- Добавлены `assets/scenes/ai_demo.ges`, `assets/nav/ai_demo.genav` и шесть
  графов `assets/behaviors/ai_demo/`: FPS-игрок с HP, четырёхточечный патруль
  вокруг препятствия, страж `find-target → chase` (FOV/LOS/memory), два
  преследователя, отряд из трёх агентов через group entity + `claim-slot`,
  разрушаемая мишень. Общие `.geb` не менялись.
- Исправлен формат `.ges`: необязательный `GesSettings.navmesh` теперь пишется
  из `SceneData.navmesh_rel` и читается обратно; старые сцены без поля не
  меняются. Файлы: `scene/defs.rs`, `scene/convert.rs`, `importer.rs`; тест
  `scene::tests::navmesh_rel_round_trip`.
- Важные авторские правила демо: тело игрока имеет отдельный `player.combat`,
  а ствол остаётся `player/viewmodel`, иначе ближайший viewmodel перехватывает
  цель и Damage не находит HP. `player_health.geb` обязан идти первым в списке:
  `World::bg_var_f32` читает только первую запись `play_bg` сущности.
- После предупреждений загрузки в `project.gproj` добавлены `player.combat`,
  `viewmodel`, `target`, `ai.patrol`, `ai.guard`, `ai.enemy`, `ai.squad`.
  Несмотря на текст предупреждения, текущий `FindByTag` фактически сканирует
  теги без фильтрации словарём; словарь — валидация/закрытый авторский реестр.
- `ai_demo_smoke` проверяет канон/компиляцию всех графов, реально связанных со
  сценой (objects+cameras), сохранённый навмеш, обход, сближение, min HP=0 и
  разведение слотов. Он также загружает `project.gproj`, требует пустой
  `unknown_scene_tags` и проверяет, что `player.combat` находит только тело.
  Standalone бин выставляет CWD в repo root; `--bake` канонизирует/перезапекает
  только новые ассеты и восстанавливает потерянную `settings.navmesh`;
  `--screenshot` пишет `artifacts/ai_demo.png` без полного `AssetRegistry::scan`
  и лишней перезаписи чужих `.meta`.
- Review нашёл и закрыл выбор ствола вместо тела, невозможность relink при
  `--bake`, CWD-зависимость и неполный список графов; повторный review чистый.
  Проверки: scene tests 88, behavior_graph 174/6 ignored, project tests 16,
  обычный/bake/screenshot smoke и запуск exe из `crates/graphon_app`, debug
  build, clippy all-targets и fmt — зелёные. После добавления тегов smoke не
  содержит предупреждений о неизвестных тегах. Первоначальный оконный Play не
  запускался; актуальные live-проверки — в следующем подразделе.

### Исправления дёрганья и отложенного роста памяти (2026-12-03, закоммичено `084869b`)

- Движение всех пяти AI-графов демо переведено на `on-fixed-update`: LOD больше
  не двигает капсулы накопленными рывками. `MoveTo`/`Chase` сохраняют прежний
  путь при `Pending`, принимают поздний ответ с фактическим `requested_to` и
  на каждом тике запрещают считать конец устаревшего пути прибытием/прямой
  добёжкой. В `World` `BgFrame.root_plan_uid` отделяет очереди путей по графам;
  готовый путь будит LOD-граф ровно один раз, а осиротевший `nav_ready` живёт
  до TTL 30 с (перекрывает максимальный LOD-интервал 10 с).
  Fixed-события без physics не накапливаются.
- Дополнительно закрыты: бесконечная остановка `chase` без навмеша после
  исчерпания backoff и потеря `find-target` memory между дистанционными
  LOD-тиками (учитывается фактический накопленный `frame.dt`). Два review,
  финальный verdict Ship.
- Проверки 2026-12-03: behavior_graph 178/6 ignored, graphon_behavior 78/1,
  nav 72, AI world-smoke 7200 кадров, workspace debug build, clippy и fmt —
  зелёные. Полный graphon_app lib: 1475 passed, 8 ignored; `ribbon_scenes_popup_switch`
  тогда падал из-за разросшегося списка сцен — позже тест переключён на
  видимую верхнюю `anim_smoke` и проходит.
  Оконный Play после финальных правок работал 205 с и оставался отзывчивым;
  после ленивого роста память вышла на плато (~449→450 МиБ за последние 120 с).
  Плавающий прошлый всплеск до гигабайтов не воспроизвёлся, поэтому постоянная
  утечка не доказана. Замеры — `artifacts/ai_editor_memory_final*.csv`.

### P5-авторинг, Y-aware partial и runtime-фиксы (2026-12-03, закоммичено `54ed528`)

- **P5:** `bake_with_links` переносит `links` через перезапекание (окно
  «Навмеш» и `ai_demo_smoke --bake`); в окне появилась секция «Off-mesh
  связи» — список, «×», «+ Связь из выделения» (primary + первый
  `extra_selected`). Концы прижимаются `snap_to_navmesh`, точка вне сетки
  отклоняется; add/remove мутируют копию и заменяют `world.navmesh` только
  после успешной записи `.genav`; при ошибке `.meta` файл откатывается.
- **Nav:** fallback Dijkstra выбирает грань по XZ+|Δy|; высота угла funnel
  берётся только по двум граням портала (не по всему коридору); цена
  off-mesh в A* не меньше длины перехода. Тесты: два этажа в одной XZ,
  funnel-lift, round-trip links.
- **Runtime/perf:** `NavReady.woke` — будит LOD-граф один раз; TTL 30 с;
  spatial grid читает `instance.transform` напрямую; fixed-pass без Fixed-
  графов не строит locals; scheduler строит один `BgEntityMeta` на проход,
  alive — по meta; `claim_slot` dead — HashSet; `ai_perf_tests` пишет `wall_ms`
  (58 baseline / 56 после, шум, не A/B — `artifacts/ai_perf_before_after.md`).
- **Проверки:** `graphon_app --lib` 1482 passed / 8 ignored, `graphon_behavior`
  78/1, `nav` 60, `navmesh_window` 4, fmt/clippy/build debug зелёные;
  `ai_demo_smoke` (1500 кадров/25 с: патруль 59.11 м, страж 17.55 м, HP 0,
  слоты) и `navmesh_smoke` (оверлей+окно) зелёные; живой `GRAPHON_PLAY=1`
  на ai_demo открылся, прыжок виден в `artifacts/ai_demo_live_jump.png`,
  лог без warn/panic.
- **Демо-связи:** в `assets/nav/ai_demo.genav` две связи — через стену LOS
  (`x 2.2→5.8, z=-7`) и через центральное препятствие (`x=-8, z 1.5→6.5`).
  Патруль получил точку `(8,0,-7)` за стеной и прыгает туда/обратно; chasers
  тоже используют link, поэтому окно смоука увеличено до 1500 кадров.
  `ai_demo_smoke` проверяет 2 links и traversal в путях через стену.
- Коммит `54ed528`; `ribbon_scenes_popup_switch` починен под возросший
  список сцен (тест переключён на верхнюю `anim_smoke`); известный
  order-dependent флейк `world::nla::tests::load_nla_asset_uid_stable_and_refresh`
  (изолированно проходит, в полном прогоне иногда падает) не чинился.

### Отладка ИИ в Play (2026-12-03, a153564)

- Тогл «Вид» → «Оверлеи» → «ИИ» (`show_ai_debug`, default false, сохраняется
  в `ViewportPrefs`) включает пути MoveTo/Chase, оставшиеся waypoints,
  актуальную позу цели Chase, блокировки/stuck/репланы, таймер неудачного
  MoveTo и HUD очереди A*. Источник — `World::ai_debug_snapshot()` над живыми
  `play_bg`/`rt.local`, отдельного runtime-состояния нет. Учитываются и
  `MoveToPathState`, и `ChaseState`, и `MoveToRetry`; порядок снимка
  детерминирован. Пути разбиваются на видимые участки, а не исчезают целиком
  при waypoint за камерой; off-mesh и активный прыжок имеют отдельные дуги.
- Найденный старый дефект закрыт: `navmesh_overlay_ui` теперь вызывается из
  живого `editor/frame.rs`; в Edit рисуются `NavMeshData.links` и направление
  односторонних связей. Документация — `docs/BEHAVIOR_GRAPHS.md`.
- Code-review нашёл потерю отказавшего MoveTo, недостижимый порог цвета
  stuck=1.0, устаревшую точку движущейся цели Chase и пропадание всего пути
  за камерой; все четыре исправлены, повторный review чистый.
- Проверки: `graphon_app --lib` 1503 passed / 8 ignored / 0 failed,
  debug build, clippy lib и fmt зелёные; `ai_demo_smoke` и `navmesh_smoke`
  зелёные. Живая визуальная проверка AI-оверлея НЕ выполнена: Computer Use
  был недоступен для node_repl-сессии; запущенный тестовый редактор остановлен,
  процесс отсутствует по tasklist.

### Визуальные waypoint-метки маршрута (2026-12-03, a153564)

- Пользователь выбрал именно редакторские waypoint-метки, НЕ физические
  sensor-триггеры. В `ai_demo.ges` четыре прежние Vec3 стали пустышками
  `Waypoint A–D` (id 70–73) с прежними координатами `[-12,0,8]`, `[8,0,-7]`,
  `[-12,0,0]`, `[-4,0,8]`. Они используют существующие иконки, выделение,
  иерархию и gizmo; mesh/physics отсутствуют, поэтому игровой кадр и `.genav`
  не меняются. Подписи — «Вид» → «Оверлеи» → «имена».
- `patrol.geb` использует для каждой точки `constant-entity → get-position →
  move-to`; перемещение метки меняет маршрут без правки графа. Ноды и рёбра
  приведены к каноническому порядку сериализатора. Порядок маршрута остаётся
  A → B → C → D; отдельный review ошибочно прочитал правильные выходы branch 12,
  файл на этот счёт не менялся.
- `ai_demo_smoke` дополнительно проверяет id, координаты, entity/data-связи и
  фактическое посещение всех четырёх точек (XZ distance ≤0.36). Для полного
  цикла 1500 кадров/25 с недостаточно: default увеличен до проверенных
  3000/50 с. Финальный smoke зелёный: патруль 113.87 м, все четыре точки
  посещены, страж 17.55 м, HP 0, слоты разведены; clippy bin и fmt зелёные.
  Полный `graphon_app --lib` остаётся 1503 passed / 8 ignored / 0 failed.
  Документация — `docs/BEHAVIOR_GRAPHS.md`; живой визуальный осмотр новых
  значков также не выполнен из-за недоступного Computer Use.

### Навмеш и сохранённые камеры (2026-12-03, a153564)

- Пользователь сообщил об исчезновении навмеша при закладках 1/2/3 на ai_demo.
  Фактические `SceneCameraPrefs` в конфиге валидны; причина — старый
  all-or-nothing пропуск полигона, если хотя бы одна вершина была за near-plane.
  Теперь `navmesh_overlay` режет каждый полигон Sutherland–Hodgman до проекции
  и рисует видимый контур вместе с границами; полностью скрытые грани пропускаются.
- Мировой forward берётся из ТРЕТЬЕЙ СТРОКИ view: `-Vec3::new(view.x_axis.z,
  view.y_axis.z, view.z_axis.z)`. `-view.z_axis.truncate()` неверен для
  повёрнутой камеры: третья колонка смешивает коэффициенты базиса.
  `world_face`, clipped и screen points используют переиспользуемые scratch Vec,
  а не новые аллокации на грань каждый кадр.
- Тесты реально пересекают near-plane, проверяют полностью скрытую грань и
  геометрию наконечника у конца off-mesh связи. Финальный однопоточный полный
  прогон: 1505 passed / 8 ignored / 0 failed; `navmesh_smoke`, clippy, fmt и
  свежий debug `graphon_app.exe` зелёные. В параллельном полном прогоне дважды
  проявился unrelated флейк arrange — см. [[sg-topic]]. Живое переключение
  закладок не проверено: CUA оставался недоступен.

### Упрощение navmesh и устранение «веера» (2026-12-03, `4e1a07c`; Import/Export и `_walk` — `20636f8`)

- Причиной длинных треугольников был аварийный fallback `ear_clip`, соединявший
  первую живую вершину со всеми остальными. Recast-первоисточники и пайплайн —
  [[references-topic]]. Глобальный Delaunay для базового полимеша не нужен.
- На плоских петлях теперь удаляются коллинеарные hard-середины только при
  неизменном наборе соседних регионов, выбирается ухо с кратчайшей диагональю,
  нулевые вершины/треугольники отбрасываются. CW-вход ремапит индексы в исходный
  массив; merge не смешивает регионы. Приоритет merge сознательно оставлен
  «первый допустимый»: выбор глобально лучшего ребра менял топологию и ломал
  funnel на многоуровневой сцене.
- **Важное ограничение:** detail mesh в GE отсутствует, поэтому наклонные петли
  используют консервативный порядок ушей и сохраняют плотные вершины как образцы
  высоты. Нельзя безусловно упрощать склоны или менять их диагонали: это стирает
  промежуточные высоты и разрывает рампы. Признак плоскости вычисляется per-loop,
  включая дырки; флаги плоскости при удалении вершин должны сдвигаться синхронно.
- Smoke на той же сцене дал 12 полигонов вместо 171 при 13550 ячейках; nav 66/66
  и workspace suite зелёные. Старые `.genav` требуют перезапекания. Дальнейшее
  качественное упрощение склонов зависит от detail mesh.

### Дальнейший план (2026-12-02; часть пунктов закрыта в `084869b`)

Пользователь запросил план устранения важных ограничений ИИ. Рекомендовано
не вводить BT/GOAP/EQS, а развивать текущий стек. Порядок:

0. Закрыть review P3 и живой smoke P0–P4 (live smoke выполнен 2026-12-03).
1. **Correctness:** self `Damage/Heal/SetHealth`; `MoveTo` при
   `tick_interval >= 0.5`; `Chase` — explicit target, LOS, alive/enabled
   filter, retry/watchdog и минимальный интервал реплана.
2. **Поведение и сейвы:** `find-target` memory/last_known_pos/hysteresis;
   очистка групповых ссылок, TTL слотов с учётом tick interval, сохранение
   AI/group state, диагностические выходы Chase.
3. **Nav correctness:** несколько этажей на XZ, Y-aware locate, clamp
   endpoints/честный `complete`, согласование капсулы с bake config;
   versioned `.genav` со старым чтением.
4. **Perf:** бюджет path requests, scratch A*, spatial index полигонов и
   соседей, устранение O(N²) scheduler/separation, дистанционный AI-LOD.
5. **Traversal:** off-mesh links/jump с ожиданием grounded и сейвом;
   wall-aware avoidance и dynamic blockers. Полный tiled rebake, ORCA,
   BT/GOAP/EQS пока не включать.

Аудит перед планом выявил конкретные дефекты: self health в Play no-op из-за
временно изъятой `play_bg`-записи; watchdog MoveTo использует позицию до
хода и ложно срабатывает при AI-LOD; Chase бьёт без LOS и не принимает цель
из find-target/group; find-target не имеет памяти/гистерезиса; group entity
и слоты протухают/не сохраняются; nav хранит один floor на XZ и игнорирует Y
при locate, сырые endpoints могут дать ложное прибытие; нет path budget,
неудачный partial может делать полный Dijkstra каждый кадр, separation и
покадровый scheduler содержат O(N²)-пути.

Контрольные сцены: стена/3+ агента при tick 0/0.25/0.5; потеря и повторное
обретение цели + save/load; мост над полом и цель за краем; 64 агента за
движущейся целью; разрыв с/без link, два агента навстречу и dynamic blocker.
Проверки каждого этапа — прежние команды ниже, метрики perf до/после в
`artifacts/`; после этапа обязателен [[code-review-after-stage]].

Проверка каждого этапа: `cargo test -p graphon_app --lib behavior_graph`,
`cargo test -p graphon_behavior --lib`,
`cargo run -p graphon_app --bin navmesh_smoke`,
`cargo fmt --all -- --check`, clippy по крейту; живой смоук на сцене со
стеной/углом и 3+ агентами.

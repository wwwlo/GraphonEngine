# Физика (graphon_jolt + graphon_physics)

Физика разрезана на два крейта: **`graphon_jolt`** — самостоятельное ядро (порт
основного функционала Jolt Physics на чистый Rust) и **`graphon_physics`** —
тонкий адаптер, дающий app-слою прежний API rapier-эпохи плюс реплей. Физика
живёт **только в Play** и работает headless: ядро не знает ни о GPU, ни о
`World`, ни об egui (`crates/graphon_jolt/src/lib.rs:1`,
`crates/graphon_physics/src/lib.rs:1`). История замены rapier3d — в
[EDITOR_ROADMAP.md](EDITOR_ROADMAP.md) (этап «Порт Jolt»).

## Границы и зависимости

| Крейт | Ответственность | Зависимости |
|---|---|---|
| `crates/graphon_jolt` | Тела, broad/narrow phase, острова, солвер, джойнты, персонаж, CCD, сон, рейкасты, детерминизм, `state_hash` | только `glam` 0.33.8 и `log` (`crates/graphon_jolt/Cargo.toml:7`) |
| `crates/graphon_physics` | API мира: авторские id ↔ тела, `BodyParams`/`ColliderKind`/`JointKind`, правила материалов, реплей `.grpl` | `glam`, `log`, `graphon_jolt` (`crates/graphon_physics/Cargo.toml:15`) |
| `crates/graphon_app` | Play: сборка мира из сцены, fixed-шаг, синк трансформов, ragdoll, события в графы | `graphon_physics` (прямого импорта `graphon_jolt` нет: `crates/graphon_app/Cargo.toml:33`) |

Направление: `app → graphon_physics → graphon_jolt`. Ядро не зависит от рендера:
его запечённые формы зеркалируются собственным `BakedShape`
(`crates/graphon_physics/src/lib.rs:74`); обратной зависимости нет — физика не
тянет `World`, `RenderSnapshot` или egui.

## Карта модулей

`graphon_jolt` (`crates/graphon_jolt/src/lib.rs:19`):

| Модуль | Роль |
|---|---|
| `body` | `MotionType`, `BodySettings`, `Body`; масса/инерция из формы, AABB-кэш, `frame_delta`/`frame_rotation_delta` (`crates/graphon_jolt/src/body.rs:14`) |
| `broad` | Динамическое AABB-дерево: вставка min-cost спуском, «жирные» боксы, пары, обходы лучом/боксом (`crates/graphon_jolt/src/broad.rs:82`) |
| `narrow` | Manifold'ы: sphere/capsule/box прямыми тестами, box-box SAT+клиппинг, mesh-BVH против примитива (`crates/graphon_jolt/src/narrow.rs:1`) |
| `gjk` | GJK ближайших точек + EPA (нормаль, глубина, свидетель) (`crates/graphon_jolt/src/gjk.rs:1`) |
| `solver` | Данные контактов/джойнтов, warm start, эффективные массы, позиционный проход, `JointMotor`/`JointSpring` (`crates/graphon_jolt/src/solver.rs:1`) |
| `world`, `world/step`, `world/query` | `PhysicsSystem`: тела, слои, шаг, острова, сон, CCD-путь, события, `cast_ray`, `state_hash` (`crates/graphon_jolt/src/world.rs:74`) |
| `island` | Union-find по контактам, джойнтам и истории пар (`crates/graphon_jolt/src/island.rs:1`) |
| `character` | Виртуальная капсула: субшаги, выталкивание, step-up, stick-to-floor (`crates/graphon_jolt/src/character.rs:1`) |
| `ccd` | Анти-тоннелинг: спекулятивные контакты против выпуклых, откат против мешей (`crates/graphon_jolt/src/ccd.rs:1`) |
| `shapes` | `Shape` (Sphere/Box/Capsule/Cylinder/Cone/Hull/Compound/Mesh), support, mass properties, рейкаст (`crates/graphon_jolt/src/shapes.rs:24`) |
| `mesh` | `TriMesh` с BVH (медианный сплит по центроидам), рейкаст, closest-point хелперы (`crates/graphon_jolt/src/mesh.rs:1`) |
| `jobs` | Минимальный scoped `JobPool` для MT-секций шага (`crates/graphon_jolt/src/jobs.rs:1`) |
| `math` | `Real = f32`, `Aabb`, инерции примитивов, `integrate_rotation` (`crates/graphon_jolt/src/math.rs:6`) |
| `stats` | `StepStats`: 11 фаз шага + счётчики нагрузки (`crates/graphon_jolt/src/stats.rs:1`) |
| `baseline`, `scenes` | Базлайн бенчей и детерминированные сцены без rand (`crates/graphon_jolt/src/scenes.rs:1`) |

`graphon_physics`:

| Модуль | Роль |
|---|---|
| `lib` | Авторские типы: `FRICTION = 0.2`, `BodyKind`, `ColliderKind`, `BakedShape`, `JointKind`, `BodyParams`, `derived_size`, реэкспорты (`crates/graphon_physics/src/lib.rs:26`) |
| `jolt_world` | `PhysicsWorldJolt` (реэкспорт как `PhysicsWorld`): id ↔ тела, запекание масштаба, COMBINE-правила, API сил/джойнтов/персонажа (`crates/graphon_physics/src/jolt_world.rs:1`) |
| `replay` | `ReplayWorld` (оп-лог мутаций) и `.grpl`: кодирование, декодирование, `replay()` со сверкой хэшей (`crates/graphon_physics/src/replay.rs:1`) |
| `jolt_tests`, `replay_tests` | Сценарии паритета с rapier-эпохой и тесты реплея |

## Тела и формы

Три вида движения, повторяющие `EMotionType`: `Static`, `Kinematic`, `Dynamic`
(`crates/graphon_jolt/src/body.rs:14`); авторский `BodyKind` — ровно эти три
(`crates/graphon_physics/src/lib.rs:30`).

- **Масса**: у `Dynamic` из объёма формы (плотность 1.0), `mass_override`
  масштабирует инерцию тем же отношением (`crates/graphon_jolt/src/body.rs:114`,
  `:120`). Авторский `BodyParams.mass` — **добавка** к массе формы, как
  `additional_mass` rapier (`crates/graphon_physics/src/jolt_world.rs:161`).
- **Формы**: `Sphere`, `Box`, `Capsule` (±half_height вдоль Y + радиус),
  `Cylinder`, `Cone` (apex в +hh), `Hull` (облако точек), `Compound` (дети с
  локальными трансформами), `Mesh` (`Arc<TriMesh>`) (`crates/graphon_jolt/src/shapes.rs:24`).
- **Масштаб ноды в тело не входит** — запекается в форму. `derived_size`: box —
  `scale*0.5`, sphere — `max(scale)`, capsule/cylinder/cone — `0.4*x` радиус и
  `0.5*y` полувысота (`crates/graphon_physics/src/lib.rs:164`); `BodyParams.size`
  перекрывает это (`crates/graphon_physics/src/jolt_world.rs:122`).
- **Слои**: `collision_layer: u8` + кэш строки матрицы `layer_mask: u16`
  (`crates/graphon_jolt/src/world.rs:104`); матрица 16×16, дефолт `0xFFFF` —
  все со всеми (`crates/graphon_jolt/src/world/step.rs:21`).
- **Сенсоры**: manifold строится только для событий, ограничение пустое, тела
  пролетают (`crates/graphon_jolt/src/solver.rs:236`). Сенсор-сенсор молчит
  (`crates/graphon_jolt/src/world/query.rs:8`), лучи сенсоры игнорируют
  (`crates/graphon_jolt/src/world/step.rs:2091`), спящее тело сенсор не будит
  (`crates/graphon_jolt/src/world/step.rs:782`).
- **Хранение**: плотный `Vec<Body>` со слотами; `remove_body` помечает слот
  мёртвым (`alive = false`, `motion_type = Static`) и переиспользует его,
  обход всегда индексный (`crates/graphon_jolt/src/world.rs:1`).

## Broad phase

Динамическое AABB-дерево по мотивам Jolt Tree (`crates/graphon_jolt/src/broad.rs:1`).

- Лист ↔ тело 1:1; вставка спуском по минимальному приросту площади поверхности,
  между листом и родителем создаётся внутренний узел
  (`crates/graphon_jolt/src/broad.rs:82`).
- Бокс листа «жирный» на `FAT_MARGIN = 0.05` м: пока фактический AABB внутри,
  дерево не перестраивается (`crates/graphon_jolt/src/broad.rs:15`, `:211`).
- `refit` идёт от родителя нового внутреннего узла: если начать с самого узла,
  break-оптимизация не поднимается к предкам и их боксы протухают
  (`crates/graphon_jolt/src/broad.rs:155`).
- Пары собираются обходом дерева на каждый бокс, дедуплицируются по `(min, max)`
  и сортируются — порядок детерминирован (`crates/graphon_jolt/src/broad.rs:225`).
  AABB тела предиктивный (включает `v*dt`), пары фильтруются матрицей слоёв до
  narrow phase (`crates/graphon_jolt/src/body.rs:191`,
  `crates/graphon_jolt/src/world/step.rs:613`).

## Narrow phase

Конвенция одна на всё ядро: **normal — из A в B**, `point1` на A, `point2` на B,
`penetration > 0` — проникновение, `< 0` — спекулятивный зазор CCD
(`crates/graphon_jolt/src/narrow.rs:1`).

| Пара | Метод |
|---|---|
| sphere-sphere, sphere-capsule, capsule-capsule, capsule-box | прямые формулы; капсула-бокс при `|n·axis| < 0.34` даёт две точки (концы сегмента) вместо одной (`crates/graphon_jolt/src/narrow.rs:481`) |
| box-box | SAT по 15 осям + клиппинг граней, до 4 точек, `feature` — индекс вершины клипа, ребро-ребро — feature 4 (`crates/graphon_jolt/src/narrow.rs:646`) |
| выпуклые с hull | GJK ближайших точек + EPA для нормали/глубины (`crates/graphon_jolt/src/gjk.rs:105`, `:245`) |
| mesh | BVH mesh'а против примитива: closest-point «сегмент/точка-треугольник» (`crates/graphon_jolt/src/narrow.rs:909`) |
| cylinder/cone/hull-бокс | прокси: бокс — тримешем (12 граней), остальное — «круглой» формой (`crates/graphon_jolt/src/narrow.rs:218`) |

- manifold обрезается до `MAX_MANIFOLD_POINTS = 8`, остаются самые глубокие точки
  (`crates/graphon_jolt/src/narrow.rs:25-26`).
- Нулевые касания (`penetration <= 1e-4`) контактом не считаются — иначе
  соприкасающиеся якоря дают фантомное трение (`crates/graphon_jolt/src/narrow.rs:157`).
- Материалы пары: трение — среднее, упругость — максимум
  (`crates/graphon_jolt/src/narrow.rs:174`).
- GJK-пары имеют допуск касания `CONTACT_MARGIN = 0.005` м — тело висит в покое
  без проваливания (`crates/graphon_jolt/src/gjk.rs:240`); `Compound`
  раскрывается рекурсивно до глубины 4 (`crates/graphon_jolt/src/narrow.rs:180`).

## Солвер

Последовательные импульсы (Gauss-Seidel) по островам с warm starting:
`VELOCITY_ITERATIONS = 10`, `POSITION_ITERATIONS = 4`
(`crates/graphon_jolt/src/solver.rs:21`, `:23`; цикл —
`crates/graphon_jolt/src/world/step.rs:1176`).

- **Контакт**: нормальный канал с клампом `>= 0` и два касательных с
  `|λ_t| <= μ·λ_n`; Баумгарте по скоростям нет — глубину добирает позиционный
  проход (`crates/graphon_jolt/src/world/step.rs:1545`). Трение имеет
  инвертированный знак (`λ = +vt/k`) из-за противоположного паттерна приложения
  импульса (`:1576`).
- **Отдача**: цель скорости свежая каждый шаг от скорости сближения после
  гравитации; порог `RESTITUTION_THRESHOLD = 1.0` м/с; цель не кэшируется, иначе
  «вечный отскок» (`crates/graphon_jolt/src/solver.rs:27`, `:309`, `:180`).
- **Warm start**: ключ — пара тел, матчинг точек по `feature`, фолбэк — близость
  позиции и согласие нормали (`crates/graphon_jolt/src/solver.rs:283`).
- **Позиционный проход**: `SLOP = 0.005`, `POSITION_BETA = 0.8`, кламп глубины
  `POSITION_MAX_CORRECTION = 0.08` м и накопитель `pos_applied` — без него 4
  итерации применили бы stale-глубину четырежды
  (`crates/graphon_jolt/src/solver.rs:25`, `:29`, `:37`, `:359`).
- **Персистентность контакта**: пропавшие точки живут ещё
  `CONTACT_RETAIN_STEPS = 4` шага как retained-manifold с нулевой глубиной; warm
  start к ним не применяется и в кэш они не пишутся
  (`crates/graphon_jolt/src/world.rs:71`, `crates/graphon_jolt/src/world/step.rs:673`, `:1075`).

### Джойнты

Ядро (`crates/graphon_jolt/src/solver.rs:40`): `Fixed` (3 линейных + 3 угловых),
`Spherical` (3 линейных), `Revolute` (3 + 2 угловых), `Slider` (2 поперёк оси +
3 угловых, ход — неравенство по метрам), `Distance` (одно уравнение, `[min, max]`
или фиксированная `d0`), `SwingTwist` (3 линейных; swing/twist — отдельные
угловые блоки). Авторский `JointKind` (`crates/graphon_physics/src/lib.rs:85`)
маппится один в один (`crates/graphon_physics/src/jolt_world.rs:438`). Ноль угла —
относительная ориентация `q0` на момент создания, дистанция `d0` — тоже снимок
(`crates/graphon_jolt/src/world/step.rs:379`).

- **Мотор** (`JointMotor`, только `Revolute`): целевая скорость и/или угол с
  `position_gain`, кламп `±max_torque·dt` — бюджет шага; `motor_acc` обнуляется
  каждый шаг, иначе привод разгоняется
  (`crates/graphon_jolt/src/solver.rs:67`, `crates/graphon_jolt/src/world/step.rs:806`).
  Мотор приоритетнее twist-лимитов: общий `acc[5]`
  (`crates/graphon_jolt/src/solver.rs:120`).
- **Пружина** (`JointSpring`): мягкая угловая связка к `q0` с частотой и
  демпфированием; `spring_acc` тоже обнуляется каждый шаг
  (`crates/graphon_jolt/src/solver.rs:83`).
- **Угловые каналы** считают массу только по инерции (`dir·(I_a⁻¹+I_b⁻¹)·dir`), а
  warm start применяется по направлениям `joint_channels`, не как мировые XYZ —
  мировая интерпретация расходилась с каналами Slider/Distance и давала лавину
  накопителя (`crates/graphon_jolt/src/world/step.rs:1736`, `:1605`).
- **Distance** решается вдоль предиктивной нормали «из A в B» с клампом предиктива
  половиной дистанции — иначе на качании накачивалась энергия
  (`crates/graphon_jolt/src/world/step.rs:1695`). **Twist-мотор/пружина**
  прикладывают момент с компенсацией в якоре (`apply_angular_about`), чтобы не
  сдвигать якорную точку (`crates/graphon_jolt/src/world/query.rs:226`).

## Острова, сон, CCD, многопоточность

**Острова.** Union-find по контактам и джойнтам только между динамиками; корень —
меньший индекс, острова сортируются по первому члену
(`crates/graphon_jolt/src/island.rs:32`). Рёбрами служат и пары из истории
контактов (`CONTACT_HISTORY_WINDOW = 15` шагов) — иначе margin-разрыв рвал остров
на синглтоны в момент засыпания (`crates/graphon_jolt/src/world/step.rs:739`).
Ограничение решается, если **хотя бы одно** тело в острове: статика и kinematic в
острова не входят, но контакт динамики с полом обязан решаться
(`crates/graphon_jolt/src/world/step.rs:820`).

**Сон.** Пороги `SLEEP_LINEAR_VELOCITY = 0.03` м/с и
`SLEEP_ANGULAR_VELOCITY = 0.08` рад/с, засыпание целого острова после
`SLEEP_STEPS = 30` тихих шагов (~0.5 с при 60 Гц); скорости обнуляются, состав
запоминается (`crates/graphon_jolt/src/world.rs:58`, `crates/graphon_jolt/src/world/step.rs:884`).
Будят импульс/сила и контакт с бодрствующим динамиком или **реально движущимся**
kinematic; статика и стоящий kinematic не будят, иначе ящик на полу не уснул бы
никогда (`crates/graphon_jolt/src/world/step.rs:773`). Мотор/пружина держат остров
бодрствующим (`crates/graphon_jolt/src/world/step.rs:890`).

**Frozen-путь.** Если все динамики спят и сцена не менялась (`broadphase_dirty`),
broad/narrow/solver/поз-проход пропускаются целиком: остаются O(n) обнулений и
Stopped для висевших пар (`crates/graphon_jolt/src/world/step.rs:488`).

**CCD.** Включение — сдвиг самой быстрой точки оболочки больше
`CCD_MOTION_THRESHOLD = 0.25` м за шаг (≈15 м/с при 60 Гц), выход по гистерезису
ниже `CCD_EXIT_SPEED = 1.5` м/с (`crates/graphon_jolt/src/ccd.rs:24`). Механизмы —
спекулятивные контакты против выпуклых (манифолд с отрицательным проникновением,
сближение ровно на зазор за шаг) и субшаговый откат против мешей
(`MESH_CLAMP_STEP = 0.15` м, `:171`, `:228`). Скорость оболочки учитывает
вращение (`|v| + |ω|·r`, `:47`); для медленных тел с большой угловой скоростью
есть отдельный «ротационный» путь (`crates/graphon_jolt/src/world/query.rs:26`).

**Многопоточность.** `set_threads(>1)` создаёт `JobPool`; параллельно идут narrow
phase (от 32 пар) и солвер по островам. Результат бит-в-бит равен однопоточному:
острова независимы, чанки пишут в раздельные слоты, слияние последовательное
(`crates/graphon_jolt/src/lib.rs:11`, `crates/graphon_jolt/src/world/step.rs:1277`,
`crates/graphon_jolt/src/jobs.rs:1`). `0/1` — последовательный режим.

## Персонаж

Виртуальная капсула **без тела в мире** (по мотивам `CharacterVirtual`):
коллизии — запросами к дереву, движение — субшагами с разрешением проникновений
(`crates/graphon_jolt/src/character.rs:1`).

- API: `move_capsule` (контракт v1: `(delta, grounded)`) и `move_capsule_ex` с
  `CharacterSettings` и полным `CharacterMove`
  (`crates/graphon_jolt/src/character.rs:81`, `:107`). Настройки: `max_slope_angle`
  (дефолт 50°), `max_step_height` (0 — step-up выключен), `stick_to_floor` +
  `stick_distance` 0.3 м (`:21`, `:37`). `CharacterMove`: `delta`, `grounded`,
  `ground_normal` («из капсулы в тело», у пола `n.y ≈ −1`), `ground_body`,
  `stepped`, `hit_ceiling` (`:49`).
- **Режимы/механики**: субшаги `ceil(dist / (radius*0.5))` с клампом 1..16 и
  выталкиванием до 4 итераций; «статическое трение» опоры гасит гравитационную
  составляющую шага, прыжок (`step.y > 0`) — нет
  (`crates/graphon_jolt/src/character.rs:123`); step-up при прогрессе меньше 60%
  желаемого с проверкой приземления (`crates/graphon_jolt/src/character.rs:170`,
  `:349`); stick-to-floor 4 подшагами вниз
  (`crates/graphon_jolt/src/character.rs:200`); режим `floors_only`
  (`n.y <= −0.7`) для вертикальных проб (`crates/graphon_jolt/src/character.rs:303`).
- **Опорность** — только по walkable-нормалям (`n.y <= −cos(max_slope)`), детект
  с прижатием вниз на skin 0.02 м (`crates/graphon_jolt/src/character.rs:283`).
  **Приседание снаружи**: вызывающий меняет `half_height`, `can_resize_capsule`
  чисто проверяет выпрямление с сохранением ступней (`:241`), гравитацию в
  `desired` тоже кладёт вызывающий (`:75-76`).
- **Слои**: капсула видит строку матрицы своего тела (по `exclude`), без тела —
  все слои (`crates/graphon_jolt/src/character.rs:435`).

## Запросы

- `PhysicsSystem::cast_ray(origin, dir, max_toi, exclude, mask)` — ближайший хит,
  обход дерева, сенсоры игнорируются; `(BodyId, t, normal)`
  (`crates/graphon_jolt/src/world/step.rs:2067`). В адаптере — `cast_ray` (все слои)
  и `cast_ray_masked` (строка матрицы)
  (`crates/graphon_physics/src/jolt_world.rs:677`, `:683`).
- `move_capsule*` и `can_resize_capsule` запросные — состояние мира не меняют.
- Перенос носителем: `body_frame_delta`, `ground_delta`/`ground_motion_at` (каст
  вниз 0.35 м, только kinematic-опора)
  (`crates/graphon_jolt/src/world/step.rs:2109`, `crates/graphon_physics/src/jolt_world.rs:407`).

Публичного overlap-запроса нет: `BroadTree::aabb_traverse` используется внутренне
(капсула персонажа) (`crates/graphon_jolt/src/broad.rs:292`,
`crates/graphon_jolt/src/character.rs:414`).

## Фиксированный шаг

Ядро шаг не навязывает: `step(dt)` вызывает снаружи, `dt` клампится снизу `1e-6`
(`crates/graphon_jolt/src/world/step.rs:480`). Детерминизм даёт постоянный `dt` у
вызывающего, а не таймер ядра.

- Play: `PLAY_FIXED_DT = 1.0/60.0` (`crates/graphon_app/src/world.rs:26`),
  аккумулятор ограничен четырьмя шагами за кадр (защита от спирали смерти), цикл
  `while accum >= FIXED { step; bg_tick }` (`crates/graphon_app/src/world/play.rs:531`);
  пауза мира останавливает физику (`crates/graphon_app/src/world/play.rs:554`).
- Сцены и бенчи — тот же `DT = 1/60` (`crates/graphon_jolt/src/scenes.rs:18`);
  рендер интерполируется: `body_previous_transform` из
  `frame_delta`/`frame_rotation_delta` (`crates/graphon_physics/src/jolt_world.rs:662`),
  альфа `physics_accum / PLAY_FIXED_DT` (`crates/graphon_app/src/world/play.rs:3060-3064`),
  применение — в extract (`crates/graphon_app/src/world/extract.rs:216`).

## Интеграция с World

Физика существует **только в Play**: вне Play `play_physics = None`, редактор
статичен (`crates/graphon_app/src/world.rs:1371`). Компоненты — поля мира, не ECS:
`WorldObject.physics: Option<BodyParams>` (payload `physics:` ноды `.ges`,
`crates/graphon_app/src/world.rs:529`), `physics_gravity`/`physics_joints` из
настроек сцены (`crates/graphon_app/src/world.rs:1348`,
`crates/graphon_app/src/world/load.rs:348`), сам мир
`play_physics: Option<ReplayWorld>` (`crates/graphon_app/src/world.rs:1371`).

**Создание** — `start_play` (`crates/graphon_app/src/world/play.rs:1433`): `ReplayWorld`
с гравитацией сцены, `set_threads` из `GRAPHON_PHYS_THREADS` (0/1 — serial, иначе кламп
2..4) и матрица слоёв проекта (`:1446`, `:1451`, `:1454`, `:3560`); по видимым объектам
с `physics` слой становится `collision_layer`, `Mesh` — compound запечённых `.gem`
форм либо тримеш **грубейшего** LOD, `Hull` — вершины грубейшего LOD, остальное —
`add_body` (`:1456`, `:1466`, `:1499`, `:1513`, `:1526`); затем ragdoll-куклы и джойнты
сцены, битая сторона — warn (`:1530`, `:1569`). Мир ставится всегда, даже без тел
сущностей (`:1587`).

**Удаление/спавн**: `remove_gameplay_object` вызывает `phys.remove_body(id)` — ядро
закрывает пары Stopped и чистит джойнты/кэш/историю
(`crates/graphon_app/src/world/play.rs:2973`, `crates/graphon_jolt/src/world/step.rs:99`);
`spawn_gameplay_object(..., Option<BodyParams>)` добавляет тело сразу
(`crates/graphon_app/src/world/play.rs:811`).

**Порядок кадра** `play_physics_step`: шаг(и) физики → `bg_tick` (fixed-графы поверх
шага) → ragdoll-позы → `simulated_body_ids` + `body_transform` →
`take_collision_events` → мировые позы в локальные трансформы
(`crates/graphon_app/src/world/play.rs:531`, `:558`). Синхронизируются **только
Dynamic**: Static неподвижен, Kinematic ведут скрипты (`:561`).

**Чтение**: `body_transform` — мировая матрица с масштабом ноды
(`crates/graphon_physics/src/jolt_world.rs:651`), `body_ids`/`simulated_body_ids`
(`:695`, `:723`), `body_kind`/`body_position`/`body_velocities`/`is_sleeping`/`len`
(`:699`, `:671`, `:644`, `:732`, `:103`).

**События**: `step`/`remove_body` копят `CollisionEvent` с авторскими id,
`take_collision_events` забирает буфер, app превращает в `GameEvent::CollisionStart/Stop`
(`crates/graphon_physics/src/jolt_world.rs:337`, `:351`,
`crates/graphon_app/src/world/play.rs:595`). Импульс только у `Started` — сумма
`acc_n` за шаг (`crates/graphon_jolt/src/world/step.rs:948`).

**Kinematic-платформы**: `sync_kinematic_collider` → `set_kinematic_pose`; поза
применяется после снимка шага, телу выдаётся скорость `delta/dt`, иначе трение не
тащит стоящие тела (`crates/graphon_app/src/world/play.rs:2310`,
`crates/graphon_jolt/src/world/step.rs:532`). `teleport_body` — честный перенос со
сбросом скоростей (`crates/graphon_jolt/src/world/step.rs:247`).

**Персонаж**: `bg_move_character_ex` добавляет перенос носителя в тот же capsule-move
и обновляет kinematic-коллайдер; `bg_character_can_stand` — чистая проверка
(`crates/graphon_app/src/world/play.rs:2503`, `:2587`). Для footsteps скорость и
страйд считаются по `movement.delta - carrier_delta`, поэтому стоящий на
движущейся платформе персонаж не издаёт шаги, а walk/run не зависит от её скорости.

### Опора персонажа и звуковые поверхности

`CharacterMove.ground_body` — внутренний `BodyId`; `character_ground_entity`
возвращает `Some(author_id)` только при `grounded`, через `user_id` тела
(`crates/graphon_physics/src/jolt_world.rs:582-588`, паритет
`crates/graphon_physics/src/jolt_tests.rs:510`). Play обновляет карту
«персонаж → авторский id опоры» в `bg_ground_entity` после capsule-move;
карта чистится на старт/стоп Play, при удалении и телепорте сущности
(`crates/graphon_app/src/world/play.rs:2577-2585`, `:1613`, `:1825`,
`:2472`, `:2992`).

Шаги используют **только этот авторский id** и делают собственный целевой луч
по LOD0-рендер-мешу (BVH + bary), а не по физической геометрии. Причина:
коллайдер тела — одна форма или `Compound` из блока COLS, у его children нет
поля поверхности/материала (`crates/graphon_physics/src/jolt_world.rs:254-318`).
Поэтому физика принципиально не даёт «поверхность на форму» — per-shape
surface из COLS/Compound недоступен; выбор submesh/vertex paint идёт по
визуальному мешу. Без известной опоры используется слоистый `cast_ray`
физики только чтобы выбрать объект, после чего выполняется тот же целевой
запрос (или fallback объекта/проекта). Приземление тоже определяется по
переходу `grounded` в `CharacterMove` и времени в воздухе, отдельного
физического события «land» нет (`crates/graphon_app/src/world/footsteps.rs:489-531`).
Полная цепочка приоритетов — [docs/ASSETS.md](ASSETS.md), аудио-бюджеты —
[docs/AUDIO.md](AUDIO.md).

## Ragdoll

В ядре ragdoll нет (`crates/graphon_jolt/src/lib.rs:11`); кукла собирается в app из
тел и джойнтов (`crates/graphon_app/src/world/ragdoll.rs:1`).

- **Построение** (`build`): на каждую кость длиной ≥ `MIN_BONE_LEN = 0.02` м —
  капсульное тело, ось Y вдоль кости (`Quat::from_rotation_arc`), вид
  **Kinematic**, поза — бинд. Радиус `0.25·len` в клампе 0.015..0.06, масса =
  объём × 1000 в клампе 0.3..3 кг (`crates/graphon_app/src/world/ragdoll.rs:154`,
  `:31`, `:39`, `:206`).
- **Джойнты**: `SwingTwist` в позиции сустава к ближайшему предку с телом; лимиты
  по таблице категорий кости (pelvis/hip/spine/…, дефолт 45°/20°)
  (`crates/graphon_app/src/world/ragdoll.rs:53`, `:239`).
- **Активация** `set_ragdoll_active(id, true)`: pose-match из анимационной позы
  (`match_pose`), `set_body_kind(Dynamic, mass)` (ядро восстанавливает инерцию из
  формы) и перенос импульса по дельте костей (`transfer_impulse`)
  (`crates/graphon_app/src/world/play.rs:640`, `crates/graphon_app/src/world/ragdoll.rs:342`,
  `:289`, `:366`).
- **Синк** `sync_from_physics`: мир тела × перенос «тело → кость»; кости без тела
  компонуются поверх позы родителя (`crates/graphon_app/src/world/ragdoll.rs:402`).
  Бленд анимация→кукла `BLEND_IN_SEC = 0.25` с (`:46`).
- **Деактивация** возвращает Kinematic и снимает запись `ragdoll_poses`
  (`crates/graphon_app/src/world/ragdoll.rs:308`); виртуальные id тел — префикс
  «RGDL» (`:95`). Сейв хранит `active`/`blend`/костные позы, но не джойнты куклы —
  связи пересоздаются из сцены ([docs/SAVES.md](SAVES.md)).

## Реплей (`graphon_physics::replay`)

Назначение — воспроизвести «тело улетело у пользователя»: хранится поток
**мутирующих** вызовов адаптера, сверка — по `state_hash()` после каждого шага;
гарантия та же, что у ядра (та же платформа и компилятор,
`crates/graphon_physics/src/replay.rs:1`).

- `ReplayWorld` делегирует в `PhysicsWorldJolt` и пишет `Op`; чтение — через
  `Deref`; `DerefMut` **намеренно не дан**, чтобы мутация в обход лога не портила
  реплей (`crates/graphon_physics/src/replay.rs:129`).
- Записываются все мутации: `SetGravity`, `SetLayerMasks`, `AddBody*`,
  `RemoveBody`, `AddJoint`, моторы/пружины, `SetBodyKind`, `SetKinematicPose`,
  `TeleportBody`, `SetBodyVelocities`, силы/моменты/импульсы и `Step { dt, hash }`
  (`crates/graphon_physics/src/replay.rs:28`). **Не записываются** чистые запросы
  (`move_character`, касты) и `set_threads` — исполнение не влияет на результат
  бит-в-бит (`:163`); неудачные мутации в лог не попадают (`:231`).
- **Воспроизведение**: `replay(&ops)` строит свежий мир, повторяет опы, после
  каждого `Step` сравнивает `state_hash` и на первом расхождении возвращает
  `ReplayDivergence { op_index, step, expected, actual }`
  (`crates/graphon_physics/src/replay.rs:479`, `:493`).
- **Формат** `.grpl`: `magic "GRPL"` + `u32` версия (3) + `u64` число опов + поток
  опов, little-endian, f32 побитово, без зависимостей (`:607`, `:612`).
- **Живой путь**: Play всегда пишет оп-лог; на `stop_play` дамп в
  `artifacts/replay/last.grpl` (`crates/graphon_app/src/world/play.rs:1770`).
  Проигрывание — `cargo run -p graphon_physics --example replay -- <файл>`
  (exit 1 при расхождении, `crates/graphon_physics/examples/replay.rs:1`).

## Тесты, бенчи и профилирование

`#[test]`-ов: 111 в `graphon_jolt`, 36 в `graphon_physics` (по `grep -c`).
Профиль шага — `step_profile(dt) -> StepStats` (тайминги 11 фаз + счётчики,
`crates/graphon_jolt/src/world/step.rs:470`; горячий `step` их не читает,
`crates/graphon_jolt/src/stats.rs:1`). `state_hash()` — FNV-1a по живым телам
(`crates/graphon_jolt/src/world/step.rs:1141`). Детерминированные сцены без rand:
`box_stack`, `ragdoll_row`, `parkour_track` (`crates/graphon_jolt/src/scenes.rs:60`,
`:203`, `:308`); бенч — `cargo run -p graphon_jolt --example bench
[--json|--save-baseline|--check]`, базлайн с ключом `scene/threads/host`
(`crates/graphon_jolt/examples/bench.rs:1`).

| Что покрыто | Где |
|---|---|
| Падение/покой, стопки, скат по пандусу, `mass_override`, слои, сенсоры, события с импульсом, CCD (тонкая стена, меш), сон/пробуждение, стресс 200 тел, капсульная пирамида без тоннелирования, Slider/Distance/SwingTwist, моторы/пружины, лимиты revolute | `crates/graphon_jolt/src/world/tests.rs` (52), `crates/graphon_jolt/src/world/v2_bench_tests.rs` (6) |
| support/mass/рейкаст форм, GJK/EPA, narrow-пары, BVH mesh, AABB-дерево, персонаж, CCD, острова, `JobPool` | `crates/graphon_jolt/src/{shapes,narrow,gjk,mesh,broad,character,ccd,island,math,baseline}.rs` |
| Паритет с rapier-сценариями через адаптер: посадка, рейкаст, слои, kinematic-перенос, события, сон, силы, персонаж, формы, меш-mover, restitution, джойнты, детерминизм 2×300, ST vs MT `state_hash` | `crates/graphon_physics/src/jolt_tests.rs` (31) |
| Реплей: round-trip памяти/файла, бит-в-бит прогон, детект подпорченного опа, `Deref`, отсутствие no-op'ов; Play-слой app (падение/restore, масштаб ноды, перенос платформой, интерполяция, столкновения в графах) | `crates/graphon_physics/src/replay_tests.rs` (5), `crates/graphon_app/src/world/tests.rs` |

```bash
cargo test -p graphon_jolt --lib
cargo test -p graphon_physics --lib
cargo test -p graphon_jolt --lib capsule      # фильтр по подстроке
cargo test -p graphon_physics --lib replay
cargo run -p graphon_physics --example replay -- artifacts/replay/last.grpl
cargo run -p graphon_jolt --example bench
```

## Ограничения и открытые места

- **Не входит в ядро**: транспорт, soft body, ragdoll, double precision
  (`crates/graphon_jolt/src/lib.rs:11`). Ragdoll — app-композиция тел и джойнтов.
- **Hull без децимации** (support O(n); нужен кап/децимация LOD) и **дорогой
  движущийся trimesh** (warn при >50k вершин; статика предпочтительна)
  (`crates/graphon_physics/src/jolt_world.rs:226`, `:209`).
- **Прокси цилиндра/конуса** строится на каждый вызов narrow phase; в коде это
  помечено `shortcut` (`crates/graphon_jolt/src/narrow.rs:218`).
- **Детерминизм только в пределах платформы/компилятора** — свойство f32
  (`crates/graphon_jolt/src/lib.rs:14`, `crates/graphon_physics/src/replay.rs:7`).
- **Нет публичного overlap-запроса** — только `cast_ray`, персонаж и внутренний
  `aabb_traverse` (`crates/graphon_jolt/src/broad.rs:292`).
- **Нет сериализации мира**: сейв хранит позы/скорости тел, джойнты пересоздаются
  из сцены ([docs/SAVES.md](SAVES.md)).
- **Сон только на уровне острова**: публичного `sleep(id)`/`wake(id)` нет — есть
  `is_sleeping` и пробуждение импульсом/силой/контактом
  (`crates/graphon_jolt/src/world/step.rs:306`, `:354`).
- **`threads` в ядре не клампится** — app ограничивает 2..4
  (`crates/graphon_app/src/world/play.rs:3560`).
- Явных `TODO`/`FIXME` нет; в коде три пометки `shortcut:`
  (`crates/graphon_jolt/src/narrow.rs:222`,
  `crates/graphon_physics/src/jolt_world.rs:229`, `crates/graphon_jolt/src/world/tests.rs:1908`).

## Инварианты

1. **Обход тел индексный**, без `HashMap` в горячем цикле; слоты переиспользуются
   (`crates/graphon_jolt/src/lib.rs:15`, `crates/graphon_jolt/src/world.rs:1`).
2. **Ограничение решается, если хотя бы одно тело в острове**: статика и kinematic
   в острова не входят (`crates/graphon_jolt/src/world/step.rs:820`).
3. **Нормаль — из A в B** (сближение ⇔ `vn > 0`), а трение имеет обратный знак
   (`λ = +vt/k`) (`crates/graphon_jolt/src/narrow.rs:1`,
   `crates/graphon_jolt/src/world/step.rs:1562`, `:1576`).
4. **Позиционная коррекция клампится** накопителем `pos_applied` и 0.08 м/шаг;
   retained-манифолды не warm-start'ятся и не кэшируются
   (`crates/graphon_jolt/src/solver.rs:359`, `crates/graphon_jolt/src/world/step.rs:1075`).
5. **Угловые каналы джойнтов** считают массу только по инерции, warm start — по
   направлениям каналов; мотор и пружина не персистентны между шагами
   (`crates/graphon_jolt/src/world/step.rs:1605`, `:1736`, `:806`).
6. **`set_motion_type` восстанавливает массу/инерцию из формы** в Dynamic и
   обнуляет скорости при выходе (`crates/graphon_jolt/src/world/step.rs:167`).
7. **Kinematic-поза откладывается до шага** и даёт скорость `delta/dt`; честный
   перенос без скорости — только `teleport_body`
   (`crates/graphon_jolt/src/world/step.rs:154`, `:247`).
8. **Масштаб ноды не живёт в теле** и возвращается в `body_transform`; `mass` —
   добавка к массе формы (`crates/graphon_physics/src/jolt_world.rs:651`, `:161`).
9. **MT бит-в-бит равен ST**, `set_threads` не пишется в реплей; у `ReplayWorld`
    нет `DerefMut` (`crates/graphon_jolt/src/jobs.rs:1`,
    `crates/graphon_physics/src/replay.rs:163`, `:129`).
10. **Сенсоры не будят, не блокируют лучи и не решаются солвером**; сенсор-сенсор
    не даёт событий (`crates/graphon_jolt/src/world/step.rs:782`, `:2091`).
11. **Started несёт импульс решения**, Stopped — нулевой, пары считаются после
    солвера; синк в объекты — только для Dynamic
    (`crates/graphon_jolt/src/world/step.rs:948`, `crates/graphon_app/src/world/play.rs:561`).

## Смежные документы

Сейвы Play — [docs/SAVES.md](SAVES.md); потоки и `GRAPHON_PHYS_THREADS` —
[docs/THREADING.md](THREADING.md); этапы «Порт Jolt» (В2-12/13/15) —
[docs/EDITOR_ROADMAP.md](EDITOR_ROADMAP.md); персонаж из графов —
[docs/BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md).

### Телепорт актёра

`teleport-entity` переносит меш-ноду в мировую точку с пересчётом local
относительно родителя, синхронизацией тела и сбросом grounding, fixed
history и скоростей (по умолчанию). Активный ragdoll отклоняется.
Это точный перенос в авторскую точку, не поиск свободного пространства.
`set-enabled` также регистрирует/удаляет физическое тело обычного меша.

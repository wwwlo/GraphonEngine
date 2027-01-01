# Ассеты и форматы

Ассет-система GraphonEngine: дерево `assets/`, стабильный 64-битный `uid` у
каждого ассета, sidecar-файл `<файл>.meta` как источник истины идентичности и
отпечатка содержимого, runtime-формы в `.runtimes/**` и контентные форматы на
YAML (`serde_yaml_ng`) либо нативных бинарных контейнерах. Сборка игры
описана в [BUILD.md](BUILD.md); здесь — структура, идентичность, пути, обзор
форматов и рабочие правила.

Для диагностик без импорта используйте `AssetRegistry::scan_read_only`.
Он читает существующие корректные `.meta` и пропускает файлы без UID.
Обычный `scan` сохраняет прежнее поведение с обновлением отпечатков.

## 1. Корень и разрешение путей

Корень ассетов — строка `"assets"`, единая точка для реестра, базы и
Content Browser: `crates/graphon_app/src/asset_ids.rs:37`,
`crates/graphon_app/src/content_browser.rs:42`. Это путь **относительно
текущего каталога процесса (CWD)**, а не от расположения exe.

- **Редактор** работает с CWD = корень репозитория, значит `assets/` — это
  `<repo>/assets`.
- **Плеер** при старте переключает CWD на `<exe_dir>/data`
  (`crates/graphon_app/src/app.rs:170-180`), поэтому `assets` = `data/assets`,
  а `project.gproj`/`uids.map` читаются из `data/` без отдельного рефакторинга.

В плеере поверх базы может быть смонтирован loose-мод
(`<exe>/mods/<id>/assets`, порядок — `mods/load_order.yaml`). Таблица
`asset_mounts` проверяется в `resolve_asset_path` и UI-загрузчиках **до**
базового файла: мод с тем же rel-путём побеждает. Подробности и формат —
[MODS.md](MODS.md). В редакторе таблица не активна, пути остаются
относительными.

Путь ассета внутри данных — строка с прямыми слэшами относительно `assets/`
(«`meshes/crystal.gltf`», `crates/graphon_app/src/content_browser.rs:8-12`).
На диске к ней прибавляется корень.

| Место | База | Код |
|---|---|---|
| `GesRef.path` в `.ges`/`.gmat`/`.geb` | относительно `assets/` | `crates/graphon_app/src/scene/convert.rs:11-36` |
| `GesRef.uid` | приоритетнее пути: uid → путь из реестра, путь — фолбэк с WARN | `crates/graphon_app/src/scene/convert.rs:18-36` |
| Ключ текстуры/звука в библиотеке мира | `assets/<rel>` (префикс добавляется) | `crates/graphon_app/src/scene/convert.rs:96-105` |
| `project.gproj` `start_scene`/`scenes` | относительно `assets/`; форма `assets/...` тоже принимается | `crates/graphon_app/src/project.rs:348-359`, `crates/graphon_app/src/build/collect.rs:190-196` |
| Стартовая сцена по умолчанию | `assets/scenes/demo.ges` (с префиксом, от CWD) | `crates/graphon_app/src/scene/defs.rs:47` |
| `GRAPHON_SCENE` | подменяет путь сцены (смоки/тесты) | `crates/graphon_app/src/world.rs:2881-2886` |
| `GRAPHON_PROJECT` | подменяет путь `project.gproj` | `crates/graphon_app/src/world.rs:2872-2878` |

Для ссылок на файлы, открываемых «по пути» (`.gmat`, `.gui`-фрагменты),
используется `resolve_asset_path`: сначала победитель таблицы монтирования,
затем существующий путь от CWD, иначе корень ассетов
(`crates/graphon_app/src/gltf.rs:238-253`).
Поэтому в существующих `.gmat` встречаются обе формы —
`path: assets/textures/tree/Anomaly_bark.png` и
`path: textures/Sponza/texture_0_normal.png` (`assets/materials/tree/Anomaly_bark.gmat`,
`assets/materials/Default.gmat`).

Игровой UI и словари локализации читаются через `ui_assets_root()`
(`crates/graphon_app/src/world/ui.rs:337-348`): в рантайме это тот же
`"assets"`, в тестах — абсолютный `CARGO_MANIFEST_DIR/../../assets`, чтобы
чужие `set_current_dir` не ломали UI-загрузки. `assets/`-префикс при join
снимается (`crates/graphon_app/src/world/ui.rs:329-331`). Для UI-ассетов
используйте `ui_assets_root()`, а не голый CWD.

## 2. Структура `assets/`

Каталоги — по типу контента (снимок на момент написания; счётчики — файлы без
`.meta` и без `.runtimes`):

| Каталог | Содержимое | Файлов |
|---|---|---|
| `scenes/` | `.ges`-сцены, включая smoke-фикстуры (`anim_smoke`, `planar_smoke`, `target_smoke`, …) | 30 |
| `materials/` | `.gmat`, подпапки по источникам (`Sponza/`, `tree/`, `character/`, `terrains/`); извлечённые материалы `surface_N.gmat` | 149 |
| `meshes/` | источники `.glb`/`.gltf`/`.blend`, нативные `.gem`, скелеты `.gskel`/`.gesk`, клипы `.gean`, префабы `.gesp` | 1106 |
| `textures/` | `.png` и другие источники, HDRI (`HDRI/`, `.exr`), извлечённые текстуры | 120 |
| `shader_graphs/` | `.gsg`, `examples/`, `functions/*.gsf` | 48 |
| `behaviors/` | `.geb` визуальные скрипты | 16 |
| `curves/` | `.gecv` кривые/градиенты частиц | 8 |
| `fog/generated/` | Неизменяемые поля плотности `.gefog` с UID | Генерируются при Bake |
| `probes/` | `.gepv` объёмы световых проб, `.gecube` кубмапы отражений | 6 |
| `decals/` | `.gdm` материалы декалей | 2 |
| `terrains/` | `demo_hills/` (тайлы `.gem` + `.ges`), `src/` (исходная карта высот) | 18 |
| `ui/` | `.gui` документы; `ui/loc/` — словари локализации `*.yaml` (сейчас пусто) | 1 |
| `prefabs/` | `.gesp` шаблоны объектов | 1 |
| `fonts/` | `roboto-regular.ttf`, атлас `default.gtex` | 2 |
| `Grass/` | легаси-папка источника SpeedTree: `.xml`, `.gem`, `.gmat`, `.gsg`, текстуры | 8 |
| `test_opasity/` | тестовая сцена-набор с `tree.blend` и материалами (опечатка в имени — историческая) | 12 |
| `anims/` | пусто (клипы живут как `.gean` рядом с мешами) | 0 |

`.runtimes/` встречается внутри `meshes/`, `textures/`, `Grass/`,
`terrains/`, `test_opasity/` — см. §7. В `assets/` также лежат служебные
`*.meta` (≈1490) рядом с каждым ассетом.

Вне игрового дерева есть ещё два «зеркала» путей:

- `crates/graphon_app/assets/` — CWD-зеркало для тестов крейта (шрифты,
  фикстуры `.gecv`/`.gmat`/`.gltf`, `player_icon.ico`, который `include_bytes!`
  берёт от `CARGO_MANIFEST_DIR`, `crates/graphon_app/src/app.rs:180-188`).
  Это не контент игры и не часть `assets/` редактора.
- В корне репозитория лежат одиночные `ui/canvas.gui` и `Grass/*.gsg` —
  вне корня ассетов они не сканируются и в реестр не попадают.

Назначение корневых `ui/` и `Grass/` — легаси-артефакты до переноса контента
в `assets/`; ссылок в коде на них не найдено.

## 3. `.meta` и `uid`

Идентичность ассета — sidecar `<файл>.meta` (например,
`assets/scenes/demo.ges.meta`). Формат — YAML, читается/пишется
`serde_yaml_ng`; структура — `MetaFile` (`crates/graphon_app/src/asset_ids.rs:335-357`).
Все поля кроме `uid` — serde-default, поэтому старый `.meta` с одним `uid`
остаётся валидным и добирает поля при первом скане
(`crates/graphon_app/src/asset_ids.rs:1-20`).

```yaml
uid: 4731524517958483446      # обязательный; 0 = невалидная запись
kind: Mesh                    # MetaKind: диагностика/фильтры, резолв по uid
hash: 13415712519862144211    # FNV-1a содержимого
size: 167111
mtime: 1792594237             # секунды UNIX
settings:                     # ImportSettings: scale/flip_uv_v/smooth_normals
  smooth_normals: true
runtime:                      # отпечатки конверсий (только для source-ассетов)
  hash: 13415712519862144211
  settings: 4859776309509187851
  conv_gem: 10
  glb: 1134698411266486467
tex:                          # TextureSettings, если текстура импортировалась
  preset: albedo
material_mode: extract        # режим материалов glTF-импорта
```

- `uid` — splitmix64 от наносекунд/счётчика/pid (`crates/graphon_app/src/asset_ids.rs:504`),
  коллизии практически исключены; загрузчик сцены всё равно ребиндит дубли.
- Генерация/обновление: `refresh_meta` (`crates/graphon_app/src/asset_ids.rs:645`)
  заводит `uid` при отсутствии `.meta`, дописывает `hash/size/mtime/kind` при
  расхождении. Быстрый путь: если `mtime` и `size` совпали — файл не читается.
- `ensure_uid` (`crates/graphon_app/src/asset_ids.rs:1005`) сначала смотрит в
  `data/uids.map` плеера; если uid там есть — на диск ничего не пишется.
- Запись атомарная, tmp+rename (`crates/graphon_app/src/asset_ids.rs:192-210`).
  Чтение с ретраями, а при порче YAML uid вытаскивается из строки `uid:`
  (`salvaged_uid`, `crates/graphon_app/src/asset_ids.rs:552-573`), чтобы не
  сминтить новый идентификатор.
- Под `cargo test` запись в живые `.meta` репозитория глушится; минт
  отсутствующих мет не глушится (`crates/graphon_app/src/asset_ids.rs:156-190`).

Тип ассета по расширению — `meta_kind_of` (`crates/graphon_app/src/asset_ids.rs:108-146`),
параллельно Content Browser классифицирует файлы через
`classify` (`crates/graphon_app/src/content_browser.rs:412-446`):

| Расширения | `MetaKind` |
|---|---|
| `gltf` `glb` `blend` `gem` `xml` | Mesh |
| `gesk` `gskel` | Skeleton |
| `gean` | AnimationClip |
| `png` `exr` `hdr` `jpg` `jpeg` `tga` | Texture |
| `ges` / `gesp` | Scene / Prefab |
| `wav` `ogg` `mp3` `flac` | Sound |
| `gsg` / `gsf` | ShaderGraph / ShaderFunction |
| `gmat` / `gdm` | Material / DecalMaterial |
| `geb` / `gui` | BehaviorGraph / UiDocument |
| `wgsl` | ShaderCode |
| `gecv` / `geim` / `genav` / `gepv` / `gecube` / `genla` / `geam` / `geseq` | Curve / InputMap / NavMesh / LightProbeVolume / ReflectionProbeCubemap / NlaComposition / AnimMachine / Sequence |

Расширения, которых нет в списке (`.ttf`, `.gtex`, `.yaml`, `.bin`, `.ico`),
ассетами не считаются: `.meta` им не заводится, в браузере/реестре их нет.

Реестр `uid ↔ rel` — `AssetRegistry` (`crates/graphon_app/src/asset_ids.rs:1045`),
rebuildable-кэш: скан дерева, `.runtimes` пропускается. База свежести
`AssetDatabase` (`crates/graphon_app/src/asset_db.rs:32-50`) дополнительно
копит `stale` — ассеты, чей контент разошёлся с записанным хэшем.

### Persistent Asset Index и внешние изменения

Content Browser использует индекс `<project>/.graphon/asset_index.yaml`,
версия схемы проверяется при чтении. В `AssetDatabase` содержатся UID,
rel-путь, тип, хэш, размер, даты создания/обнаружения/импорта, статус
импорта и счётчики зависимостей. Браузер строит виртуальные папки и сложные метаданные запросы
из `AssetDatabase`. Обычная навигация и свободный поиск по имени сохраняют
асинхронный актуальный снимок файловой системы, включая пустые папки и
файлы, которые watcher ещё не успел проиндексировать. UI не выполняет
рекурсивный обход `assets/` в потоке раскладки.

Инкрементальные изменения пишутся в
`<project>/.graphon/asset_index.yaml.journal`: одна операция с
контрольной суммой вместо сериализации всей библиотеки при каждом событии.
При запуске журнал воспроизводится поверх основного снимка. Неполная
последняя запись после аварийного завершения отбрасывается, а резервный
`asset_index.yaml.bak.*` позволяет восстановить снимок при сбое его замены.
Полный `AssetDatabase::scan` пересоздаёт снимок и сворачивает журнал.
Для отдельных временных корней индекс размещается внутри этого корня,
чтобы разные тестовые проекты не разделяли одну базу.

Файловый watcher объединяет события `Changed` после debounce.
Удаление файла удаляет запись из базы и UID-реестра; при переименовании
новый путь обрабатывается первым, сохраняя пользовательские метаданные
при переносе `.meta` и прежнем UID. Внешние изменения `.meta` также
инвалидируют запись исходного ассета. Создание, удаление и переименование
папок создают `TreeChanged(rel)`: обновляется только затронутое
поддерево (`AssetDatabase::reconcile_subtree`), изменения UID-реестра
применяются из его отчёта. Пакетные изменения поддерева сериализуются в
контролируемые группы `IndexMutation::Batch` и восстанавливаются
через journal. Формат журнала v3 читает также прежние записи v2;
после превышения 16 МиБ журнал компактизируется в snapshot. Полный `scan` остаётся резервным путём при ошибке watcher
или невалидной версии индекса.

При запуске сохранённые отсутствующие пути не удаляются немедленно:
они нужны для переноса UID-тегов при переименовании папки вне редактора.
Фоновая сверка проходит дерево файловой системы и сравнивает размер,
время изменения source и `.meta` с сохранёнными записями. Изменения
подаются в основной цикл порциями не более 16 событий за кадр;
новые пути обрабатываются перед исчезнувшими. Ошибки чтения каталогов
не интерпретируются как массовое удаление. Эта сверка не гарантирует
выявление изменений с идентичными размером и временем модификации;
полная hash-верификация остаётся задачей отдельного асинхронного режима.
Синхронный реимпорт изменённых runtime-ассетов также требует дальнейшего
вынесения из UI-потока.

В плеере к базовой карте домешиваются `uids.map` модов
(`AssetRegistry::merge_uids`): новый uid override-файла добавляется, но
базовый `rel → uid` сохраняется; uid, занятый другим rel, не
перезаписывается. См. [MODS.md](MODS.md).

**Правила.** `.meta` коммитится в git вместе с ассетом (≈1490 файлов под
`assets/`, плюс тестовые фикстуры вне дерева). Не удаляйте и не
перегенерируйте `.meta` «для чистоты»: новый
`uid` разрывает ссылки сцен/`.gproj`/`.gmat`. Переименование и перемещение
файла ссылки не ломают — uid переживает, устаревший путь даёт лишь WARN и
фолбэк (`crates/graphon_app/src/asset_ids.rs:1-7`). Удаление ассета
выполняйте через Content Browser: он снимает `.meta`, `.paint` и
runtime-файлы по префиксу uid (`crates/graphon_app/src/content_browser/fs_ops.rs:196-235`).

### Показать в браузере

В инспекторе нажмите значок папки рядом с назначенным ассетом. В редакторах
Shader Graph, поведения и анимационной машины кнопка «Показать в браузере»
переходит к открытому файлу. Для нового графа сначала сохраните его.

В окне материала кнопка «Показать в браузере» выделяет сам `.gmat`,
а значок папки рядом с полем «Шейдер» — назначенный `.gsg` или `.wgsl`.
После перемещения шейдер находится по UID. У встроенного PBR нет файла
для показа. Переход не открывает Проводник и не меняет назначение материала.

Браузер открывает папку, очищает поиск, включает фильтр нужного типа,
прокручивает список до ассета и выделяет его. Для меша внутри файла
раскрывается нужная LOD-группа. Вернуться в предыдущую папку можно
кнопкой «Назад». Если файл отсутствует или скрыт от браузера, редактор
показывает сообщение и сохраняет текущее выделение.

Отрисовка видимых строк дерева и сетки, отложенные превью, порядок LOD и ограничения первого сканирования: [виртуализация Content Browser](ASSET_BROWSER_VIEWPORT.md).

### Drag-and-drop в Content Browser

- При перетаскивании у курсора показываются тип, имя, число файлов и будущее
  действие. Папки дерева/сетки, строки Hierarchy, поля Inspector и viewport
  подсвечивают совместимость; несовместимая цель показывает причину отказа.
- Drop на папку дерева или соседний тайл папки переносит всё файловое
  выделение; mesh-подобъекты одного файла дедуплицируются. Папки, встроенные
  примитивы и протухшие ключи в файловый перенос не входят. Move сохраняет
  `uid`, `.meta`, `.paint` и runtime-файлы.
- **Ctrl при отпускании** — копирование вместо перемещения. Имя коллизии
  решается как `имя_1.ext`; копия получает новый `uid`, сохраняет настройки
  импорта и не копирует runtime-кэши. Ссылки сцен продолжают указывать на
  оригинал.
- Hierarchy принимает Material/ShaderGraph/ShaderCode на объект,
  BehaviorGraph на объект/камеру/свет/группу, UiDocument на
  объект/группу/камеру, Texture/DecalMaterial на декаль. Назначения идут через
  обычные undo-команды; `selected_surface` применяется только к drop во
  viewport, а не к строке Hierarchy.
- Inspector принимает совместимые ассеты в существующие asset-пикеры,
  texture-поля и секции BehaviorGraph. `.gean` по-прежнему не назначается
  ссылкой: клип вливается в скин по имени скелета.
- Дерево и сетка автопрокручиваются у верхней/нижней границы. Итог операции,
  частичный успех и первая ошибка показываются тостами.

## 4. `project.gproj`

Файл проекта в корне репозитория, рядом с `assets/`
(`crates/graphon_app/src/project.rs:1-35`). Загрузка fail-safe: нет файла —
дефолт с info-логом, битый — дефолт + текст ошибки в отчёт загрузки
(`crates/graphon_app/src/project.rs:331-343`). Правки **write-through**, в
undo-историю сцены не входят; дефолтные поля не пишутся
(`crates/graphon_app/src/project.rs:324-326`, skip-атрибуты полей `:43-71`).

| Поле | Смысл |
|---|---|
| `name` | имя проекта |
| `start_scene` | `{uid, path}` стартовой сцены (`GesRef`, `crates/graphon_app/src/scene/defs.rs:2456-2460`) |
| `scenes` | сцены билда, порядок = порядок в билде |
| `layers` | 16 имён слоёв (`LAYER_COUNT`, `crates/graphon_app/src/project.rs:38`) |
| `collision` | симметричная матрица 16×16; чтение OR-нормализует пары |
| `tags` | словарь тегов для автодополнения (теги в `.ges` — свободные строки) |
| `build` | `output_dir`, `version`, `player` (`PlayerCfg`) |
| `audio` | `buses: [{name, gain, muted}]` — шины микшера |
| `surfaces` | каталог звуковых поверхностей: `[{name, walk, run, land}]`; наборы — клипы + шина + громкость/тон + разбросы + дистанции |
| `default_surface` | поверхность, если объект/submesh/материал/имя ассета не переопределили |
| `vertex_surfaces` | `[R,G,B,A]` → surface ID; пустой канал не участвует; дефолт — все пустые |
| `footsteps` | бюджеты: `max_query_distance` 40, `max_new_voices_per_frame` 8, `max_voices` 12; `0` снимает соответствующий лимит |
| `input_map` | rel-путь `.geim` от `assets/` (None — встроенный дефолт) |
| `cursor`, `cursor_hotspot` | кастомный курсор игры (rel-путь PNG/`.gtex`, точка клика) |

Текущий `project.gproj` использует `start_scene.path: scenes/main_menu.ges`
(без префикса `assets/`) — обе формы валидны. `player.cfg` (режим окна,
vsync, лимит FPS, автосейв) — не ассет, кладётся в билд из секции `build.player`
при не-дефолтных полях; см. [BUILD.md](BUILD.md).

### Запечённая плотность тумана (.gefog)

В `.ges` хранятся параметры Box/Baked Volume, правила, `baked_uid` и
`baked_fingerprint`; пиксели вынесены в `assets/fog/generated/*.gefog`
с обычным UID в `.meta`. Одна плотность на воксель, порядок X-fastest,
без mip-уровней. Формат little-endian v1, заголовок 60 байт:
`GFOG` (4 байта), версия и версия алгоритма (по u16), формат
(u32: 1=R8Unorm, 2=R16Float), размеры XYZ (3×u32), множитель (f32),
отпечаток входов (u64), длина payload (u64), FNV-1a 64 payload (u64),
FNV-1a 64 первых 52 байт заголовка (u64), затем payload.
R8 нормируется по максимуму (пустое поле — нули, scale=1);
R16 хранит half-float, scale=1 или масштабирование для значений >65504.
Заголовок, ожидаемый отпечаток, размер, длина и положительный конечный
scale проверяются до выделения payload; проверяются его хэш и конечность
неотрицательных half-float значений. Максимум оси 512, бюджет одного
поля 32 МиБ: например, 256³ R16 — 32 МиБ; 512³ R8 недопустимо.
Резидентная GPU-ёмкость: 4 уникальных поля / 64 МиБ. Превышение общего
бюджета диагностируется; допустимые файлы не удаляются, лишние поля
могут быть пропущены при выборе GPU-резидентных источников.

Запекание в фоне удерживает неизменяемый снимок статических LOD0-мешей:
на кадре проверяются изменения сцены и лёгкие маркеры, не треугольники.
Перед публикацией повторно сверяется полный отпечаток. Временный файл
записывается полностью, синхронизируется и атомарно публикуется без
перезаписи прежнего (однотомная файловая ссылка). UID/ссылка в сцене
меняются только после успешной публикации. Отмена, смена сцены, ошибка
или изменившиеся входы оставляют прежнее поле; Clear отвязывает ассет,
не удаляя файл, чтобы Undo и другие ссылки оставались валидными.
Старые версии могут накапливаться как неиспользуемые ассеты.
## 5. Форматы

Версии — константы в коде; читатели обычно терпимы к старым версиям,
канонический писатель не пишет дефолтные поля.

| Формат | Что это | Версия | Код / профильный док |
|---|---|---|---|
| `.ges` | сцена: ноды, настройки мира, камера, свет | `GES_VERSION = 1` | `crates/graphon_app/src/scene/defs.rs:53` |
| `.gesp` | префаб: тот же `GesDocument`, свёрнутый шаблон | `GES_VERSION = 1` | `crates/graphon_app/src/importer.rs:1-8`, `crates/graphon_app/src/scene/defs.rs:1429-1433` |
| `.gmat` | материал-ассет: шейдер + текстуры + PBR + параметры + pass-list | `GMAT_VERSION = 2` | `crates/graphon_app/src/graphon_material.rs` |
| `.gdm` | материал декали | `GDM_VERSION = 1` | `crates/graphon_app/src/graphon_material.rs:202` |
| `.geb` | визуальный скрипт (behavior-граф) | `BG_VERSION = 2` | `crates/graphon_behavior/src/model.rs:12`; [BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md) |
| `.gui` | документ игрового UI | `version: 1` (serde-дефолт) | `crates/graphon_ui/src/model.rs:33-53`; [ui.md](ui.md) |
| `.gsg` | шейдер-граф → WGSL | `SG_VERSION = 2` | `crates/graphon_render/src/shader_graph/model.rs:9`; [SHADER_GRAPH.md](SHADER_GRAPH.md) |
| `.gsf` | граф-функция (`kind: function`) | 2 (та же SG) | `crates/graphon_render/src/shader_graph/model.rs:516-519` |
| `.gesave` | сейв рантайма | `GESAVE_VERSION = 1` | `crates/graphon_app/src/world/save_data.rs:14`; [SAVES.md](SAVES.md) |
| `.geam` | анимационная машина: записи + переходы | `GEAM_VERSION = 1` | `crates/graphon_app/src/anim_machine.rs:16` |
| `.geseq` | таймлайн постановочной сцены: тейки (камеры/объекты/свет/пост/события) | `SEQ_VERSION = 3` | `crates/graphon_app/src/sequence.rs` |
| `.gecv` | кривая/градиент (tag `kind: curve`) | без поля версии | `crates/graphon_app/src/curve.rs:18` |
| `.geim` | карта ввода | `GEIM_VERSION = 1` | `crates/graphon_app/src/input_map.rs:20` |
| `.genav` | запечённый навмеш и off-mesh связи | `GENAV_VERSION = 4` | `crates/graphon_app/src/nav/asset.rs:20` |
| `.gefog` | 3D-поле плотности Baked Volume | 1 (алгоритм 1) | `crates/graphon_app/src/fog_asset/codec.rs` |
| `.gepv` | объём световых проб (SH L2) | `GEPV_VERSION = 2` | `crates/graphon_app/src/probes/asset.rs:23` |
| `.gecube` | кубмапа reflection-пробы | magic `GECUBE\0\1` | `crates/graphon_app/src/probes/cube.rs:13` |
| `.genla` | NLA-композиция | `GENLA_VERSION = 4` | `crates/graphon_render/src/nla.rs:21` |
| `.gem` | нативный меш (бинарный) | magic `GEM1`, v2 | `crates/graphon_render/src/gem.rs:13-20` |
| `.gesk` | скелет + клипы (бинарный) | magic `GESK`, v1 | `crates/graphon_render/src/gem.rs:71-94` |
| `.gskel` | скелет без клипов (формат `.gesk`, блок SKEL) | v1 | `crates/graphon_app/src/gem_convert.rs:500-524` |
| `.gean` | набор клипов, привязка к скелету по имени | magic `GEAN`, v1 | `crates/graphon_render/src/gem.rs:98-112` |
| `.gtex` | runtime-текстура (контейнер уровней) | v2 для BC3/BC4/BC5, v1 для остальных форматов | `crates/graphon_app/src/tex_codec.rs` |

`.gepv`/`.genav`/`.geim`/`.geam`/`.gecv`/`.geseq` — «файл = рантайм»: YAML читается
непосредственно, отдельной конверсии нет (`crates/graphon_app/src/probes/asset.rs:1-12`,
`crates/graphon_app/src/nav/asset.rs:1-12`, `crates/graphon_app/src/input_map.rs:1-9`).

### `.ges` подробнее

Корень документа — `GesDocument` с тремя секциями:
`scene: {version, name}`, `settings`, `nodes`
(`crates/graphon_app/src/scene/defs.rs:692-697`).

- `settings` (`crates/graphon_app/src/scene/defs.rs:745-849`): `camera`, `sun`,
  `ambient`, `audio`, `physics`, `fog`, `ssao`, `sao`, `occlusion`, `shadows`,
  `sky_mode`/`atmosphere`/`sky_env`/`sky_graph`, `navmesh`, `ui_doc`/`ui_lang`, `exposure`,
  `probe_volumes`, `reflection_probes`, `custom_params`, `post_graphs`/
  `post_params`, `compute_graphs`/`compute_params`.
- `settings.atmosphere.aurora` хранит `mode` (off, flat, volumetric), `color`,
  `height_m`, `speed_mps` и `intensity`. Для радуги `settings.atmosphere.moisture`
  задаёт плотность взвеси от 0 до 1. По умолчанию оба эффекта выключены,
  их поля опускаются. [Совместимость с облаками](SKY_RADIANCE.md#northern-lights-and-rainbow).
- `settings.navmesh` — необязательный rel-путь от `assets/` до запечённого
  `.genav`; читается миром при загрузке и сохраняется при `Ctrl+S`. Окно
  «Навмеш» создаёт файл и привязывает его к сцене; «Импорт…» проверяет и
  копирует внешний `.genav` в `assets/nav/`, а «Экспорт…» сохраняет копию
  текущей сетки без смены привязки. Там же авторские off-mesh связи (`links`)
  создаются из выделения и удаляются, а перезапекание сохраняет уже записанные
  связи. Пример с готовой сеткой — `assets/scenes/ai_demo.ges` →
  `assets/nav/ai_demo.genav`.
- `nodes` — дерево (`children`) с `id`, `name`, `kind`, `transform` и
  payload-секциями: `mesh`, `light`, `decal`, `audio`, `particles`, `camera`,
  `post_volume`, `fog_volume`, `reflection_probe`, `physics`, `nav_source`,
  `ragdoll`, `behavior_graph`, `canvas`, `instance`, `animation*`, `skeleton`,
  `tags`, `layer`, `script_params`, `enabled` (`crates/graphon_app/src/scene/defs.rs:1287-1374`).
  В `mesh` также живут `sound_surfaces` и `footsteps` (см. ниже).
- При загрузке сцены стартовые слои, NLA, машина и скелет связываются
  с объектом по ID. `animation.layers` хранит до четырёх слоёв.
  Сохраняется клип с наибольшим весом среди не затухающих, включая
  начало входного фейда с нулевым весом. Для пустого места между
  слоями используется `clip: ""`. Вместе с `speed`, `looping`, `fade`
  и `bone` сохраняются `weight` (по умолчанию 1), `additive` и
  `inertialize` (по умолчанию false). Значения по умолчанию опускаются.
- `animation.skeleton_lod` задаёт [упрощение ветвей скелета](SKELETON_EDITOR.md#lod-скелета)
  на объекте. Пример — `skeleton_lod: {Finger: Lod1, Hand: Lod2}`.
  Ключи совпадают с именами костей с учётом регистра. Отсутствующие кости
  и корни игнорируются при расчёте позы. Пустая карта опускается при записи.
- `kind` — `mesh | light | decal | audio | instance | particles | group |
  camera | post_volume | fog_volume | reflection_probe`
  (`crates/graphon_app/src/scene/defs.rs:1455-1487`).
- Ссылки на ассеты — `{uid, path}` (`GesRef`,
  `crates/graphon_app/src/scene/defs.rs:2456-2460`); uid выигрывает, путь —
  фолбэк.
- Версия: при несовпадении `scene.version` файл всё равно читается как
  текущий с предупреждением в сводку загрузки
  (`crates/graphon_app/src/scene/convert.rs:1069-1078`).
- Сохранение — канонический YAML `to_ges_string` (diff-friendly),
  `save_ges` создаёт родительский каталог
  (`crates/graphon_app/src/scene/convert.rs:497-546`).

Партикл-нода (`kind: particles`) дополнительно принимает:
- `blend: additive | alpha | distortion` — premultiplied огонь/дым либо hot-air;
- `flipbook_tiles: [columns, rows]` — atlas проигрывается один раз за lifetime
  частицы (дефолт `[1, 1]`);
- `texture`, `normal_texture`, `flow_texture`, `distortion_texture` — независимые
  `{uid, path}` ссылки. Цветная текстура грузится в sRGB-библиотеку, normal, RG flow
  map и distortion mask — в линейную `textures_data`; для маски используется preset
  `shading`. Flow map двигает UV по нормированному времени жизни двумя фазами с
  crossfade, не смешивая соседние кадры flipbook; `(R,G)=(0.5,0.5)` означает покой;
- `material` — опциональная `{uid, path}` ссылка на `.gmat` с `.gsg` класса
  `particle`; материал даёт граф и `params`, а его непустые `texture` и
  `texture_normal` заменяют соответствующие inline-слоты (пустые сохраняют
  текстуры ноды). Ссылка
  участвует в scene/prefab refs, patch/diff и загрузке runtime-зависимостей;
  texture-значения в `params` тоже входят в refs/build-замыкание, а texture-дефолты
  `.gsg` загружаются вместе с графом. Назначение — «Параметры → Рендер →
  Шейдер → Shader Graph» (список и DnD `.gmat`); отсутствующий или неподходящий
  граф оставляет встроенный particle-рендер и даёт диагностику в инспекторе;
- `normal_strength`, `flow_strength`, `distortion_strength`, `soft` — сила normal,
  UV-потока (дефолт 0 — выкл), экранного смещения и depth-fade. Старые файлы без
  полей читаются с прежними дефолтами;
- `depth_write`, `cast_shadows`, `motion_vectors` — opt-in cutout depth, CSM/point
  shadows и velocity самого билборда. Все три по умолчанию выключены и не пишутся
  в YAML, поэтому старые сцены сохраняют read-only depth, отсутствие теней и
  прежний TAA. `alpha_cutoff` (дефолт 0.5) задаёт срез только для depth/shadow;
  цветовой alpha/additive blend порог не использует. Distortion в depth/velocity
  не пишет;
- `alpha_hashed` — opt-in hashed alpha только для `blend: alpha`. Итоговая альфа
  после soft/SG coverage становится бинарным стохастическим покрытием через общий
  с mesh мировой hash и mip-floor; TAA сглаживает зерно. Режим автоматически
  включает `depth_write` и `motion_vectors`, игнорирует `alpha_cutoff`, пишет
  `MASK_BIT_ALPHA_HASH`; CSM/point shadows используют общий мировой hash и
  mip-floor, но soft-depth и SG coverage в тенях не применяются. Additive и
  Distortion флаг игнорируют. Это параметр партикл-ноды, а не generic-флаг
  `.gmat`; дефолт `false` в YAML не сериализуется.

Собранный пример — `assets/scenes/particle_vfx.ges`: Flame (`bonfire_flame_1`,
4×4, additive), Smoke (`smoke1` + `smoke1_nmap` + flow `pfx_distortion`, alpha),
HotAir (`hot_air_seq`, 4×4 + `pfx_distortion`, distortion). GPU A/B —
`cargo run -p graphon_app --bin vfx_smoke`, PNG сохраняются в
`artifacts/vfx_smoke_*.png`. Particle Graph проверяется тем же smoke с
`GRAPHON_PARTICLE_SG=1` (in-memory `.gsg/.gmat`, override `alpha`), результат —
`artifacts/vfx_smoke_particle_sg.png`. Режим `GRAPHON_PARTICLE_SG=2` дополнительно
проверяет graph flow/фазы, DepthFade, normal/custom lighting, explicit Distortion
и opt-in depth/motion/CSM shadows с A/B PNG; два добавленных теневых point light
проверяют point-shadow pipeline и sel offset второго источника. Артефакты — `artifacts/vfx_smoke_particle_sg_*.png`.
`GRAPHON_PARTICLE_HASHED=1` включает отдельный hashed-сценарий с TAA on/off,
velocity/depth/shadow A/B и новыми `artifacts/vfx_smoke_particle_hashed_*.png`;
в сочетании с `GRAPHON_PARTICLE_SG=1` тот же сценарий проверяет SG pipeline и
пишет `artifacts/vfx_smoke_particle_sg_hashed_*.png`.
Готовый textured alpha-материал —
`assets/materials/demo_particle_alpha.gmat`; его граф сохраняет общий
flipbook/flow/premultiplied-путь и подходит для A/B с built-in.

### `.gmat` подробнее

`GraphonMaterial` (`crates/graphon_app/src/graphon_material.rs:38-122`):
`version`, `name`, `surface` (ID звуковой поверхности шагов; пусто — без
классификации и в файл не пишется), `shader` (`.gsg`/`.wgsl`, None — дефолтная PBR),
`texture`, `texture_normal`, `texture_mr` (G=roughness, B=metalness),
`texture_emissive`, `texture_height`, `tess`, скаляры `albedo`, `roughness`,
`metalness`, `emissive`, `transmission`, `sss_gain`, `ior`, флаги
`checker`/`transparent`/`forward`/`alpha_hashed`, `alpha_cutoff`,
`fade_distance`, `params` (оверрайды параметров графа), `custom_params`,
`keywords`. Версия 2 добавляет многопроходность: `base_pass`, `targets`
(material-local render targets) и `passes` (упорядоченные MaterialPass-
проходы с `execution: geometry|fullscreen`, MRT/depth/stencil/reads); старые
v1-файлы читаются с дефолтами и
при загрузке/сохранении мигрируют на актуальный `version: 2`.
Подробности — `docs/MATERIAL_PASSES.md`.

Уровни применения: дефолты layout'а < значения материала < оверрайды объекта
(`crates/graphon_app/src/graphon_material.rs:24-25`). Загрузка идёт через
uid-реестр, чтобы переименование `.gsg` не ломало материал
(`crates/graphon_app/src/world/graphs.rs:523-573`). Правка `.gmat` обновляет
всех пользователей ассета.

### Звуковые поверхности и шаги (footsteps)

Данные шагов разделены: **каталог звуков** — в `project.gproj`, **выбор
поверхности на меш-ноде** — в `.ges`, **классификация материала** — в
`.gmat.surface`. Это авторские данные, не рантайм.

**`project.gproj` — каталог.** `surfaces: [{name, walk, run, land}]`
(`crates/graphon_app/src/project.rs:248-323`). `SurfaceSoundSet`:

| Поле | Дефолт | Смысл |
|---|---|---|
| `clips` | пусто | варианты; `SurfaceClip {source: GesRef, weight, gain, pitch, trim_start, trim_end}` (weight/gain/pitch — 1.0, trim — 0) |
| `bus` | пусто | шина микшера (пусто — прямо в мастер) |
| `gain`, `pitch` | 1.0 | множители набора |
| `gain_variation`, `pitch_variation` | 0.0 | доли ±1: 0.05 → 0.95..1.05 |
| `reference_distance` | 2.0 | `AL_REFERENCE_DISTANCE` |
| `max_distance` | 30.0 | `AL_MAX_DISTANCE` и отсев по дистанции; 0 — без отсева |

Дефолтные наборы/поля не пишутся; каталог round-trip'ает канонически
(`project_surfaces_round_trip_and_skip`). `default_surface` — резервная
поверхность, `vertex_surfaces` — палитра каналов R/G/B/A. Бюджеты
`footsteps`: `max_query_distance` 40, `max_new_voices_per_frame` 8,
`max_voices` 12; `0` снимает соответствующий предел.

**`.ges` — меш-нода.** `mesh.sound_surfaces` (`SurfaceBindings`):
`default`, `by_name` (имя поверхности меша → ID), `by_index` (индекс → ID),
`vertex_paint`. Пустые поля не пишутся. `mesh.footsteps` (`FootstepRig`) —
`None` выключает систему и не пишется; `footsteps: {}` включает риг с
дефолтами. Поля рига: `left_bone`, `right_bone` (пусто — точка шага падает
на позицию сущности), `min_step_speed` 0.15, `walk_max_speed` 2.5 (порог
снятия Run), `run_min_speed` 4.0 (порог входа в Run), `stride_length` 1.6,
`min_land_air_time` 0.12. Числовые
дефолты не пишутся (`crates/graphon_app/src/scene/defs.rs:1944-2070`,
`:2107-2114`). Старые `.ges` без полей читаются как пустые привязки и
`None`; оба поля входят в prefab-патчи и снимаются ими
(`ges_surface_sound_round_trip_and_legacy`, `prefab_surface_patches_round_trip`).

```yaml
# project.gproj
default_surface: concrete
vertex_surfaces: [soil, grass, rock, sand]
surfaces:
  - name: concrete
    walk:
      clips:
        - source: { path: sounds/step_a.wav }
          gain: 0.9
          trim_start: 0.02
      bus: SFX
      gain: 0.8
      gain_variation: 0.1
      pitch_variation: 0.05
```

```yaml
# .ges, секция mesh ноды
mesh:
  source: { path: meshes/hero.gltf }
  sound_surfaces:
    default: concrete
    by_name: { Floor: wood }
    by_index: { 1: metal }
    vertex_paint: true
  footsteps:
    left_bone: foot_l
    right_bone: foot_r
    run_min_speed: 5.5
```

**Приоритет выбора поверхности** (`resolve_surface`,
`crates/graphon_app/src/world/surface.rs:189-260`):

1. submesh: `by_name` по имени поверхности, затем `by_index`;
2. vertex paint (если включён и есть попадание с bary);
3. `sound_surfaces.default` объекта;
4. `surface` материала поверхности (`.gmat` слота), иначе материала объекта;
5. имя поверхности ассета, **только если оно есть в каталоге проекта**;
6. `project.default_surface`;
7. пусто — тишина.

Vertex paint: интерполируются **только веса** четырёх каналов RGBA, ID не
интерполируется. Белый `(1,1,1,1)` — sentinel «не окрашено» (проверяется по
исходным вершинам, а не приблизительной сумме bary); каналы с пустым именем в
палитре не участвуют; веса нормируются, доминирует первый максимум. Короткая
или длинная `vertex_surfaces` вручную читается fail-safe с дополнением/обрезкой
до четырёх каналов. Пресеты кисти включают режим Paint и одновременно меняют
данные поверхности и визуальные RGB/альфу материала — для cutout/прозрачных
материалов это требует отдельной осторожности.
Для paint действует гистерезис 0.1: если доминирующий канал не превышает
канал прошлой поверхности больше чем на 0.1, поверхность не переключается
(`crates/graphon_app/src/world/surface.rs:265-304`,
`crates/graphon_app/src/world/footsteps.rs:668-698`).

**Анимационные cues.** Маркеры активной записи `.geam` и события клипов
`.gean` (из `<stem>.anim.yaml`, блок EVNT) с именами `footstep.L`/
`footstep.R`; generic `footstep`/`step` у клип-событий берёт сторону из
`custom` (`L|left|R|right`), у `.geam`-маркеров стороны чередуются.
`.geam`-маркеры direct entry главнее событий клипа; blend-space даёт только
доминирующий sample. Без cue работает fixed stride по `stride_length`;
NLA-клипы без активного слоя controller тоже идут через stride. Детали и
ограничения — [docs/AUDIO.md](AUDIO.md).

**Загрузка, сборка и ссылки.** `World::reload_surface_audio` догружает звуки
каталога после назначения проекта/смены сцены (дедуп по `uid+path`, пропуск
`procedural:*`, ключ `assets/<rel>`, ошибки — warn;
`crates/graphon_app/src/world/load.rs:62-90`). Сборщик добавляет эти звуки
корневыми зависимостями: `RefsIndex::add_project_usage` помечает
`project.gproj` их пользователем, `collect` кладёт в очередь, `.meta` и
строки `uids.map` попадают в билд
(`crates/graphon_app/src/refs_index.rs:18`, `:280-317`,
`crates/graphon_app/src/build/collect.rs:106-126`). Сами `.wav/.ogg/...` —
runtime-файлы, отдельной конверсии нет. Каталог редактируется в «Проект» →
«Поверхности»: ID read-only и уникален при создании, удаление идёт через
подтверждение, picker клипа сохраняет `uid`, поэтому перенос/переименование WAV
не рвёт ссылку. Привязки/риг настраиваются в инспекторе объекта, `.gmat.surface`
— в материале, RGBA-пресеты — в кисти.

## 6. Внешние форматы и импорт

Источник истины — source-файл; при импорте рядом конвертируется runtime-форма.

| Источник | Результат | Код |
|---|---|---|
| `.gltf` / `.glb` | `.gem` (по мешу) + `.gesk` (скелет/клипы) в `.runtimes` | `crates/graphon_app/src/gem_convert.rs:1-17` |
| `.blend` | GLB через установленный Blender, затем `.gem`/`.gesk` | `crates/graphon_app/src/blend.rs` |
| `.xml` (SpeedTree) | первоклассный `.gem` + текстуры + `.gmat` | `crates/graphon_app/src/asset_ids.rs:117` |
| `.png` `.jpg` `.jpeg` `.tga` `.exr` `.hdr` | `.gtex` в `.runtimes` (пресет по постфиксу, мипы, POT, BC1/3/4/5/6H/7) | `crates/graphon_app/src/texture_import.rs:18-33` |
| `.wav` `.ogg` `.mp3` `.flac` | звук читается напрямую (symphonia) | `crates/graphon_app/src/asset_ids.rs:128-130` |
| `.wgsl` | «Импорт как граф» → соседний `.gsg` | `crates/graphon_app/src/importer.rs:1522-1540` |

В **Файл → Настройки → Основные → Blender 3D** укажите полный путь к
`blender.exe` или выберите файл через **Обзор…**. Путь действует со следующей
конвертации `.blend` и сохраняется при закрытии редактора. Готовый актуальный
GLB используется без повторной конвертации. Если файл по указанному пути
недоступен, исправьте путь или очистите поле для автопоиска. Существующий
файл из `GRAPHON_BLENDER_PATH` имеет приоритет над настройкой редактора.

При импорте glTF/GLB/Blend имя ноды или меша с регистронезависимым суффиксом
`_walk` (включая `Floor_walk_LOD0`) выставляет ноде `nav_source: true`. Такой
объект остаётся в иерархии и участвует в запекании навмеша по исходной LOD0,
но не рендерится, не попадает в GI и не создаёт физическое тело. Флаг хранится
в `.ges/.gesp` и переключается в инспекторе («Навмеш (_walk)»); для обычной
статики по-прежнему достаточно `Static` без sensor.

`.obj` и `.fbx` движок не читает. FBX конвертируется в GLB снаружи —
`scripts/survarium_fbx_to_glb.py` (Blender), затем импортируется штатно.

Sidecar-файлы рядом с источником:

- `<source>.paint` — покраска вершин (формат `graphon_render::paint`);
  отпечаток в `.meta` (`runtime.paint`), правка устаревает конверсию.
- `<stem>.anim.yaml` — события клипов, aim/look/IK-цепочки, root motion,
  sync-группы, кривые; вшивается в `.gesk` при конверсии и переживает
  реимпорт (`crates/graphon_app/src/gem_convert.rs:527-570`). Пример:
  `assets/meshes/Анимация.anim.yaml`.
- `.meta` живёт и у source, и у самостоятельных нативных ассетов (`.gem` в
  `terrains/`, `.gean` рядом с мешами).

### Редактирование мешей в Blender

1. В «Ассетах» нажмите ПКМ на файловом меше и выберите **Открыть в Blender**.
   Редактор запускает отдельный процесс с аддоном из своей сборки. Установка
   аддона для этого не нужна. Путь к Blender задаётся в настройках выше.
2. Отредактируйте меш. В Blender откройте боковую панель клавишей **N**,
   выберите **GraphonEngine → Экспорт в исходный файл**. Та же команда
   доступна в **File → Export → GraphonEngine**. Проверьте путь в панели.
3. Редактор подхватит изменение через файловый вотчер. При отключённом
   вотчере выберите **Реимпорт**. Ссылки на файл и его `.meta` сохраняются.

| Выбранный файл | Что возвращается в движок |
|---|---|
| `.gem` | Все уровни LOD0–LOD3, которые есть в файле. Для каждого редактируются геометрия, нормали, UV, цвета и поверхности. Веса костей и морфы хранятся на LOD0. Для скина нужны исходный `.gesk` и от одного до четырёх влияний на вершину. |
| `.glb`, `.gltf` | Открывается вся модель, выбранный меш становится активным. Поддерживаются файлы с одной сценой. Штатный экспортёр Blender записывает её целиком. Сохраните имена мешей и клипов. В `.gltf` данные встраиваются в JSON, старые внешние буферы остаются на диске. |
| `.blend` | Для соседних проектов с подходящим именем у `.gem` есть отдельный пункт **Открыть имя.blend**. Сохранение проекта через **Ctrl+S** пересобирает его меши, включая ранее отредактированные напрямую `.gem`. |

**Скелетные LOD из glTF.** Для персонажа можно хранить в одном GLB до пяти
мешей `Имя_SLOD0` … `Имя_SLOD4` с собственными весами вершин. В сцене или
префабе укажите один источник `путь.glb#Имя_SLOD0`. Загрузчик подбирает
последовательные уровни до первого пропуска или несовместимого меша.
Должны совпадать имена и порядок поверхностей, кости, их иерархия и обратные
матрицы привязки. Морфы и вложенные LOD в этой группе не поддерживаются.

При подготовке кадра движок выбирает геометрию по проекции радиуса
ограничивающей сферы LOD0. Пороги в долях половины высоты экрана с учётом
запаса 5% и общего LOD bias составляют 0,35, 0,15, 0,06 и 0,025.
Для возврата к более детальному уровню радиус должен превысить порог
ещё на 15%. Стандартный непрозрачный материал плавно меняет геометрию
за 0,18 с через взаимодополняющие пиксельные маски. Оба уровня используют
одну позу. Прозрачные и пользовательские шейдеры переключаются сразу.
Принудительный выбор уровня применяется сразу и сбрасывает историю.
В `.ges` можно задать `mesh.lod_override` от 0 до 4, удаление поля возвращает
автовыбор. Ссылка прямо на `_SLOD1` … `_SLOD4` загружает отдельный меш.
Пример — [сцена персонажа Hooded](../assets/scenes/hooded_character.ges).

**Уровни детализации GEM.** В Blender многоуровневый меш открывается
отдельными объектами `Имя_LOD0`, `Имя_LOD1` и далее. Сначала виден LOD0.
В **N → GraphonEngine → Уровни детализации** выберите уровень, чтобы
показать его и сделать активным, или нажмите **Показать все**. При
переключении в Edit Mode правки сохраняются в сцене Blender, а выбранный
уровень открывается в Edit Mode. Для файла без дополнительных уровней
панель показывает **Только LOD0**.

Все LOD одного импортированного `.gem` используют общий материал Blender
для поверхностей с одинаковым именем. У каждого уровня сохраняются свои
слоты и назначения граней. Для безымянных поверхностей аддон сопоставляет
слоты по номеру. Материалы других сцен остаются независимыми.

**Экспорт в исходный файл** записывает все уровни, включая скрытые, в тот же
`.gem`. Примените модификаторы геометрии. Сохраняйте по одному объекту на
каждый исходный уровень. Объекты можно переименовывать, их порядок задаёт
свойство `graphon_lod`. При пропуске, дубликате или лишнем меше экспорт
остановится до замены файла. Новые уровни автоматически не генерируются.
Тангенты пересчитываются для изменённой геометрии, границы и BVH — для LOD0.
Коллизии и привязка скелета копируются из оригинала. Клипы и скелет
в `.gesk` не редактируются. Изменения костей и исходной позы блокируют
обратный экспорт. При правке топологии проверьте коллизии и покраску из
`.paint`, привязанную к индексам вершин. Для glTF возможны изменения
материалов и анимаций при конвертации Blender.

Перед заменой `.gem`, `.glb` или `.gltf` аддон проверяет, что исходный файл
не изменился на диске. Рядом сохраняется предыдущая версия `<файл>.graphon.bak`.
Для восстановления закройте сеанс редактирования и скопируйте её на место
исходника. **Ctrl+S** при работе с импортированным мешем сохраняет проект
Blender. Привязка экспорта действует только в текущем сеансе.

Для самостоятельной установки выберите `scripts/graphon_blender.py` через
**Preferences → Add-ons → Install from Disk**, включите GraphonEngine,
укажите путь к собранному `graphon_app.exe` в настройках аддона. Команда
**File → Import → GraphonEngine** создаёт новую сцену для редактирования.
Проверка на копиях ассетов после debug-сборки из корня репозитория
выполняется командой
`blender -b --factory-startup --python-exit-code 1 --python scripts/graphon_blender_smoke.py`.

### Настройки импорта текстур

В браузере ассетов в «Параметрах» можно искать настройки сжатия, цветового
пространства, размеров, коррекции и мипов. Правки накапливаются в черновике:
**Применить и реимпорт** пересобирает GTEX и сохраняет UID, не регистрируя
текстуру в GPU-библиотеке, если раньше она не использовалась. Сводка показывает
размеры источника и записанного верхнего мипа, формат, число уровней и размер
их закодированных данных (не VRAM). Предпросмотр не создаёт .meta и не импортирует.
Нативные KTX2, скалярные PNG R8/R16 и GrassGA читаются без изменения раскладки.
Если loose-мод перекрывает выбранный путь, инспектор показывает базовый файл
и блокирует импорт: настройки монтируемой копии здесь не редактируются.

Старый режим Auto растягивает до ближайшей степени двойки. Новые режимы
дополняют справа и снизу до следующей степени двойки или квадрата. RGB-правки
работают для цветовых пресетов, в линейном пространстве при sRGB. Хромакей
сравнивает исходный RGB, до коррекций. Альфа хранится линейно. Режим
«Не хранить альфу» выставляет её в 1 до выбора кодека. Для HDR «Без сжатия»
выбирает RGBA16F; прежний принудительный RGBA8 остаётся отдельной опцией.

«Сдвиг мипов при импорте» отбрасывает верхние уровни только в GTEX (не задаёт
runtime LOD bias), требует генерации мипов и при слишком малой BC-базе выбирает
несжатый формат. Группы текстур, отложенное сжатие, композитинг и управление
стримингом/VRAM этим инспектором не поддерживаются.

### Форматы материал-текстур

Контейнер `.gtex` v1 сохраняет коды 0–5 прежних форматов. Для BC6H unsigned, BC6H signed и BC7 добавлены коды 6, 7 и 8 соответственно. Все три используют 16 байт на блок 4×4, включая последний неполный блок mip-уровня. Читатель проверяет размеры и длины уровней. Старые версии движка не читают новые коды.

- Обычное качество сохраняет прежний выбор кодека. Настройка `high` включает BC7 для цветных карт, shading и specular. Цветовое пространство определяется пресетом и ролью. Нормали сохраняют BC5, скалярные маски — BC4.
- Для BC4/BC5 качество `high` подбирает концы интервалов и индексы на каждом mip-уровне. Размер и GPU-формат те же, что у обычного качества: меняется цена импорта, а не количество GPU-данных.
- Старые **GTEX v1 BC3/BC4/BC5** используют несовместимое с GPU расположение индексов. Не меняйте номер вручную: нужны новые блоки из исходника. При загрузке редактор перекодирует устаревший кэш по тому же UID с сохранёнными настройками. При сборке пакета устаревший кэш явно запрошенной исходной текстуры также перекодируется; если старая версия пришла без оригинала, восстановите источник и пересоберите пакет. Игра не отправляет такие блоки на GPU. Остальные v1-форматы (включая несжатые RGBA8 и шрифты), а также нативный KTX2, не требуют перекодирования из-за этого изменения.
- Путь к каноническому файлу определяется UID исходной текстуры в её `.meta`, а не именем меша или ближайшим похожим PNG. Старые бесхозные копии не мигрируются и не удаляются, в том числе `crates/graphon_app/assets/textures/tree/.runtimes/9a/9a58844047250860.gtex` без парного исходника. Сборка не подхватит их при перечислении соседнего каталога меша; актуальные встроенные текстуры сохраняются.
- Для непрозрачного HDR в режиме `high` используется линейный BC6H. При наличии отрицательных значений выбирается signed. При значимой альфе или размере базы, не кратном четырём, сохраняется RGBA16F. Режимы `unchanged` и `none` сохраняют прежнее поведение.
- Версия правила BC6H/BC7 входит в отпечаток настроек только для затронутых профилей. Для нового плеера пересоберите соответствующие runtime-файлы. Плеер читает готовые уровни через `uids.map` без записи в каталог установки.
- Кодирование и чтение BC6H/BC7 выполняет `rustbcx` 0.4.0 в `graphon_app`. Подробнее о резидентности и резервных путях в [Native GPU Texture Sampling](NATIVE_GPU_TEXTURE_SAMPLING.md).

## 7. `.runtimes/` и сборка (обзор)

`.runtimes` — служебная папка рядом с источником, скрыта точкой и исключена
из сканов, реестра, браузера и вотчера
(`crates/graphon_app/src/asset_ids.rs:40-43`, `crates/graphon_app/src/asset_db.rs:62-66`).
Раскладка — по старшему байту uid, имя файла начинается с uid:

```
assets/meshes/.runtimes/3a/3afa7a9e1fe2228e.glb                     # blender → GLB
assets/meshes/.runtimes/3a/3afa7a9e1fe2228e_8a4f71b17a319aa1.gem    # uid_fnv1a(имя меша)
assets/meshes/.runtimes/3a/3afa7a9e1fe2228e_c3c2f4d364d74e0e.gesk   # uid_fnv1a(скелета)
assets/Grass/.runtimes/01/013872be34a63b8f.gtex                    # uid (текстура)
```

Имена строят `runtime_dir`/`runtime_gem_path`/`runtime_gesk_path`
(`crates/graphon_app/src/gem_convert.rs:26-49`) и `runtime_gtex_path`
(`crates/graphon_app/src/texture_import.rs:760-766`). Runtime-файлы
**коммитятся в git** (≈210 файлов в индексе), поэтому сборка играбельного
контента не требует Blender у каждого.

Сборка (подробности — [BUILD.md](BUILD.md)):

1. Сцены из `project.gproj` → `RefsIndex` → транзитивное замыкание
   (`crates/graphon_app/src/build/collect.rs:51`).
2. Источники в манифест **не** входят — вместо них runtime-формы: всё
   `.runtimes/**` меша, `.gtex` текстуры, HDRI как есть
   (`crates/graphon_app/src/build/collect.rs:1-8, 203-291`).
3. Сборщик читает `.meta` и пишет единый `data/uids.map`
   (YAML `entries: [{rel, uid}]`) (`crates/graphon_app/src/build/uids.rs:11-61`).
4. `data/assets/**` получает runtime-формы **без** `.meta`; старые
   `.meta`-хвосты вычищаются (`crates/graphon_app/src/build/package.rs:46-56, 134-150`).
5. Плеер строит `AssetRegistry` из `uids.map` и **ничего не пишет на диск**
   (read-only установка); при отсутствии карты — фолбэк на скан `.meta`
   (`crates/graphon_app/src/world.rs:2846-2866`).

В репозитории `uids.map` нет — это артефакт сборки. Не кладите его в `assets/`.

## 8. Hot reload

Вотчер `notify` рекурсивно следит за `assets/`, дебаунс 300 мс, пачка
выгребается раз в кадр главного цикла
(`crates/graphon_app/src/watcher.rs:1-24, 44-88`; вызов —
`crates/graphon_app/src/app.rs:917-970`). Шум фильтруется: `.runtimes`,
`.blend1` игнорируются, события `.meta` и `.paint` мапятся на source, папки и
переименования файлов дают два `Changed`, папки — адресные
`TreeChanged` с инкрементальной сверкой поддерева. Полный рескан
используется только при потерянном состоянии watcher или ошибке
восстановления.

Живой реимпорт — `World::reimport_asset` (`crates/graphon_app/src/world/assets.rs:291-385`):

| Формат | Поведение |
|---|---|
| меши, текстуры, звук | подмена контента на месте, MeshId/слот/ключ стабильны |
| `.gsg`, `.gsf` | перезагрузка графа; вариант перекомпилируется по `structure_key` |
| `.gmat` | перезагрузка материала, пользователи обновляются следующим кадром |
| `.gui` | пересборка рантайма, если документ активен/канвас/фрагмент (`crates/graphon_app/src/world/ui.rs:296-312`) |
| `.wgsl` | регенерация соседнего `.gsg` (`regen_wgsl_graph_if_exists`, `crates/graphon_app/src/importer.rs:1688`) или перезагрузка рукописного шейдера |
| `.gecv`, `.genla`, `.geam` | перезагрузка в библиотеку мира |
| `.geseq` | перезагрузка сцены/назначения (`settings.sequence`/`sequences`): активный файл — в рантайм панели, неактивный слой композиции — в свой слой |
| `.ges`, `.gesp`, `.geb`, `.geim` | только запись в базе; контент подхватывается при загрузке/перезапуске графа |

Гвард от лишней работы: если хэш контента совпал с `.meta`, дорогая
конверсия не запускается (`content_matches_meta`,
`crates/graphon_app/src/world/assets.rs:411-418`). Структурное событие
вызывает `rescan_assets` (`crates/graphon_app/src/world/assets.rs:266-274`).

## 9. Правила и ловушки

- **Не перегенерируйте `.meta`.** Удаление sidecar = новый uid = порванные
  ссылки в сценах, `.gproj`, `.gmat`. Битый/старый `.meta` чините
  точечно, uid сохраняйте.
- **Не удаляйте ассеты файловым менеджером** без нужды: останутся `.meta` и
  runtime-файлы. Штатный путь — Content Browser (чистит и то, и другое).
- **Не пересохраняйте YAML массово ради форматирования.** Канонические
  писатели (`to_ges_string`, `to_gmat_string`, `to_gproj_string`) дают
  байт-стабильные диффы; ручной проход ломает их и шумит git.
- **Не перенумеровывайте uid и не дублируйте ассеты «новой копией»** —
  копия получит новый uid и станет отдельным ассетом; для вариантов
  используйте материалы/оверрайды.
- **Пути** — прямые слэши, относительно `assets/`. Абсолютные пути в
  `.ges`/`.gmat` привязывают проект к машине.
- **`.runtimes` коммитятся**, но не редактируются руками: пересоздаются
  конверсией по `.meta`. В билд `.meta` не попадают (их заменяет `uids.map`).
- **Сборка read-only:** в плеере `ensure_uid` не пишет на диск; код,
  которому нужен uid, обязан работать через `uids.map` (`global_uid_of`,
  `crates/graphon_app/src/asset_ids.rs:1005-1030`).
- **Окончания строк.** `.gitattributes` пинит `eol=lf` для
  `.ges`, `.gesp`, `.geb`, `.gsg`, `.ron`, `.wgsl`, а `.gem`/`.gesk` —
  `-text` (бинарь). Остальные YAML-форматы (`.gmat`, `.gui`, `.gdm`,
  `.geam`, `.gecv`, `.geim`, …) не перечислены: при `core.autocrlf=true`
  рабочая копия может быть с CRLF, канонический писатель всегда пишет LF.
  Загрузчики CRLF терпят (YAML), но хэш `.meta` от CRLF изменится и вызовет
  ложный реимпорт — не коммитьте CRLF-варианты этих файлов.
- **`.gtex` — бинарь без атрибута `-text`.** Сейчас git распознаёт его как
  binary по NUL-байтам, но надёжнее не перекодировать файлы утилитами
  «нормализации текста».
- **Smoke-сцены** (`assets/scenes/*_smoke.ges`) — фикстуры smoke-bin'ов
  (например, `planar_smoke.ges` в `crates/graphon_app/src/bin/planar_perf_smoke.rs:141`).
  Не переименовывайте и не удаляйте: тесты/смоки ждут точные имена.
- **Локализация UI**: словари — `assets/ui/loc/<lang>.yaml`, flat map
  `ключ → строка`; отсутствующий файл — не ошибка, `@key` останутся ключами
  с WARN на резолве (`crates/graphon_app/src/world/ui.rs:356-371`). Сейчас
  каталог пуст.
- **Импорт зависит от внешних инструментов**: `.blend` требует Blender
  (иначе ошибка конверсии, сцена покажет предупреждение), FBX — внешний
  скрипт. Не обещайте «родной» импорт этих форматов.

## Компонент Interactable

Опциональное поле `mesh.interactable` в меш-ноде `.ges` / `.gesp`:

```yaml
interactable:
  distance: 2.5
  action: interact
  prompt: "Нажать кнопку"
  one_shot: true
```

Отсутствующее поле выключает компонент. `enabled` по умолчанию true,
`distance` 2.5 м (0 — недоступен, предел 100 м), `action` — действие
карты ввода `interact` (обычно E), `prompt` — строка для игрового UI,
`one_shot` — false. У объекта или его дочернего меша нужен физический
коллайдер; ближайший хит из камеры закрывает все объекты за ним.
Выключение компонента не скрывает объект. Поле переносится в префабы,
их патчи и сохранение сцены; редактирование через инспектор «Взаимодействие» или .ges/.gesp.

## Настройки погоды

Необязательная секция `settings.weather` в сцене содержит стартовый профиль и seed. При отсутствии секции авторское освещение сохраняется. [Weather](WEATHER.md)

## Интеграция Escape Room

Патч Prefab `gameplay.overrides` переносит изменённые свойства,
удалённые компоненты и удалённые поля. Остальные свойства наследуются
из обновлённого шаблона. Старый патч `gameplay` по-прежнему заменяет
карту целиком. Вложенное значение одного свойства заменяется целиком.

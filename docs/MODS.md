# Моды (loose, Bethesda/STALKER-style)

Статус: рантайм-плеер (`Mode::Player`). Редактор моды не монтирует,
Content Browser/Play и экспорт мода — следующий этап. Код:
`crates/graphon_app/src/mods.rs`, `crates/graphon_app/src/asset_mounts.rs`.

## Раскладка

```
<game>/
  player.exe
  mods/
    load_order.yaml
    my_mod/
      mod.yaml
      project.gproj          # опционально
      uids.map               # обязателен для runtime-only мода
      assets/...
```

- База — `<exe>/data/assets`; моды — `<exe>/mods/<id>/assets`. `data/`
  остаётся read-only, моды лежат рядом с exe.
- `GRAPHON_MODS=<каталог>` подменяет `mods/` (смоуки/тесты).

## Порядок загрузки

`mods/load_order.yaml`:

```yaml
version: 1
mods:
  - id: base_fix
    enabled: true
  - id: total_conversion
```

Порядок списка — приоритет: последний включённый мод побеждает при
совпадении rel-пути. `enabled: false` пропускает мод. Если файла нет, все
папки с `mod.yaml` включаются по алфавиту с предупреждением; папки, которых
нет в списке, не грузятся.

## `mod.yaml`

```yaml
id: my_mod                 # обязан совпадать с именем папки
name: "My Mod"
version: "1.0.0"
game_version: "0.1"        # информационно
startup_scene: scenes/start.ges   # необязательно
dependencies: [base_fix]
```

- `startup_scene` — rel от `assets/`; приоритетнее `start_scene` проекта.
  Берётся у последнего мода, где поле задано.
- `dependencies` — id других модов; отсутствующая/пропущенная зависимость
  выключает мод (каскадно).
- `project.gproj` в папке мода заменяет базовый проект целиком (для total
  conversion). Merge-патчей нет.

## Override и uid

- Переопределение — файл целиком по rel-пути (`scenes/foo.ges`,
  `textures/bar.png`, `ui/menu.gui`, `.runtimes/**`). Merge YAML-полей нет.
- `uids.map` мода — тот же формат, что `data/uids.map`:
  `entries: [{rel, uid}]`. Uid мода добавляются к базовому реестру.
- Если мод переопределяет базовый rel с **новым** uid, базовый uid в
  `by_path` сохраняется, а новый uid→rel добавляется: и старые ссылки по
  uid, и ссылки мода резолвятся в один rel, а mounts отдаёт файл мода.
- Uid, уже занятый другим rel, не перезаписывается — конфликт пишется в
  лог.
- Для override лучше копировать базовый `.meta`/uid, чтобы сейвы и ссылки
  оставались стабильными.

## Runtime-формы

Плеер не запускает Blender и не импортирует `.blend`/`.glb`/исходные PNG.
Мод должен содержать runtime-формы (`.gem`, `.gtex`, `.ges`, `.geb`,
`.gui`, `.gmat`, `.geam`, ...) и `uids.map`; `.runtimes/**` сохраняет
раскладку `<2hex uid>/<uid>.gem|.gtex`.

Если `uids.map` нет, для writable-мода допускается скан `.meta` (uid
минтятся/читаются на месте), но для runtime-only мода это не сработает —
будет предупреждение.

## Сейвы

`.gesave` хранит `mods: [{id, version}]` — диагностика, не блокировка.
При загрузке расхождение с активным набором пишется в лог; отсутствующие
ассеты дают обычный warning-фолбэк. Старые сейвы без поля читаются.

## Диагностика

`player.log` и консоль редактора:

- `моды: загружено [...]`, `пропущен ...`, `warning ...`;
- `моды: «rel» переопределяет modB из modA/base`;
- `uids: моды +N / override N / конфликтов N`.

Headless-смоук: `GRAPHON_MODS=<каталог> cargo run -p graphon_app --bin
player_smoke` (база — repo `assets/`, стартовая сцена мода выбирается как в
плеере).

## Ограничения

- Только данные; DLL/нативный код и плагины не загружаются.
- Архивов (zip/pak) нет — только loose-папки.
- Нет merge-патчей project.gproj/сцен; только замена файла.
- Редактор и экспорт мода — следующий этап.

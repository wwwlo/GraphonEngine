# Начало работы

Минимальный путь «собрал → сцена → объект → поведение → билд». Здесь —
только маршрут и проверенные команды; детали каждого шага в профильных
документах (карта в конце).

## 1. Сборка и запуск редактора

```bash
cargo run -p graphon_app
```

Debug-сборка достаточна для работы; release (~15–30 минут) нужен только для
замеров производительности. При старте лог печатает адаптер/бэкенд и порядок
стадий кадров, далее FPS раз в секунду. Быстрая проверка картинки без окна —
смоук-бины (`screenshot`, `player_smoke`), полный список —
[docs/ARCHITECTURE.md](ARCHITECTURE.md), «bin-таргеты».

## 2. Проект

`project.gproj` в корне (рядом с `assets/`) — стартовая сцена, список сцен
билда, 16 имён слоёв, матрица коллизий, теги, шины аудио, `.geim`-карта ввода,
курсор игры. Нет файла или битый — движок стартует с дефолтами и не падает
(`crates/graphon_app/src/project.rs:331`). Поля и правила —
[docs/ASSETS.md](ASSETS.md), §4.

## 3. Сцена

- Новая: лента «Файл» → «Новая сцена» (`EditorAction::NewScene`,
  `crates/graphon_app/src/editor_hotkeys.rs:177`). Открытая/последняя сцена
  восстанавливается при следующем запуске (`editor_settings.last_scene`).
- Сохранение: **Ctrl+S** — «Сохранить сцену» (в Play запись блокируется,
  `crates/graphon_app/src/ribbon.rs:349`); есть «Сохранить как…».
- Формат `.ges` — YAML: секции `scene`/`settings`/`nodes`, ссылки на ассеты
  `{uid, path}` (uid побеждает, путь — фолбэк). Поля —
  [docs/ASSETS.md](ASSETS.md), §5.
- Стартовой сценой игры становится `start_scene` из `project.gproj`.

## 4. Объекты и ассеты

- Примитивы и сущности — таб ленты **«Создать»**; иерархия (parent-child v2,
  любой тип родителя) — панель «Иерархия», drag&drop и «Прикрепить к
  выделенному».
- Ассеты — **Content Browser**: перетащить `.glb/.gltf/.blend` в сцену или
  вьюпорт. Импорт конвертирует источник в runtime-формы `.runtimes/**`
  (`.gem`/`.gesk`/`.gtex`); у каждого ассета — sidecar `.meta` с uid.
  Не удаляйте `.meta` и не пересоздавайте uid — рвутся ссылки. Подробно —
  [docs/ASSETS.md](ASSETS.md), §6–§9.
- Изменённые файлы в `assets/` подхватываются на лету (hot reload,
  дебаунс 300 мс) — [docs/ASSETS.md](ASSETS.md), §8.

## 5. Материалы и шейдер-графы

- «Создать материал» в Content Browser — одиночный `.gmat`
  (`crates/graphon_app/src/content_browser/asset_ops.rs:1178`); у материала —
  шейдер (дефолтный PBR или `.gsg`/`.wgsl`), текстуры, PBR-скаляры, флаги
  прозрачности.
- «Создать шейдер-граф»/«Создать шейдер-функцию» — пресеты Surface/Unlit/
  Custom Lighting (`crates/graphon_app/src/content_browser/asset_ops.rs:1362`).
  Модель графов, кодогенерация, compute — [docs/SHADER_GRAPH.md](SHADER_GRAPH.md);
  рукописные `.wgsl` — [docs/HANDWRITTEN_WGSL.md](HANDWRITTEN_WGSL.md).

## 6. Поведение (visual scripting)

`.geb`-графы вешаются на объекты и камеры (DnD из браузера на выделенное).
Исполняются через `BgHost`: on-update каждый кадр, on-fixed-update в такт
физики (1/60), события (`EV_UI_CHANGE`, коллизии и т.д.). Ноды — группы
«Действия»/«Данные», звук — категория «Звук», сцены меняются нодой
«Загрузить сцену». Синтаксис и ограничения —
[docs/BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md); примеры — `assets/behaviors/`.

## 7. Play и камеры

- **F5** — Play/Stop. Редактор снимает `WorldSnapshot`; Stop всегда
  откатывает мир к состоянию до F5. **F6** — пауза симуляции, **F10** — шаг.
  Потоки Play — [docs/ARCHITECTURE.md](ARCHITECTURE.md), «Play / Stop».
- Игровая камера — сущность `kind: camera`: fov/near/far, чекбокс «Активная
  в Play», флаг `fly` (WASD-полёт), вложенность в иерархию. Смотреть глазами
  камеры в редакторе — **Ctrl+E**. Модель и FPS-риг — [docs/CAMERAS.md](CAMERAS.md).
- Ввод игры — карта `.geim` + per-user оверрайды (окно «Ввод»); клавиши —
  по физическим кодам, раскладка не влияет. Хоткеи редактора ребиндятся в
  «Настройках» — [docs/HOTKEYS.md](HOTKEYS.md).

## 8. Игровой UI

Документы `.gui` — отдельный дизайнер (retained-ядро `graphon_ui`): виджеты,
data-binding к переменным графов, UI-анимации, локализация. В игре UI —
только Screen Space – Overlay поверх кадра, до egui-оверлея. Дизайнер,
формат, хоткеи слоя — [docs/ui.md](ui.md).

## 9. Физика, звук, сейвы

- **Физика** живёт только в Play: компонент `physics` у объекта (вид тела,
  масса, слои), джойнты, ragdoll, персонаж. Слои коллизий настраиваются в
  `project.gproj`. Ядро — порт Jolt, детерминированное, с реплеем
  `.grpl` — [docs/PHYSICS.md](PHYSICS.md).
- **Звук**: эмиттеры на объектах (OpenAL Soft + EFX: реверб/эхо, окклюзия),
  ноды «Звук» в графах (один раз/луп/стоп/громкость), шины микшера в
  `project.gproj` — [docs/AUDIO.md](AUDIO.md).
- **Сейвы**: ноды «Сохранить/Загрузить игру», слоты `.gesave`, меню LOAD
  из UI-списка — [docs/SAVES.md](SAVES.md).

## 10. Сборка игры

Лента «Файл» → «Сборка»: замыкание зависимостей → паковка → cargo-сборка
плеера. Результат — `build/`: `player.exe`, `OpenAL32.dll`, `data/`
(`project.gproj`, `uids.map` вместо `.meta`, runtime-формы, сейвы).
Дельта-патчи, `player.cfg`, «Загрузить сцену» в билде —
[docs/BUILD.md](BUILD.md).

## Карта документации

| Документ | О чём |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | окно, главный цикл, World, extract, рендер-поток |
| [RENDER_PIPELINE.md](RENDER_PIPELINE.md) | 16 стадий кадра, GBuffer, сортировки |
| [RENDER_GRAPH.md](RENDER_GRAPH.md) | DAG ресурсов и пассов |
| [SHADER_GRAPH.md](SHADER_GRAPH.md) | шейдер-графы `.gsg`, `.gsf`, compute |
| [HANDWRITTEN_WGSL.md](HANDWRITTEN_WGSL.md) | рукописные WGSL и биндинги |
| [ASSETS.md](ASSETS.md) | uid, `.meta`, пути, форматы, hot reload |
| [PHYSICS.md](PHYSICS.md) | graphon_jolt/graphon_physics, реплей |
| [AUDIO.md](AUDIO.md) | OpenAL, буферы, эффекты, ноды |
| [BEHAVIOR_GRAPHS.md](BEHAVIOR_GRAPHS.md) | `.geb`, BgHost, ноды |
| [ui.md](ui.md) | редактор и игровой UI |
| [SAVES.md](SAVES.md) | `.gesave` |
| [CAMERAS.md](CAMERAS.md) | камеры сцены и Play |
| [HOTKEYS.md](HOTKEYS.md) | хоткеи и ребинды |
| [THREADING.md](THREADING.md) | потоки, readback, async compute |
| [BUILD.md](BUILD.md) | сборка игры, патчи |
| [MODS.md](MODS.md) | loose-моды, порядок загрузки, overlay |
| [EDITOR_ROADMAP.md](EDITOR_ROADMAP.md) | этапы редактора |
| [GRASS_RENDERING.md](GRASS_RENDERING.md) | трава/расселение |

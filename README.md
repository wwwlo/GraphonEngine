<div align="center">
  <img src="website/assets/graphon-mark.svg" width="144" height="144" alt="Логотип GraphonEngine">

  <h1>GraphonEngine</h1>

  <p><strong>Создавайте свои миры на Rust.</strong></p>

  <p>
    Windows-first 3D-движок с редактором, Shader Graph, behavior-графами,<br>
    физикой, звуком и игровым UI — в одном живом workspace.
  </p>

  <p>
    <a href="docs/GETTING_STARTED.md"><strong>Быстрый старт</strong></a> ·
    <a href="docs/ARCHITECTURE.md"><strong>Архитектура</strong></a> ·
    <a href="docs/RENDER_PIPELINE.md"><strong>Рендер</strong></a> ·
    <a href="#документация"><strong>Документация</strong></a>
  </p>

  <p>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/Rust-2021-DEA584?style=flat-square&amp;logo=rust&amp;logoColor=white" alt="Rust 2021"></a>
    <a href="crates/graphon_gfx"><img src="https://img.shields.io/badge/wgpu-30-495057?style=flat-square" alt="wgpu 30"></a>
    <a href="docs/GETTING_STARTED.md"><img src="https://img.shields.io/badge/platform-Windows--first-0078D4?style=flat-square&amp;logo=windows&amp;logoColor=white" alt="Windows-first"></a>
    <a href="Cargo.toml"><img src="https://img.shields.io/badge/license-MIT-F99A28?style=flat-square" alt="Лицензия MIT"></a>
  </p>
</div>

---
## Созданный мощностями:
- GLM 5.3 Flash
- Kimi k3.1 pro
- Deepseek 4.1 Flash
- ChatGPT

## Возможности

- **Рендер:** wgpu 30 и WGSL, GBuffer, кластерный свет, CSM, TAA, SSR, SSRTGI,
  froxel-туман, отражения, FSR 1.0 и reference path tracer.
- **Редактор:** сцены и иерархия, Content Browser, hot reload, материалы,
  Shader Graph, игровой UI и Play Mode с возвратом исходного состояния.
- **Gameplay:** behavior-графы `.geb`, физика на базе Jolt, персонаж,
  последовательности `.geseq`, сейвы и runtime-моды.
- **Звук:** OpenAL Soft + EFX, эмиттеры, шины, реверберация, эхо и окклюзия.
- **Сборка игры:** автономный плеер, упаковка runtime-ассетов и дельта-патчи.

## Сборка и запуск

Нужны стабильный Rust и Windows. Для обычной работы достаточно debug-сборки:

```bash
git clone https://github.com/wwwlo/GraphonEngine.git
cd GraphonEngine
cargo run -p graphon_app
```

Управление: `Tab` — цикл debug view modes, `Esc` — выход.

При старте лог печатает адаптер/бэкенд и порядок стадий кадров (первые 10
кадров), затем — FPS раз в секунду.

## Документация

- Старт: [docs/GETTING_STARTED.md](docs/GETTING_STARTED.md)
- Архитектура приложения: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md),
  потоки — [docs/THREADING.md](docs/THREADING.md)
- Ассеты и форматы: [docs/ASSETS.md](docs/ASSETS.md)
- Физика: [docs/PHYSICS.md](docs/PHYSICS.md), аудио: [docs/AUDIO.md](docs/AUDIO.md)
- Поведение: [docs/BEHAVIOR_GRAPHS.md](docs/BEHAVIOR_GRAPHS.md), игровой и
  редакторский UI: [docs/ui.md](docs/ui.md)
- Рендер: [docs/RENDER_PIPELINE.md](docs/RENDER_PIPELINE.md),
  [docs/RENDER_GRAPH.md](docs/RENDER_GRAPH.md),
  [docs/SHADER_GRAPH.md](docs/SHADER_GRAPH.md),
  [docs/HANDWRITTEN_WGSL.md](docs/HANDWRITTEN_WGSL.md)
- Камеры: [docs/CAMERAS.md](docs/CAMERAS.md), хоткеи:
  [docs/HOTKEYS.md](docs/HOTKEYS.md)
- Сборка игры: [docs/BUILD.md](docs/BUILD.md), сейвы:
  [docs/SAVES.md](docs/SAVES.md), моды: [docs/MODS.md](docs/MODS.md)

## Структура

| Крейт | Роль |
|---|---|
| `graphon_gfx` | wgpu: device/surface/swapchain, хелперы render target'ов |
| `graphon_render` | каркас кадра: стадии, draw-листы, пассы, debug views |
| `graphon_app` | окно (winit), главный цикл, extract-снапшот мира |

## Статус

**Фаза 4 ЗАКРЫТА; конвейер развит дальше.** Актуальный порядок стадий и
позднейшие этапы зафиксированы в [docs/RENDER_PIPELINE.md](docs/RENDER_PIPELINE.md).

- **Material Mask R32U**: бит 0 ставят декали; потребитель — пульс аномалий
  в композите (приём Unigine: юзерские биты для пост-эффектов).
- **SSR** (фаза 3): мапч отражённого луча по глубине со сменой знака
  пересечения + бинарный рефайн, френель Шлика по f0/metal, гейт roughness
  < 0.35, затухание к краям; вывод в `reflect` перед туманом.
- **SSRTGI** (Tiny Glade «полный картофель»): 1 косинус-луч на 4×4 пикселей
  в ¼-разрешении, мапч по глубине; экранное попадание читает накопленный SSR,
  промах — прокси-BVH с NEE-подсветкой солнца/огней, полный промах — небо.
  Косинус-боссинг: irradiance × albedo; шум дожимается temporal-накоплением.
- **Апскейл**: при `GRAPHON_SCALE=0.25..0.999` — FSR 1.0 (EASU + RCAS);
  при нативе — билинейный passthrough и CAS; при scale > 1 — билинейный
  SSAA-даунсэмпл и RCAS. Catmull-Rom из фазы 4 заменён FSR в фазе 5.
- **Depth-aware GI фильтрация**: 3×3 cross-bilateral апсемпл ¼-буфера с
  весами глубины, нормали и SSAO; радиус зависит от roughness.
- **Рендер-поток** (фаза 4, приём Bevy «pipelined rendering»): симуляция и
  extract на главном потоке, GPU-цикл (acquire → encode → submit → present)
  в отдельном потоке; связь — канал owned-заданий. Surface обязан рождаться
  на главном потоке (winit 0.30 не отдаёт raw-хендлы из воркера).
- **Reference path tracer** (фаза 4, методология Tiny Glade): CPU-эталон
  фиксированной тест-сцены — `cargo run -p graphon_app --bin pathtrace` →
  `artifacts/reference.png` (640×360, 16 spp, многопоточно). Известный дефект:
  `Rng::next_f32` возвращает `[0, 0.5)` вместо `[0, 1)`; до исправления PNG
  нельзя считать корректным численным эталоном GI.
- **CAS/RCAS**: при нативе шарпит CAS после композита; при апскейле CAS
  выключен, а RCAS работает после EASU. `GRAPHON_CAS=0` отключает шарпенинг.
- **Кластеризация света** (фаза 3, приём Bevy): сетка 16×16×16 кластеров,
  CPU строит битовые маски (до 32 огней на кластер), лайт-пасс шейдит
  только огни своего кластера — кап в 8 источников снят (в сцене 10).
- TAA по velocity, froxel-туман, CSM, GTAO/SAO, ACES-fit и debug views
  (`Tab`, включая GI и path tracing).
- Кубмапа-небо срезана (процедурного неба достаточно до контент-пайплайна).

Проверки: точечные `cargo test`, разбор WGSL и профильные smoke/A/B-бины;
условия запуска и результаты сохраняются в `artifacts/`.
A/B-флаги скриншот-бина: `GRAPHON_{FOG,DECALS,TAA,SUN,SSR,CAS}=0`,
`GRAPHON_LIGHTS=N` (обрезка числа огней), `GRAPHON_SCALE=0.75` (апскейл),
`GRAPHON_DUMP_ATLAS`, `GRAPHON_SHADOW_DEBUG`.

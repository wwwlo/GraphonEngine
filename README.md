# GraphonEngine

Собственный 3D-движок на Rust + wgpu. Спецификация конвейера рендера —
[docs/RENDER_PIPELINE.md](docs/RENDER_PIPELINE.md) («лучшее» из Flax, Bevy,
Unigine и доклада Tiny Glade).

## Сборка и запуск

```bash
cargo run --release -p graphon_app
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

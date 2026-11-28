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
  [docs/SAVES.md](docs/SAVES.md)

## Структура

| Крейт | Роль |
|---|---|
| `graphon_gfx` | wgpu: device/surface/swapchain, хелперы render target'ов |
| `graphon_render` | каркас кадра: стадии, draw-листы, пассы, debug views |
| `graphon_app` | окно (winit), главный цикл, extract-снапшот мира |

## Статус

**Фазы 0–3 ЗАКРЫТЫ; фаза 4 начата.** Конвейер из **16 стадий**:
shadow_csm → depth_prepass → gbuffer (6 MRT: LightBuffer, GBuffer0..2,
velocity, **Material Mask R32U**) → decals (albedo + roughness + **мокрые
нормали** + биты маски) → ssao → deferred_light → sky → **ssr** →
volumetric_fog → forward_transparent → taa → post_composite → **cas_sharpen**
→ blit.

- **Material Mask R32U**: бит 0 ставят декали; потребитель — пульс аномалий
  в композите (приём Unigine: юзерские биты для пост-эффектов).
- **SSR** (фаза 3): мапч отражённого луча по глубине со сменой знака
  пересечения + бинарный рефайн, френель Шлика по f0/metal, гейт roughness
  < 0.35, затухание к краям; вывод в `reflect` перед туманом.
- **SSRTGI** (Tiny Glade «полный картофель»): 1 косинус-луч на 4×4 пикселей
  в ¼-разрешении, мапч по глубине, промах → процедурное небо; косинус-боссинг
  (irradiance × albedo); шум вращается по кадру — дожимает TAA. Debug view `gi`.
- **Апскейл**: `GRAPHON_SCALE=0.5..1.0` — внутренние таргеты масштабируются,
  blit растягивает **Catmull-Rom** (дефолт Flax; при нативе — билинейка).
- **Depth-aware GI фильтрация**: апсемпл ¼-буфера билатеральный по глубине —
  свет не перетекает через силуэты (Tiny Glade).
- **Рендер-поток** (фаза 4, приём Bevy «pipelined rendering»): симуляция и
  extract на главном потоке, GPU-цикл (acquire → encode → submit → present)
  в отдельном потоке; связь — канал owned-заданий. Surface обязан рождаться
  на главном потоке (winit 0.30 не отдаёт raw-хендлы из воркера).
- **Reference path tracer** (фаза 4, методология Tiny Glade): CPU-эталон
  тест-сцены для валидации GI — `cargo run -r -p graphon_app --bin
  pathtrace` → artifacts/reference.png (0.2 с, 16 spp, многопоточно).
- **CAS** (фаза 3): AMD CAS между композитом и выводом, strength 0.6,
  passthrough при 0 (GRAPHON_CAS=0).
- **Кластеризация света** (фаза 3, приём Bevy): сетка 16×16×16 кластеров,
  CPU строит битовые маски (до 32 огней на кластер), лайт-пасс шейдит
  только огни своего кластера — кап в 8 источников снят (в сцене 10).
- TAA по velocity (прыгающий куб), froxel-туман, CSM 4×PCF, SSAO,
  ACES-fit, 12 debug views (`Tab`, включая `gi`).
- Кубмапа-небо срезана (процедурного неба достаточно до контент-пайплайна).

Проверки: `cargo test` (17), `cargo clippy` — чисто; ~80 FPS в окне.
A/B-флаги скриншот-бина: `GRAPHON_{FOG,DECALS,TAA,SUN,SSR,CAS}=0`,
`GRAPHON_LIGHTS=N` (обрезка числа огней), `GRAPHON_SCALE=0.75` (апскейл),
`GRAPHON_DUMP_ATLAS`, `GRAPHON_SHADOW_DEBUG`.

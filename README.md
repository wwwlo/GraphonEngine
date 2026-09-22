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

## Структура

| Крейт | Роль |
|---|---|
| `graphon_gfx` | wgpu: device/surface/swapchain, хелперы render target'ов |
| `graphon_render` | каркас кадра: стадии, draw-листы, пассы, debug views |
| `graphon_app` | окно (winit), главный цикл, extract-снапшот мира |

## Статус

**Фаза 2 ЗАКРЫТА; фаза 3 начата (CAS + SSR).** Конвейер из **14 стадий**:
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
- **CAS** (фаза 3): AMD CAS между композитом и выводом, strength 0.6,
  passthrough при 0 (GRAPHON_CAS=0).
- **Кластеризация света** (фаза 3, приём Bevy): сетка 16×16×16 кластеров,
  CPU строит битовые маски (до 32 огней на кластер), лайт-пасс шейдит
  только огни своего кластера — кап в 8 источников снят (в сцене 10).
- TAA по velocity (прыгающий куб), froxel-туман, CSM 4×PCF, SSAO,
  ACES-fit, 11 debug views (`Tab`).
- Кубмапа-небо срезана (процедурного неба достаточно до контент-пайплайна).

Проверки: `cargo test` (17), `cargo clippy` — чисто; ~80 FPS в окне.
A/B-флаги скриншот-бина: `GRAPHON_{FOG,DECALS,TAA,SUN,SSR,CAS}=0`,
`GRAPHON_LIGHTS=N` (обрезка числа огней),
`GRAPHON_DUMP_ATLAS`, `GRAPHON_SHADOW_DEBUG`.

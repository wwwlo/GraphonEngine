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

**Фаза 2c (velocity + roughness-декали)**: конвейер из 13 стадий — GBuffer из
**5 MRT** (LightBuffer RGBA16F, GBuffer0..2 RGBA8, **velocity RG16F**),
deferred-декали (albedo + **roughness-override** в канал B GBuffer1), SSAO,
deferred-свет (GGX, направленный + 8 точечных), CSM 4 каскада с PCF,
процедурное небо, froxel-туман (compute + интеграция, атмосферная
перспектива), **TAA по velocity-буферу** (движущаяся геометрия репроецируется
через velocity, небо — через prev_view_proj; в сцене прыгающий куб),
композит (ACES-fit + виньетка), 10 debug views (`Tab`, включая `velocity`).

Примечание: для 5-MRT GBuffer запрашивается лимит
`max_color_attachment_bytes_per_sample = 64` (валидатор wgpu считает RGBA8
за 8 байт/сэмпл; дефолт 32 рассчитан на 4 MRT).

Проверки: `cargo test` (17 тестов), `cargo clippy` — чисто. Визуальная
проверка:
```bash
cargo run -p graphon_app --bin screenshot   # artifacts/phase1_*.png (10 видов)
GRAPHON_FOG=0 / GRAPHON_DECALS=0            # A/B тумана и декалей
GRAPHON_TAA=0 / GRAPHON_SUN=0               # A/B TAA и теней
GRAPHON_DUMP_ATLAS=1 / GRAPHON_SHADOW_DEBUG # диагностика теней
```

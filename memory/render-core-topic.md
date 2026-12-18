---
name: render-core-topic
description: Актуальные контракты render-targets, нормалей, HDR-вывода, FSR и открытые задачи рендер-ядра
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# Рендер-ядро

Сжато 2026-11-29; завершённые журналы этапов удалены, резервная копия — `memory-backup-2026-11-29-pre-compress.zip`.

## Действующие контракты
- Форматы задаются в `passes/gbuffer.rs` и `resources/render_targets.rs`: HDR light/post обычно `RGBA16F` либо `Rg11b10Ufloat`, depth `Depth32Float`, velocity `Rg16Float`, material mask `R32Uint`. Менять константу только с аудитом всех потребителей.
- Нормали: `NormalsMode::{Rg16Oct,Rgba8Oct,Rgb10a2Xyz}`, default `Rg16Oct` (`53e2bd4`). `Rg16Unorm` требует непереносимых дополнительных features; выбран `Rg16Float`. Дизер квантования сохранять. A/B: `GRAPHON_NORMALS_MODE`.
- GI/SAO/froxel привязаны к полному output size, а не internal render scale; bloom/flares — к internal. Историю GI копировать фактическими размерами `gi_tex`.
- 10-битный SDR output `Rgb10a2Unorm` и HDR light chain `Rg11b10Ufloat` реализованы (`b2e258a`). Это не HDR10/PQ. Для `Rgb10a2Unorm` ручной sRGB encode/decode; распаковка A2B10G10R10: R/G/B сдвиги 2/12/22. `Rg11b10Ufloat` требует device feature и не поддерживает storage: fog volumes, reflect fallback, sky/PT остаются `RGBA16F`.
- egui рисуется в отдельную `Bgra8UnormSrgb` overlay-текстуру до `Renderer::render`; overlay очищать каждый кадр, включая кадры без `UiFrame` (`ded914c`). `overlay_view` должен заранее синхронизировать размер.
- `PrimitiveState::default().cull_mode == None`; двусторонние SG-материалы опираются на это. Не включать back-culling неявно; проверка `sg_two_sided_smoke`.
- У `wgpu::TextureDescriptor` нет `mapped_at_creation`: upload через `queue.write_texture` в prepare.
- Z-prepass реализован отдельной работой, см. [[depth-prepass-plan]]; старая запись о заглушке недействительна.
- Три глубины (docs/RENDER_PIPELINE.md, стадии 8c/8d): частицы тестируют и пишут `rt.particle_depth_test`, cutout — в `rt.depth_transparent`, `composite_depth_late` обновляет `rt.depth_merged`. `rt.depth` — единственный вход AO/SSR/GI/glass probe. Перед color всегда `rt.depth → depth_fade` для любой видимой системы, включая distortion-only. Не копировать `rt.depth → depth_merged`: это стирает glass depth. Ранние SSR/GI не меняются задним числом, поздние DOF/debug читают merged.
- `default_stages()` — 67 стадий (2026-12-18); `docs/GETTING_STARTED.md` всё ещё пишет «16 стадий».
- Forward-прозрачность, occlusion culling и RT вынесены в [[forward-rendering-topic]], [[raytracing-topic]] и [[native-gpu-textures-topic]].
- Финальный scaling после фазы 5 (`935e0ce`): Catmull-Rom фазы 4 удалён; `render_scale < 1` использует FSR 1.0 EASU→RCAS, native — bilinear/passthrough, `> 1` — bilinear SSAA downsample→RCAS. Раздел фазы 4 в `RENDER_PIPELINE.md` исторический; README всё ещё ошибочно обещает Catmull-Rom и «фаза 4 начата».

## Открыто / требует сверки с текущим кодом
- Нет прямого автоматического теста качества FSR/EASU/RCAS при upscale `< 1`; WGSL parse не заменяет image-quality A/B.
- Oren–Nayar: менять согласованно `light.wgsl` и `pathtrace.wgsl`.
- GPU tessellation stage2+texture: осколки в `dbg_tess.ges` через screenshot-bin, smoke сцену не воспроизводит; после исправления проверить decal id 15/16 в `test_fx.ges`.
- LOD: проверить GPU indirect `cs_cull` для `l>0`; автогенерация LOD/meshoptimizer — отдельное решение.
- Проверить актуальность старых хвостов: post-volumes, vignette `test_fx.ges`, `procedural:soft`, warn для `smoothstep(edge0>=edge1)`, specular dither в roughness, WebGPU buffer limits.
- SSRTGI: ручная проверка сцены с SSR; отдельный runtime-intensity слот ранее предлагался в `frame.post.z`.
- Forward/SG: sampler limit 16 и ручная device-валидация вариантных forward pipelines.
- `light_complexity`: нормальный фикс jet-ramp/тон неба/spot gate был подготовлен 11-22; статус коммита сверять с git.
- `repo_demo_gsg_is_canonical_and_valid`: исторический пред-существующий сбой `planar_smoke.gsg` с `3404c60`; при повторении лечить канонизацией, пред-существование доказывать stash-тестом.

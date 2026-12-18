---
name: forward-rendering-topic
description: Forward P0, прозрачность (weighted OIT/sorted), три глубины, occlusion culling и канонический порядок стадий
metadata:
  node_type: memory
  type: project
---

# Forward-рендер, прозрачность и occlusion culling

Обновлено 2026-12-18 по `docs/FORWARD_RENDERING_PLAN.md`, `docs/FORWARD_RENDERING_AUDIT_20261213.md`, `docs/FORWARD_P0_VALIDATION.md`, `docs/OCCLUSION_CULLING.md`, `docs/RENDER_PIPELINE.md`.

## Прозрачность и глубина
- `TransparencyMode` = auto / weighted_oit / sorted; сохраняется в `render.transparency_mode`, переопределяется `GRAPHON_TRANSPARENCY_MODE`. Replace и refraction идут в глобальный sorted stream.
- Weighted OIT: RGBA16F `oit_accum`, `oit_reveal`, `oit_additive` поверх frozen `scene_color`; resolve и layer-weighted deformable motion — в `forward_transparency_resolve` до TAA.
- Три глубины: `rt.depth` (единственный вход AO/SSR/GI/glass probe), `rt.depth_transparent`, `rt.depth_merged`. `composite_depth` — min-resolve, `composite_depth_late` — после частиц.
- `forward_scene_color_pyramid` — immutable HDR snap после fog/distortion/post-fog; пропускается без стекла, ни один glass draw не пишет источник.

## Порядок стадий
- `default_stages()` — фиксированный список из 67 стадий (2026-12-18), включая `gpu_cull_late`, `depth_prepass_late`, `forward_opaque_base/resolve`, `forward_transparency_resolve`, `surface_flash`. `Topology` — только диагностика.
- `FrameSchedule::canonical` принимает лишь точный канонический список; `EncodePlan` принудительно пропускает transparent draw без HDR-пирамиды.

## Occlusion culling
- Независимая MAX Hi-Z из opaque depth; Two-Phase opt-in расширяет prepass на forward opaque; GPU LOD с hysteresis 1.15; history ABI 5×u32; контракт `graphon_occlusion_coverage`.

## Открыто
- Forward P0: production PASS не заявлен; нет GPU A/B многослойной рефракции, Vulkan/D3D12 validation и динамической камеры; 60 FPS не измерен.
- Occlusion: открытые сцены регрессируют против Off; нет production/resize/multi-adapter матрицы; GPU-прогон stages 11–14 (dynamic bounds, hashed, MaterialPass) не выполнен; debug-overlay отсутствует.
- `docs/GETTING_STARTED.md` всё ещё пишет «16 стадий кадра» — рассинхрон с `default_stages()`.

---
name: gi-pt-topic
description: GI/PT/APV — gates, temporal history, актуальный proxy fallback и late-resolve контракт
metadata:
  node_type: memory
  type: project
  originSessionId: sess_595ac3e1-0c32-4fd8-8077-2dc0350f92e2
---

# GI и Path Tracing

Сжато 2026-11-29; старые исследования и повторные диагнозы удалены. Аудит фазы 4 — 2026-12-03.

## Контракты
- APV этапы 1–4 реализованы; гибрид Directional SH L1 + APV реализован. Открыто: sky occlusion для day cycle, incremental rebake. Bake фиксирует мгновенный свет: анимированные огни требуют rebake. Вне volume probe contribution = 0 by design.
- `gi_enabled` = SSRTGI|DirectionalSh|ProbeVolume, `indirect_enabled` только Webray. `path_trace` активен для PT/indirect view/Webray; при выключенном Webray вклад нулевой, но depth/id history copies сохраняются для чистого включения.
- `indirect` в cull buffer означает indirect draws, не Webray GI.
- Ранний выход `fs_gi_trace` по disabled добавлен 11-19, запись была uncommitted; debug views 11–14 сохраняют march, остальные пишут 0. `gi_scene_key` включает enabled, поэтому выключенная history не протекает.
- Temporal stage нельзя просто skip, если downstream читает history: использовать identity/copy или weight. Toggle изменений должен `world.touch()`.
- k-OBB proxies реализованы `cd68fb5`; PT denoise off убирает 6 dispatches.
- Основной GI-апсемпл — `gi_apply.wgsl::gi_filter`: 3×3 cross-bilateral по depth+normal+SSAO, радиус зависит от roughness. SG surface-путь использует упрощённый depth-only фильтр, Webray `indirect_apply` — обычный bilinear. Для Directional SH есть GPU fixtures на cross-ID/depth/normal rejection и тонкий proxy-окклюдер; это не гарантия отсутствия screen-space light leaks.
- Текущий GI fallback: экранный hit читает scene LightBuffer; screen miss трассирует BVH аналитических ground/sphere/k-OBB proxies и шейдит hit через `proxy_direct_light` (NEE солнца/огней + ambient); полный miss получает процедурное небо. Старое проецирование proxy-hit обратно на экран удалено `474ab1f`, потому что читало радианс чужого пикселя. Формулировка `docs/RENDER_PIPELINE.md` фазы 4 про reprojection — историческая, не текущий контракт.
- CPU `--bin pathtrace` — генератор PNG для захардкоженной сцены 640×360, 16 spp, 4 bounce, а не loader `.ges` и не автоматический parity-harness.
- Late-resolve контракт: `custom_indirect` читает `gi_sh_filtered`, ранние варианты = 0 (docs/RENDER_GRAPH.md, этапы 8–9).
- Лучевая трассировка описана в [[raytracing-topic]].

## Открыто
- **Дефект CPU-эталона исправлен:** `pathtrace.rs::Rng` больше не делит диапазон `[0,1)` пополам. CPU/GPU parity всё ещё открыт; PNG не использовать как количественный эталон до parity-проверки.
- Падение после перевода APV bake в thread (11-05): нужны момент и хвост консоли. Гипотеза TDR; кандидат — chunk dispatch ~4k probes + poll. Временный обход: 64 rays/density 1/exclusion. Не объявлять причину без новых данных.
- Shadow acne fix `n·sign(n·l)·2·texel` в `march_cascade` был uncommitted — сверить git.
- Оптимизация/качество APV не начаты без отдельного выбора; probe pulse не считать живым освещением.

## Directional SH GI (2026-12-06)
- Этапы 1–10 реализованы. L1 world-space, подписанные RGBA16F planes [L00,Y,Z,X], E в физических единицах, /π один раз при diffuse BRDF. APV L2 смешивается по coverage/confidence, не суммируется. Legacy RGB E/π остаётся совместимым.
- Current/History/Filtered, geometry guide, temporal reprojection с motion/depth/normal/ID, cap 32 effective samples, spatial 3×3, full-res 2×2 edge-aware gather. Camera motion не сбрасывает SH; cut, mode/quality/scene/light/environment изменения сбрасывают. Debug 52–61. Shader Graph nodes работают в late deferred replace, без двойного GI.
- Режим `Directional SH L1` в editor prefs, default 1/4 + 1 ray, quality 1/8..Full и 1/2/4/8 rays, temporal/spatial/hybrid toggles. `GRAPHON_GI_MODE=directional_sh`.
- Этап 10: bounded BVH, OBB offset fix, lazy sky, exact temporal early-out, unrolled gather, RGB copy gate. GPU benchmark: `cargo run -p graphon_app --bin directional_gi_perf_smoke` (Cornell), или `-- assets/scenes/test_sponza.ges 1920 1080`. RTX 4070 Ti, 1/4/1 ray: GI timed sum Cornell 0.4907→0.4536 ms, Sponza 0.4830→0.4652 ms; полный FPS не подтверждён. Подробности и caveats в docs/RENDER_PIPELINE.md.
- Регрессии: `directional_sh_trace_smoke`, `directional_sh_smoke`, `directional_sh_targets_smoke`, `gi_accum_smoke`. Cornell day/night, synthetic brick normal map, decal, thin-wall proxy, camera/object motion, overlapping APV, SG/debug/quality. CPU PT parity всё ещё открыт.


## Software Triangle BLAS / TLAS (2026-12-06)
- Opt-in `GRAPHON_TRIANGLE_GI=1`; proxy remains default until representative performance is measured. Shared RGB/Directional SH offscreen trace uses actual triangle hits, shadow rays and material textures; misses go directly to sky. SSR/PT unchanged.
- Persistent geometry arena by mesh/LOD/generation; instance TLAS refit with cost-triggered rebuild, separate static/dynamic uploads. CPU cache and WGSL query API: `graphon_render/src/raytracing.rs`, `shaders/triangle_query.wgsl`.
- Direct GPU query fixture 10/10 PASS; full Directional SH smoke passes in triangle and legacy modes. Remaining limitations: arbitrary ray-hit Shader Graph compilation, deformed meshes, incremental per-mesh BLAS allocator/build, near-first/watertight, runtime SH L2 and representative perf. Contract: [docs/RAY_TRACING.md](../docs/RAY_TRACING.md).

### Triangle continuation (stages 1–8)
- Both BLAS/TLAS now traverse near-first, bounded by validated tree depth; dominant-axis sheared triangle intersection handles shared edges. Stale TRIS bounds rejected and rebuilt. GPU fixture 17/17 PASS.
- BLAS allocations survive unrelated mesh changes; same-index vertex updates refit bounds, topology/quality changes rebuild only affected BLAS. Freed slots reused; dirty GPU ranges uploaded unless buffer/prefix relocates. CPU renderer tests: 841 passed, 4 ignored.
- Restricted ray-hit Shader Graph lowering in `raytracing/material_graph.rs`: variant-specific bounded register programs for base color, roughness, metallic, emissive and alpha, UV/world/local/vertex inputs, scalar/vector parameters and standard texture nodes. Unsupported outputs fall back to PBR; arbitrary graphs, graph normal/custom-lighting, live deformation and runtime SH L2 remain open. Triangle mode remains opt-in.

- Section-aware TLAS bounds and BLAS primitive-ID range pruning: Sponza RTX 4070 Ti Vulkan 1080p divisor 4 trace 253.1119 -> 4.0173 ms (proxy 0.2121 ms); frame GPU 10.6627 ms vs proxy 7.8362 ms. Final triangle GPU smoke 17/17; renderer CPU 841 passed, 4 ignored. Remains opt-in.

### Ray-hit graphs, dynamic GPU BLAS, ray cones
- Ray-hit VM supports tangent-space normal, Custom Lighting and Custom Diffuse outputs, normal/tangent/view/time/sun inputs and additional vector math; bounded 32 instructions/output. Arbitrary function/raw WGSL/screen-space graphs and unsupported samplers still fall back per output.
- Posed BLAS allocations keyed by object identity; CPU applies morph deltas and maintains conservative TLAS bounds, GPU skins positions/normals/tangents. GPU Morton centroid sort + primitive-ID interval and AABB refit on rebuild, CPU retains topology/allocation. Pose-only uploads source vertices and refits without sorting. Static baked BLAS unchanged.
- World-space cone width/spread from camera footprint; affine UV gradients and grazing projection choose clamped mip for PBR/graph color/data/alpha textures. Shadow rays inherit hit cone. Arbitrary graph UV Jacobians, explicit graph mip modes, full GPU LBVH topology, raster morph parity, vertex displacement, SSR/PT and hardware remain open.
- Renderer CPU: 841 passed, 4 ignored. Triangle GPU smoke 21/21, full Directional SH smoke PASS on RTX 4070 Ti. See docs/RAY_TRACING.md. No new performance claims; backend still opt-in.


### Triangle stages 9-13 (partial continuation)
- Software triangle backend integrated into SSR fallback and Webray/PT, including secondary hit materials, visibility, face orientation for refraction and multi-bounce ray cones. CPU reference RNG half-range bug fixed; reference parity remains open.
- Opaque any-hit early-out, untextured LOD early-out, multi-workgroup GPU skinning. CPU morph preparation and CPU topology template retained. No new measured speedup yet.
- Hardware foundation: optional wgpu native BLAS/TLAS and inline ray query smoke; RTX 4070 Ti Vulkan 8/8 PASS. Production GI/SSR/PT still software; hardware material/alpha/deformation parity remains open.
- Editor persists Proxy / Software triangles backend, resets relevant accumulation keys on switch, and shows RT geometry via legacy gi_proxy debug key. Environment override 1/0 retained.
- Still open: APV bake reuse, raster morph parity, graph displacement/tessellation, complete GPU LBVH, live hardware selection, BVH overlays and detailed timing/counters.

### GPU deformation, radix topology and RT diagnostics
- GPU morph accumulation before skinning, sparse raster morph inputs and previous weights, LOD0 and conservative bounds. Position deltas only; arbitrary custom vertex shaders and tessellation still open.
- GPU Morton radix topology on dynamic BLAS rebuild and APV; host allocation and fallback templates, static runtime BLAS and TLAS still CPU.
- APV uses shared BLAS packing, GPU builder and watertight intersection, original primitive IDs, bounded point-light shadows; static bake material table and CPU probe relocation retained.
- GRAPHON_RTAO=1 opt-in software triangle AO with four rays and existing GTAO filters. Five RT debug modes (TLAS/BLAS heatmaps, triangle tests, TLAS/BLAS bounds), nine RT profiler CSV counters.
- Live hardware material-aware integration and vertex displacement/tessellation remain open. No new performance claims.
- Validation: 841 renderer tests passed, 4 ignored; profiler CSV test passed; GPU query 22/22, raster morph parity 1713 changed pixels and zero mismatch, RTAO PASS, 5/5 RT debug modes, APV volume smoke exit 0, full directional SH/SSR/PT smoke PASS. No separate full proxy smoke in this continuation.

### Morph normal and tangent extension
- glTF and optional NT01 MRPH suffix preserve sparse normal/tangent deltas; CPU reference, raster morph attribute helper, and GPU RT deformation consume the same channels before skinning. Legacy MRPH position-only files remain readable. GEM round-trip and RT query assertions added; not compiled or GPU-tested because the Windows device is offline. Custom vertex code, tessellation, live native hardware and timings remain open.

### RT preparation timestamps and tessellation transfer
- Separate delayed GPU timestamps (deformation, BLAS build/refit, TLAS build) share the frame query set and export CSV fields; CPU timing remains independent. Added region-key regression test. Not compiled/GPU-tested.
- Experimental GRAPHON_RT_TESS=1 transfers the actual raster tessellation output, including stage2, into BLAS before refit. Flat CPU placeholder supplies topology/primitive ranges, conservative amplitude supplies TLAS bounds, upload encoder runs pending tess jobs once. Existing raster restrictions and RT LOD0 rules remain. Shader Graph/raw vertex displacement and live native ray-query material integration remain open. No validation claims while the Windows device is offline.

### Live native ray-query integration
- Experimental GRAPHON_HARDWARE_RT=1 requests native ray-query device features; GI RGB/SH, SSR fallback, PT and RTAO get a shared native acceleration structure/map. Section BLAS uses posed arena positions; stable primitive map + shared software/native hit material evaluator and alpha candidate confirmation. Whole-scene fallback for unsupported plans. Native rebuild on scene-key change, no incremental native refit yet. Debug traversal remains software and APV bake uses the software builder.
- Added native shader parser/validator and native option in directional smoke. Not compiled or GPU-tested (device offline). Earlier standalone native 8/8 does not establish live parity. Arbitrary graph/raw vertex displacement and full GPU-only allocation/topology still open.

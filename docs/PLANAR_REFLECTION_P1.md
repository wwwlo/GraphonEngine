# Planar Reflection P1 — independent scene planes

## Authoring

- Create a Reflection Plane (`reflection_plane`) scene node. Its local +Y is the plane normal; the world transformation, including parent transforms, defines the capture equation. Enabled, resolution scale and shadows are independent for each plane.
- In a Surface/Glass material's inspector, choose the Reflection Plane for the selected `.gmat`. The binding is stored in the scene as `planar_material_bindings` (material UID → stable scene-node ID), not in the shared material asset. All users of that material in that scene share the selection. Additive/streamed scenes retain their own bindings. Select Global to use the original global capture. Missing or disabled explicit planes have zero PlanarReflection weight instead of accidentally sampling another plane.
- Existing scenes and material graphs require no migration. The existing Planar Reflection graph node resolves the selected capture. Inline materials without a saved material UID and raw Free graphs cannot select an explicit plane.

## Renderer

- Four slots total: legacy global plus up to three explicit planes, admitted deterministically by stable ID. A 256 MiB budget bounds their nominal color/depth/scene-copy/publication allocations; higher resolutions can reduce admission. Shared shadow atlas is outside this budget. With four 1280×720 captures (0.5 scale at 1440p), nominal texture storage is about 117.2 MiB plus the existing 16 MiB shadow atlas, not measured driver allocation.
- Independent mirror cameras, RGBA16F color/depth and mip chains, mirrored cluster data and optional mini-CSM. Ordered GPU copies protect per-plane uniforms while sharing scratch resources. A typed D2Array publication table includes per-plane dimensions, mips and validity. Legacy-only captures alias the existing texture. Production shaders clamp sampling to the selected plane's valid mip rectangle. Capture-safe resources forbid recursive planar sampling.
- Selector uses a spare Object-record component without changing stride. Instance caches and scatter preserve selection; slot reordering must invalidate routing. Explicit missing, invalid, duplicate, unavailable, or budget-rejected planes must yield weight zero. Disabled or reordered producer stages cannot expose stale capture data.

## Verified results

Tested on RTX 4070 Ti, Vulkan, NVIDIA 581.80. Renderer suite: 1295 passed, 0 failed, 179 ignored. Hardware: 10 Planar tests (P0 and P1), 1 Water test (50 checks), and 6 targeted regression tests (sky/probes, PBR/SSR and transparency). Two-plane HDR witnesses sampled independent red and green values of 0.7998047; swapping bindings changed both samples, missing/disabled plane yielded blue authored fallback without changing the other plane. Reordering, resizing, cap pressure, legacy coexistence, and Glass were exercised. Independent shadow flags yielded 2/2/4/0 passes for left/right/both/neither; NPOT sampling checked 72 readbacks. Scene roundtrip, hierarchy, prefab, duplicate/delete/undo, additive ownership, material extraction and inspector visibility tests passed.

For later GPU culling, capture scheduling and lazy residency improvements see [Planar Reflection P2](PLANAR_REFLECTION_P2.md).

## Remaining limits

This P1 does not implement unrestricted plane counts, receiver visibility scheduling, automatic update cadence, per-plane recursion, sky/fog capture, or full main-renderer OIT/SSS/SG Glass parity. Capture cost scales with active planes and their resolution; no frame-time improvement is asserted without a matched benchmark. The original P0 parity fixes remain in effect.

Full app suite: 2417 passed, 40 ignored, one known pre-existing failure (`shader_graph_panel::tests::texture_param_window_does_not_grow`, foliage window width 1046→1096; reproduced before the merge and this implementation). All 41 protected files matched their initial SHA-256 after the suite, including editor settings with 15 camera bookmarks and 35 pre-existing modified assets.

Native `.ges` acceptance: official Debug build succeeded; isolated two-plane scene rendered at 1280×720 on the native Rg11b10Ufloat HDR path. Both planes had separate `.gmat` bindings with the same graph. Center RGB8 samples were left [194,0,5], right [57,192,0]; deleting only the left plane with the stale explicit mapping gave [0,0,186] and unchanged [57,192,0]. Both native runs exited 0 without GPU validation errors. The screenshots were visually inspected. Artifacts: `C:/Users/Lis/GraphonEngine-QA-archive/2026-12-30/planar-p1/native/{both,missing-left}/final.png` and respective raw logs. Debug `target/debug/graphon_app.exe` SHA256 D74D60B6409262910BE99942094A399E137DC096771C719FEF813BDA8F95C728.

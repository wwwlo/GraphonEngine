# Planar Reflection P0 validation — 2026-12-30

## Scope

Single global reflection plane, existing Surface/Glass `PlanarReflection` node. No scene/material schema change and no authored Custom WGSL. The main viewport continues to use the adapter-selected HDR format. Reflection planes as scene entities, multiple independent captures, per-receiver selection, sky/fog in capture, full authored glass/OIT/SSS parity, receiver visibility scheduling and an independent GPU culler are outside P0.

## Defects and regression evidence

All tests below use the renderer's real submission path on RTX 4070 Ti / Vulkan / NVIDIA 581.80 unless noted. The RED build was based on pre-P0 `e7ee4891`; the GREEN build includes Worker-06 merge `5a83afda`.

| Defect | RED | GREEN |
|---|---|---|
| Ordinary unsliced Cull Off stock PBR absent | 0 marker pixels | 48 correct lower-half pixels; centroid 26 vs analytic 25.72 at 48×32 |
| Stock mirror Glass bound main VP/viewport | 48 wrong upper-half pixels, centroid 10 | 48 correct lower-half pixels, centroid 26; dedicated reflected front-face and oblique depth reconstruction |
| Point/Spot cluster lookup from main view | Zero lit pixels, red gain 0 | Both lamps for stock Back and authored SG Off/Back: red gain 0.550293, 30 lit pixels; SG emissive witness 0.125→0.675293; main HDR selected pixel unchanged when Planar toggled; removing lamp restores captured image byte-for-byte |
| Planar node inverted Y | Raw marker at (52,19), material sampled opposite row 44 | Raw and material green 0.799805 at expected UV, opposite location 0; perspective, shifted perspective, orthographic, scales 1 and 0.5 |
| Camera lens lost | CPU regression: mirror CSM projection not source lens | Original lens retained, oblique clips both sides, finite fallback with weight 0 for edge-on / camera-on-plane |
| Shadows render when disabled / out of order | Actual passes [2,2,0,0,2,2,2,2,2] | [2,0,0,0,2,0,0,2,0]; actual GPU uniform readback agrees; requested cascade counts 1/2/4 produce 1/2/2 |
| Native HDR target mismatch | Actual device picker chooses Rg11b10Ufloat; planar allocation conflicts with shared RGBA16F opaque PSOs | Separate fixed RGBA16F capture, copy, mip chain and mirror Glass; native main stays R11G11B10. Scale 0.5→1→0.5, PBR and Glass both validate; downsample mip1 within f16 tolerance of box average. |

## Tests

- `graphon_render` library: **1291 passed, 0 failed, 175 ignored**.
- `planar --ignored --nocapture --test-threads=1`: **6 passed**, including isolated native HDR subprocess.
- `water_p0_gpu`: 50 numeric checks; existing 42 controls, 8 mirror oblique reconstruction and foreground protection controls.
- Shader Graph import/export golden tests: 4/4. Generated glass source golden changes match the mirror override helper; default specialization remains false.
- Separate final-build GPU regressions (6/6): selected sky/probe/solar disk, rolling probes, moon/IBL, metallic/roughness/SSR, 2 transparency GPU tests, all passed. Native HDR test uses real editor format selector and validates full capture passes.

## Cost and known limitations

The fixed mirror cluster table is approximately 272 KiB. RGBA16F capture + copy require more nominal VRAM than a packed R11G11B10 allocation; the former R11G11B10 path was incompatible with its capture PSOs. Main HDR allocation is unchanged. No measured frame-time/p95/p99 claim. The actual capture is still global; manual disabling/reordering capture/mip stages separately is not a supported producer-validity policy yet. Capture is still pre-fog without explicit sky background; authored Glass inside a capture uses the stock approximation.

## Native scene acceptance

`test_terrain.ges` camera 2, 1280×720, fixed time, isolated copy, Planar + mini-CSM enabled: both standard RGBA16F and editor-native R11G11B10 paths exit 0 without GPU validation errors. The planar debug image is pixel-identical between main-HDR formats (921,600 pixels). Additional native run at plane offset Y=1 succeeds (actual Water object position); this uses an explicit screenshot-only override. Dark background remains a known capture limitation, not a fully solved sky/refraction parity claim. Official Debug `target/debug/graphon_app.exe` rebuilt. All 41 protected/dirtied asset and settings hashes match pre-resume. Source changes are uncommitted.

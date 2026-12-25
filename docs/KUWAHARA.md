# Kuwahara

**Editor → Пост-обработка → Эффекты камеры и цвет → Kuwahara → Живописный фильтр.**
The scene owns the settings; cameras share them. Radius is measured in internal render pixels (1–8, default 4). Strength blends between the original and the filtered pixel (0–1, default 1). The effect is off by default. A radius of 3–4 is a useful starting point for textured scenes.

```yaml
settings:
  advanced_post:
    kuwahara: {enabled: true, radius: 4, strength: 0.75}
```

Old scenes omit the default block. Inspecting the controls does not edit the scene. The usual undo/redo and Play/sequence-preview editing lock apply. Post volumes can override the scalar `kuwahara.strength` of an enabled filter; radius and the enable flag belong to the scene.

## What it does

For each display pixel, compare four overlapping (radius + 1)-square neighborhoods: NW, NE, SW and SE, all including the center. Choose the quadrant with the smallest sum of the **three RGB channel variances**, then blend its mean with the original. This smooths detail within surfaces while favoring a neighborhood that does not cross a strong edge. Equal scores choose the first quadrant in the stated order. Border addressing repeats the nearest texel; alpha comes from the original center and is never averaged.

This is the classic, axis-aligned Kuwahara filter, **not** an anisotropic brush simulation or a temporal denoiser. High radii can reveal square facets, and a winning quadrant can change between frames. Alpha is preserved but does not weight RGB.

The path is tone map → 3D LUT → `BeforeFinalAa` material stack → **Kuwahara** → Lens Distortion → final AA / Sharpen. All three are display color channels, already encoded by composite; they are not decoded as scene-linear. There is no TAA bank or previous-frame input. The public display target remains `intermediate` regardless of stack length.

## GPU cost and lifetime

- The compute pass builds an inclusive summed-area table of integer RGB sums and summed squared lengths in workgroup memory. A 16×16 output group cooperatively loads one tile plus its halo; at radius 8 this is 32×32. Rectangle sums are four prefix reads. A workgroup uses 16 KiB; the shader does not issue four independent quadratic texture loops per output.
- Variance comparison avoids catastrophic cancellation and optional 64-bit shader arithmetic: center each quadrant on the floor of its integer RGB mean; compare integer and remainder parts lexicographically.
- `kuwahara filter` writes native quantized display codes to core `R32Uint` storage; `kuwahara resolve` writes the other display attachment. This works for RGBA8, BGRA8, and RGB10A2 without optional BGRA storage bindings. No CPU readback is used during rendering.
- Scratch: four bytes per internal pixel, **14.06 MiB at 2560×1440**, plus a 16-byte uniform (not a total VRAM measurement). Resources are allocated only when active and scheduled, invalidated on resize and dropped on bypass. Disabled, zero/invalid strength, a zero radius, non-Final debug views, or a skipped/misordered TAA/composite producer execute neither pass. Nonstandard display formats or inadequate device compute limits bypass the effect rather than down-converting, publishing stale data, or allocating an invalid pipeline.

### Physical Vulkan timestamps (standalone, 2560×1440)

NVIDIA RTX 4070 Ti, driver 581.80, 8 warm-up + 40 measured samples. Total is start of compute to end of resolve, including the dependency. These are isolated GPU timings, **not** whole-frame or Present FPS.

| Display target | Radius | Total p50, ms | p95, ms | p99, ms |
| --- | ---: | ---: | ---: | ---: |
| BGRA8 | 1 | 0.238 | 0.480 | 0.503 |
| BGRA8 | 4 | 0.322 | 0.561 | 0.591 |
| BGRA8 | 8 | 0.426 | 0.616 | 0.759 |
| RGB10A2 | 1 | 0.244 | 0.332 | 0.542 |
| RGB10A2 | 4 | 0.327 | 0.574 | 0.664 |
| RGB10A2 | 8 | 0.426 | 0.635 | 0.677 |

### Regression tests

`kuwahara_matches_bruteforce_gpu` compares full GPU readbacks with an independent CPU quadrant search over 8-/10-bit integer inputs. Includes uniform, hard diagonal, and noisy diagonal images; mixed strength, zero strength, changing alpha, odd dimensions, one row/column and a single pixel. All 59,220 sampled pixels matched within one RGB code (rounding), with exact alpha, flat-field and zero-strength identity.

`kuwahara_lifecycle_and_camera_stack_gpu` exercises both history banks, both display slots, resize, a Final/debug transition, optical effects together, skipped producers, and 2-/4-way encoding versus serial. The app tests cover sparse scene roundtrip/reset and actual editor checkbox interactions in docked and floating layouts at 100% and 200%.

### Integrated acceptance results

- Final renderer targeted suite: 60 passed / 0 failed (including both physical TAA histories and serial vs 2/4 encoder, skip gates, previous optical effects and Kuwahara). Full default suite: 1182 passed, 123 ignored, 2 pre-existing failures for demo_glass.gsg canonical/import validation, reproduced before this change.
- App targeted suite: 40 passed / 0 failed; actual egui dock/float 100/200% and Undo/Redo, legacy sparse GES, scene reset, camera/Post Stack regression. Debug binary built normally.
- Four isolated Win32 launches with recorded 1280×720 photographs: Showcase off/on on the same scene file and camera (radius 8, strength 1), Sponza, and test_fx with the existing optics. All exited 0; original scene data and protected project files were untouched (9/9 SHA-256 matches).

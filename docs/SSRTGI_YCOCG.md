# SSRTGI YCoCg

In the editor's **Global Illumination** selector choose **SSRTGI YCoCg**. This is a separate, opt-in mode; it does not change SSRTGI RGB, Directional SH or the saved default. Its persistent key is `ssrtgi_ycocg`. Switch modes while the renderer is running: histories are invalidated instead of reinterpreted. Rays per texel, trace distance, march/refinement, the ray backend, screen/world fallback, divisor and intensity are shared with RGB.

## Representation and quality

All radiance stays linear HDR. Y = (R + 2G + B)/4, Co = (R − B)/2 and Cg = (−R + 2G − B)/4. No gamma encoding or [0,1] clamp is applied to source radiance. Luminance history has one sample per **GI texel**, not one per display pixel. Signed Co/Cg histories cover 2×2 GI texels. Odd dimensions use ceil-divide; incomplete cells do not include out-of-image zeros in their average.

Chroma and luminance validate their respective reprojected samples with depth, world-space normal and the full mask. A single-pixel geometrical minority does not inherit the majority cell's colour: a local chroma escape reuses the packed Y word. This approximation has less chroma precision than the shared floating-point plane. Coloured illumination varying *on the same smooth surface* is intentionally low-pass filtered at the chroma resolution. A noisy one-ray red/green sample is not interpreted as a material boundary. Both modes trace the same number of rays. Filtering and colour storage differ, so benchmark results apply to the **mode**, not to the matrix transform in isolation.

The common output for Shader Graph, material/debug consumers and composition remains RGB irradiance with valid temporal weight in alpha. The final YCoCg upsampler is depth/normal/AO aware. Ray hit, backend and similar diagnostic encodings continue to use their native unsplit signal. A strict spatial variance filter can require full-size temporary scratch; do not assume normal-path memory savings in that configuration.

## Logical images (ordinary temporal mode)

| Bytes per GI texel, even dimensions | RGB | YCoCg |
|---|---:|---:|
| Common RGBA16F output | 8 | 8 |
| RGB history + fresh trace | 16 | 0 |
| Two Y + confidence planes | 0 | 8 |
| Two depth/normal/mask guides | 16 | 16 |
| Two Co/Cg + confidence planes (quarter grid) | 0 | 4 |
| Total | **40** | **36** |

YCoCg traces into the common image and overwrites it with reconstructed RGB after the compute pass. The legacy bind layout additionally has a **1×1** RGBA16F placeholder, not a second dense RGB history. At 2560×1440 with divisor 2, the dedicated GI images above occupy 35.15625 MiB (RGB) vs 31.640625 MiB plus 8 B (YCoCg). These are computed image payload sizes, **not** process VRAM readings; allocator granularity, backend residency, aligned tiling, scene textures, world cascade and full-size composition are outside this calculation. Counting *only floating-point colour components* gives a 50% reduction from 3 to 1.5 components per temporal bank; the whole subsystem does not shrink by half.

## Reproducible checks

- GPU: `ycocg_hdr_chroma_edges_motion_and_reset_gpu` validates linear HDR, signed chroma, odd extents, thin surfaces, sky, reset, invalid depth/motion/ID and convergence with red/blue single-ray noise on a flat receiver.
- Frame graph GPU: `ycocg_live_mode_resize_and_diagnostics_gpu` switches RGB ↔ YCoCg ↔ SH, diagnostics and resize on one renderer; it checks ownership and the actual dimensions of the physical images.
- Editor: `ycocg_is_an_independent_persisted_gi_mode`, `extract_maps_gi_mode_to_flags` and `ssrtgi_controls_visible_headless_in_dock_and_float`.
- Benchmark `ssrtgi_ycocg_bench`: compare RGB and YCoCg using the same `directional_gi_cornell.ges`, saved camera, ray and fallback settings, warmup and frame counts. Report timings **and** image fidelity; a memory saving is not by itself a frame-time speedup. GPU capture labels split trace, YCoCg temporal, YCoCg reconstruct, apply and world cascade. The offscreen bench does not measure displayed FPS.

## Acceptance: saved Cornell camera, RTX 4070 Ti / Vulkan 581.80

Debug benchmark SHA-256: `26BBB6359D89F35BBF2A12CACEA6A3D96D5B5ACBE3D06C304A8DB22C3FAD7236`. Output, per-frame CSVs, captures, settings manifest and report: `target/ssrtgi-ycocg/`. Current project scene SHA-256: `0DC8904F5F7C95188927944420FE5EE2B568845325A06F2B4F56860831516DC8`. RGB→YCoCg→YCoCg→RGB, 2560×1440, saved first camera, 1 ray/texel, 14 march + 4 refinement, Proxy/world cascade both on at 32 m; TAA off. 48 warm-up + 64 timed frames per run; 128 valid GPU samples per mode per divisor. Times are the sum of the frame's GI GPU passes before percentile aggregation. They are **not** presented frame times.

| GI resolution relative to display | RGB p50 / p95 / p99, ms | YCoCg p50 / p95 / p99, ms |
|---|---:|---:|
| Half each axis (1280×720) | 0.72187 / 0.73477 / 0.74026 | **0.69138 / 0.70782** / 0.82805 |
| Quarter each axis (640×360) | 0.41149 / 0.43620 / 0.44348 | **0.36810 / 0.37344 / 0.37536** |

The half-grid median GI cost fell by 0.03049 ms (4.22%) and the quarter-grid median by 0.04339 ms (10.54%). Half-grid p99 **worsened by 0.08779 ms**; full-graph timing varied, and there is no measured displayed FPS gain. The faster final spatial filter contributes to these results. The trace itself is unchanged.

Against the RGB mode, not a path-traced ground truth: half-grid linear HDR GI mean absolute RGB error 0.01248 (p95 0.03687), per-channel mean differences around 1%, average valid weight 31.99 vs 32. Final image MAE 0.854 on a 0–255 scale; PSNR 42.71 dB, depth unchanged. Quarter-grid final PSNR 42.62 dB. For the separate 24-frame moving 1280×720 camera capture, median frame-wise raw GI MAE 0.01373 and median frame-wise p95 absolute error 0.04102. Median p95 adjacent-frame RGB change was 0.08020 (RGB) vs 0.07739 (YCoCg); it includes actual screen motion and is **not** a motion-compensated flicker metric. No NaNs were observed.

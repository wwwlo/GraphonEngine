# Volumetric fog: hardware acceptance, 2026-12-27

**Scope.** Nonlinear froxel Z, world-space density noise and normalized anisotropic single scattering.
Baseline: master `029af848`. Debug profile (optimized + debuginfo), Windows, RTX 4070 Ti / NVIDIA 581.80, Vulkan. The original terrain scene, scene metadata, editor preferences and profiler CSV were not used as writable fixtures.

## Full-renderer checks

Run the Debug `fog_bands_smoke` with `FOG_PHYSICAL_QA=1` from an isolated project with matching engine shaders and `FOG_QA_OUT` set to a new directory. No separate shader implementing the expected result: the test renders real geometry/media, reads production RGBA16Float and Depth32Float, and uses independent analytical references.

- **Beer–Lambert:** 36,465 sampled pixels **each** in perspective and orthographic cameras. Compared opaque partial-depth and sky paths, including 7,203 grazing perspective rays. Absolute transmittance error p99/max: **0.000456/0.000604** perspective, **0.000878/0.001312** orthographic.
- **Near layers:** six translations of a 25 cm Gaussian softness profile from 1.05 to 1.80 m. Center T 0.3722–0.4194 against 0.4122. This tests quadrature across sub-slice positions, not exact Gaussian integration.
- **World anchoring:** camera height changed by an exact 128 orthographic pixel pitches. Mean |ΔHDR| before alignment: 0.013855 global, 0.012609 local box; after aligning world positions: 0.000000 for both. With strength zero, the procedural selector made no difference. At 60 Hz and 200 m/s wind (1.07 noise cells/frame), previous vs fresh T differs by 0.042526, reprojected vs fresh by 0.000000. Static control: both zero. This does not imply zero residual history error at all wind speeds.
- **Directional HG:** at g=0 the forward and backward HDR responses matched (0.060608 vs analytical 0.060638); at g=+0.6 they were 0.605957 and 0.009468 (reference 0.606383, 0.009475). At g=−0.6 the lobes exchanged sides. The changed direct-light level is intended; old fog did not normalize this angular distribution.
- **Spot cone sign:** the original integration check found a backwards cone. With the shared correction, point/spot-toward/spot-away HDR values are **0.469284/0.469284/0** in the medium and **6.111572/6.111572/0** on a real PBR floor with fog disabled. A spot and a point should agree *inside the cone* with matched position, radius and intensity; the body of this test is not a soft-edge/cone-width sweep.
- **Far Baked fields:** one nonzero voxel in a trilinearly filtered R8 field, 40 m thick at ~100 m, moved across nine slice phases. At 62.5 cm and 31.25 cm voxel pitches, worst |ΔT| was **0.005730** and **0.033819**. **7.8125 cm is unresolved:** the signal vanishes in **3/9** positions (T=1 vs 0.731616, worst error 0.268384). The prior linear/eight-tap rule also misses 3/9 in an independent CPU calculation; this last baseline is an analytical replay, not an old GPU readback. The cap of 16 Baked taps is not a universal anti-aliasing guarantee. Analytic box/sphere intersections are a different path.
- Existing GPU regressions: global/local switches, sphere/SG, oriented R8 and R16 fields/reload, invalid/over-budget sets, moving between local field sets, 0.5 m bounded-box sweep, temporal stability, glass and cloud composition. Thin-box image Δ: 8.389–8.504 in the existing 8-bit metric; temporal moving/fresh MAD ratio 0.114, parked/fresh 0.002; glass+cloud local-only Δ=0.32681, stale after disabling 0.000059. These three regression binaries were run on the combined build **before** the spot correction; the physical HDR tests and selected timings above/below were repeated on the corrected executable.

## GPU timestamps (ms)

Every cell is p50/p95/p99, interpolated from 120 individual GPU frames following 48 warm-up frames. Fog times are the per-frame sums of scatter + apply, not sums of pass percentiles. 1920×1080 and 2560×1440; first stored camera in a physical copy of test_terrain, SSRTGI YCoCg, same viewpoint/scenario within each pair. The runner waits for each submitted frame; **not Present, native FPS, input latency or user profiler history**. No reduction of p99 of the entire frame is guaranteed.

| Fixture | Height | Fog baseline | Fog new | Whole GPU baseline | Whole GPU new |
|---|---:|---|---|---|---|
| Terrain, original PNG, Auto, g=0 | 1080 | 0.553/0.777/0.861 | 0.336/0.540/0.670 | 10.725/12.121/12.512 | 10.948/12.082/12.374 |
| Same | 1440 | 0.948/1.205/1.320 | 0.576/0.834/0.928 | 16.145/17.407/17.713 | 15.707/17.050/18.404 |
| Terrain, explicit Volume3d, g=0.6 | 1080 | 0.552/0.887/1.016 | 0.339/0.570/0.804 | 11.416/12.404/13.070 | 10.640/12.029/12.633 |
| Same | 1440 | 0.947/1.421/1.537 | 0.585/0.919/1.092 | 17.157/18.316/19.422 | 15.779/17.073/17.534 |
| Synthetic, global 3D + one 0.5 MiB local field | 1080 | 0.871/1.444/1.633 | 0.660/0.940/1.153 | 2.352/2.920/3.202 | 1.913/2.375/2.601 |
| Same | 1440 | 1.527/1.881/2.018 | 1.158/1.574/1.709 | 3.572/4.034/4.217 | 3.028/3.589/3.672 |

For the first two rows, the original-baseline repeat after the first combined build had fog 0.552/0.758/0.894 and 0.948/1.242/1.410; whole GPU 10.653/11.737/12.510 and 16.249/17.408/18.454. Last four rows use the combined build directly before the spot-sign-only correction; neither fixture contains spotlights. The old engine ignored the two new selector fields, so these rows compare actual old vs new output, **not identical radiance**. Terrain defaults still use the authored 2D map; explicit Volume3d deliberately ignores it.

## Evidence and reproduction

On the validation machine: `%USERPROFILE%/GraphonEngine-QA-archive/2026-12-27/fog-quality`. `run.py` reproduces isolated checks/benchmarks; `summary.py` computes quantiles; `runs/*/meta.json` records images' source scene/executable SHA, command line and process exit. See `runs/B-physical-final/run.log`, `runs/B-physical-final/visual/`, `timings.json`, `old-baked-cpu-oracle.txt` and per-run `capture/{frame.csv,passes.csv,last-frame.bin,last-frame.meta,allocations.csv}`.

The side-by-side 1440p captures (`terrain-ab.jpg`, `terrain3d-ab.jpg`, `synthetic-ab.jpg`) use full rendered frames: terrain keeps the same camera/landmarks, with less veiling near the sunlit horizon. The two isolated noise PNGs are **linear transmittance**, not tonemapped beauty renders. They show density structure rather than sky brightness. Not a visual sweep across every authored scene.


## Final Debug verification

- Final production EXE SHA256: `f9cc6d552a74b64684300cef66cad93afae8fb8ffa7fd88b4c62d01c65f431f8`. Native editor launch from the isolated explicit-3D terrain project: exit 0, real 1280x720 screenshot, first saved camera; see QA `smoke-test_terrain.ges-quality.{png,json}`.
- Final renderer test executable: 3/3 targeted hardware fog oracle tests (576 cells/9 rays, XYZ/period/advection, normalized HG); broad CPU run 1174 passed, 2 historical demo_glass failures, 25 ignored, 154 filtered. Targeted app test run before the shared spot sign-only shader correction: 38 passed, 1 benchmark ignored. Final HDR integration verifies the correction on volume and PBR floor.
- Original scene, meta and profiler remained byte-identical; no user scene changes. No commit/push performed.

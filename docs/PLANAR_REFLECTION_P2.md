# Planar Reflection P2

## Architecture

- Mirror GPU culling runs immediately before each scheduled capture with that camera's oblique view-projection. Independent source membership, visibility masks, prefix offsets, stable compacted instance list and indexed indirect args; no main-view frustum/Hi-Z dependency. Frustum-sphere tests include conservative precision allowance. Untrusted bounds, GPU-generated slots and deformation remain visible; unsupported limits fall back to P1 direct drawing. Glass maintains its original sorted instance order. This does not claim per-mirror shadow caster culling beyond the existing mini-CSM path.
- Resident targets, selected work and published results are separate. A round-robin scheduler bounds capture count. Dirty dependencies include camera, plane identity/transform, dimensions, scene and asset changes, GPU-native texture residency/generation, lighting and certified graph inputs. Uncertified dynamic graphs, deformation, rolling/probe, atmospheric/cloud or shadow dependencies keep captures dirty. Compatible deferred slots retain their exact prior projection and texture; invalid new generations return zero weight. No unrelated plane fallback. Publication is invalidated on resize, topology, skipped producer, reset/abort and incompatible changes.
- Planar GPU allocations are lazy: no full-sized capture targets, mirror frame/cluster scratch, shadow atlas or cull buffers when there are no admitted active captures. Clean captures remain resident; disabling all releases full allocations. Shadow atlas and draw-list capacity shrink when no admitted consumer needs shadows. Enabled admitted nodes may reserve their target before their turn; receiver-visibility-driven residency/eviction is not implemented.

## Controls

Settings → Advanced (search `GRAPHON_PLANAR`), Lighting category; all three are hot (no restart):

| Runtime key | Default | Description |
|---|---:|---|
| `GRAPHON_PLANAR_CAPTURE_BUDGET` | 4 | 1–4 updated planes per frame. Smaller budgets amortize work and may prolong reflection refresh latency. |
| `GRAPHON_PLANAR_DIRTY_REUSE` | 1 | Reuse only certified clean captures. 0 forces capture refresh for comparison. |
| `GRAPHON_PLANAR_GPU_CULL` | 1 | Independent GPU cull/indirect. 0 uses the old conservative direct path. |

The P1 four-slot limit (legacy + up to three explicit) and target-memory cap are unchanged. Materials continue to bind per scene via stable IDs. The profiler CSV appends twelve `planar_*` columns for scheduled/resident/reused/deferred/invalid counts, budget and owned byte categories. These are nominal owned resource sizes, not WDDM process VRAM counters; GPU timers remain separately attributed to stages.

## RTX 4070 Ti / Vulkan 581.80 validation

- Final focused suite: 45 CPU passed (15 hardware/manual ignored), 14 explicitly selected hardware tests passed (P0/P1/P2). Independent culling read back two indirect argument records `[36,7,0,0,0]` and `[36,74,0,0,0]` from the same 220-member source. P1 exact HDR witness colors, native HDR format, mirror cluster lighting, Glass and mini-CSM parity stayed green.
- Static two-plane fixture with budget 1 populated both captures over two frames, then reused them across 4 time advances; changing geometry without changing scene revisions invalidated the capture, and replacing IDs yielded neutral fallback until refreshed. No stale slot alias.
- Live resource tests: all off and after retirement returned identical 2,116 owned bytes (20 capture texture bytes + 4 atlas + 12 neutral fallback texture bytes + 2,080 fixed buffer bytes). Four real 1280×720 captures allocated 83,557,184 bytes color/depth/scene, 39,320,384 bytes array, 16,777,216 bytes shadow atlas, 291,392 bytes scratch, 12 dummy bytes. This is nominal resource accounting, not driver-reported process VRAM. Buffer capacities for actual geometry/culler depend on content.

### Matched synthetic GPU A/B

8196 instances, two mirrors, 768×512, 24 warm-up + 160 measured frames per run, blocked crossover order `00 01 11 10 10 11 01 00`, 320 measured frames per mode, total 1280 frames. GPU endpoint timestamps in the same submission; not FPS or presentation latency. `0/1` denote reuse and cull respectively.

| Mode | Queue GPU p50 / p95 / p99 ms | Capture color p95 | Cull p95 | Captures/frame | Encode CPU p95 |
|---|---:|---:|---:|---:|---:|
| Direct, every frame | 0.762 / 1.305 / 1.309 | 0.172 | 0 | 2 | 5.890 |
| GPU cull, every frame | 0.655 / 1.219 / 1.225 | 0.007 | 0.039 | 2 | 5.812 |
| Direct, dirty reuse | 0.650 / 1.060 / 1.064 | 0 | 0 | 0 | 4.402 |
| GPU cull, dirty reuse | 0.497 / 1.058 / 1.062 | 0 | 0 | 0 | 4.044 |

Cull-only reduces synthetic queue p95 by 0.086 ms; dirty reuse plus cull by 0.247 ms versus forced all-visible refresh. The zero-capture modes have similar p95 and bimodal p50; do not infer a cull gain when no culling dispatch was issued. Capture density, scene content and animation affect results. No general FPS claim.

Evidence: `C:/Users/Lis/GraphonEngine-QA-archive/2026-12-30/planar-p2/gpu-ab/SUMMARY.json`, 8 raw CSV and log pairs, `planar-gpu-final.log`, `planar-cpu-final.log`.

Full renderer suite: 1300 passed, 0 failed, 184 ignored. Seven additional hardware regression tests (Water, sky/probes, PBR/SSR and transparency) passed. Runtime configuration: 12 passed.

Native `screenshot.exe` acceptance: P1 and P2 at 1280×720 using actual `.ges` loading and Rg11b10Ufloat main HDR. Six two-plane reference images (final/raw × both, deleted left, Off) matched pixel-for-pixel; independent red and green receivers and blue missing-plane fallback remained exact. Isolated `test_terrain`, camera 2, plane Y=1, scale 0.5, shadows enabled: both final and Planar Reflection Debug PNGs are byte-identical across P1/P2 (0 of 921600 changed pixels; 23650 non-black debug pixels). This isolated terrain copy has SHA256 3a6746f7b5d971cfcaef8d19b03eea1bd5753237e4fe524d79cb70e958ab92c2. This was visual acceptance, not a terrain performance measurement.

Official Debug build succeeded in 4m37s: `target/debug/graphon_app.exe` SHA256 1095B9340FE8EADFCA983D938B2313141164FD111B5A4C8FB72840F6EFD0DCF8. `screenshot.exe` SHA256 16A6462B4A169AAAE2A1A2AA5A00BE5C49BC1B8DABE8BB5C68B0BD7067417BC3. Evidence: `planar-p2/native/p2/stats.json` and `planar-p2/terrain/SUMMARY.json` under the QA archive.

Full editor suite after final build: 2419 passed, 40 ignored, 1 pre-existing failure `shader_graph_panel::tests::texture_param_window_does_not_grow` (same foliage width 1046→1096 reproduced in P1 and before Worker-06 merge). The hot settings narrow dock/floating test, Planar CSV/export formatting, scene reflection and material binding tests all passed (9 targeted tests). After all tests, 41 protected files matched SHA256, including the actual editor settings, 15 camera bookmarks, scene, profiler CSV and user assets. No asset changes introduced.

# Blue Noise Generator — 2026-12-29 completion

Baseline: `a3200159`, Windows/MSVC Debug, RTX 4070 Ti / Vulkan 581.80. All measurements use isolated settings/assets and the same adapter; the original project scene and source textures are not rewritten.

## Implementation

- Production native scalar R8/R16 UNORM KTX2 2D and 2DArray already retained every authored layer and mip; sampling uses native descriptor pools, without fallbacks that convert R16 to RGBA8. Unsupported GPU formats produce an explicit missing view. The generator's KTX2 open now calls the same validated parser, and can preview mip0 of multi-mip arrays without destroying the tail. Stricter scalar DFD checks reject invalid channel/bit shape and overlapping metadata/levels. Unchanged exports preserve every original byte, including arbitrary metadata; only canonical generated single-level files may be regenerated in place. Noncanonical authored KTX2 requires a new path for changed data; stale source or recipe revisions block Save until reopened. A PNG single-plane in-place export updates both image and recipe, while STBN cannot overwrite its original PNG with just a frame.
- Progressive rank solver replaces stale-entry heap with a bounded 2N-key minimum tree, fixed 16 bytes/texel queue (4 MiB at 512²), precomputed 1D neighborhood lookup, exact old score/index tie-break and dy/dx f32 accumulation, including repeated wrap taps. Independent literal frozen `a3200159` rank oracle matched all sizes 16–512 and both legacy recipes; Void-and-Cluster now releases old density fields between phases (one full field resident rather than up to three). No recipe bump. Windows/MSVC fixed FNV-1a checks plus exhaustive scan oracle included.
- Five main optimized modes retain GPU Fourier projection. STBN now batches the authored spatial layer FFTs, each layer's energy and normalized target, inverse transforms and 65/35 spatial/global blend on GPU within the same submission; one readback of authored slices. Nonlooping mirrored padding never copied to host. CPU target arrays explicitly dropped after GPU amplitude upload. Adapter resource limits and a 1 GiB job payload cap are checked before CPU sampling; memory numbers are planned GPU payload rather than driver-resident VRAM measurements. 512²×64 periodic requires a 128 MiB binding and ~577 MiB total payload+484 B; nonlooping period128 requires a 256 MiB binding and ~897 MiB+484 B. If unsupported, explicit error directs user to CPU. CPU sampling, sparse swaps and exact rank redistribution remain; Classic/Void-and-Cluster still use CPU, White/IGN direct compute.
- FFT diagnostics use real diagonal frequency extent (up to √0.5 cycles/texel), no false peak for zero AC; reuse FFT work buffers and invariant geometry/CSF weights in editor STBN slice analysis. Conformance on actual exported R8/R16 tests low-frequency energy per layer, 2nd angular harmonic, histogram, binary rank thresholds 25/50/75%, seams X/Y/T and temporal low-frequency energy. Hardware oracle compares old spatial CPU and new GPU complex field before ranking. See `BLUE_NOISE_GENERATOR.md`.

## Baseline and independent solver proof

Baseline full benchmark 186 rows (three repeats; 269.64 s total). STBN 128²×64 CPU / GPU hybrid 10,674.897 / 10,372.771 ms end-to-end (projection 649.087 / 499.859 ms); 512² Optimized 5556.023 / 5650.980 ms. Old warm bare FFT 16–512²: .131/.152/.172/.295/.815/2.724 ms (roundtrip incl. transfer); STBN 128²×64 bare global GPU 10.757 ms vs CPU f64 94.658 ms, not end-to-end.

Independent Windows/MSVC dev opt=1 literal old solver vs new solver (single-shot CPU rank micro-measurement, not GPU/end-to-end):

| Side | Old rank ms | New rank ms | Exact u16 parity |
|---:|---:|---:|:---:|
| 16 | .879 | .253 | yes |
| 32 | 6.312 | 1.520 | yes |
| 64 | 31.613 | 6.215 | yes |
| 128 | 142.621 | 23.936 | yes |
| 256 | 855.739 | 106.807 | yes |
| 512 | 5360.289 | 463.430 | yes |

Raw frozen-oracle log SHA256 E98B301A58D9A0AF324E8135BA21F1412990BB73CDB8B399FD809DCFC200A9A1. Seven independent harness tests passed, including 48 recipe/shape cases and exact Void-and-Cluster samples; fixed hashes generated from prior implementation, not from candidate. Actual generator final A/B is recorded separately below.

## Spectral reference correction (no recipe change)

A stricter per-layer test initially failed against one deterministic White permutation: 32²×16 STBN seed 11, layer 9, sampled-white ratio 1.0585. The denominator was not a statistically sound reference. For an exchangeable uniformly shuffled fixed histogram, Parseval fixes the AC denominator and the expectation is equal power in every nonzero frequency bin. Thus white low-band expectation is `low_bin_count/(N²-1)`, exactly 36/1023=.0351906 for 32² and 128/4095=.0312576 for 64². Independent 256-seed harness confirms legacy bijective White varies substantially; the 32² low-band min/mean/max .000021/.028696/.509356 against Fisher-Yates .016110/.034415/.053606. The measured STBN worst low-band absolute energy .01094 is 31.1% of correct white expectation. The gate is now <50% analytic white **per layer**, stricter than the previous average 85% comparison, which remains as historical reference; sampled ratios are logged rather than used as a per-layer gate. No generator_version change. Legacy White is deterministic and CPU/GPU parity checked, not a guarantee of IID spectral flatness. A statistically improved White recipe is separate from this migration.
## Final acceptance

Final official `target/debug/graphon_app.exe` SHA256 E4A0D4FBE105F65183A8BF6A6CD8BDC32954D179FBBA33411B18A5B4369B8F4E; screenshot SHA256 B417D40FC27B5C0C73B30001D908A782F1E9A78552624479B6D017F0A96A9BBF. `cargo check -p graphon_app --all-targets` passed. Full app: 2359 passed, 0 failed, 40 ignored, 1 filtered Release subprocess. Full renderer: 1268 passed, 0 failed, 154 ignored. Target Blue Noise: 42 passed, 0 failed, 15 hardware/bench ignored; texture import: 17 passed. Hardware tests were dispatched explicitly:

- GPU global+spatial STBN full complex oracle, periodic/nonperiodic: worst error 3.26e-6 (threshold 5e-5). Ten exported R8/R16 optimized-mode profiles passed histogram, threshold spectra, low-energy, anisotropy/seams; R16 worst LF/expected-white Optimized .0976, Perceptual .0960, Anisotropic .1444, Multiscale .2309, STBN64²×16 .2507. STBN R16 binary worst .6288, seams X/Y/T .9425/1.0009/1.0119.
- CPU STBN32²×16 seeds 11/37/105 worst individual LF/expected-white .310846/.236902/.233192; temporal low .05333/.05231/.05305 vs sampled White .18546/.18473/.18892. All gates passed under corrected analytic reference. No recipe bump.
- Native R16 shared pool+hot reload: 4096 exact values per generation, logical ID stays 3, 8→2→8 layers. Actual Surface low-bit values 32766 vs 32767 differentiated across 2116 G-buffer pixels; named override/LOD/reload generation 27→29, stale page rejected on 2116 pixels and fresh output recovered. Free Compute eight-array render and R8 Surface (2104 changed G-buffer pixels, 235 distinct material-red values) passed. Two historical hardware fixture tests had incorrectly expected v2 from shipped v1 files; explicitly corrected the test recipe with no changes to assets or assertions, then both passed on final test binary. White/IGN direct CPU/GPU parity and 10 production roundtrip file exports passed.
- Offscreen actual egui input tests Optimized and STBN visual passed at supported layouts. Actual final Windows editor HWND 1440×900, both isolated runs exit0: existing v1 16²×8 and generated v2 R16 STBN128²×64. Native screenshot shows 64 frames, 2,097,152 B, temporal low .07909, lag1 −.27626, seam .99586. The screenshot records opening stored samples, not generation latency; interactive Generate/Compare covered separately by GPU egui tests.

Final benchmark results below.

## Final measured performance (same RTX, Debug)

Full matched benchmark: 186 baseline + 186 final rows, 62 algorithm/size/backend configurations ×3, paired CPU/GPU order alternated. Timings include generation, spectral optimization, analysis and quantization; they are not renderer FPS. Raw files: [baseline](blue_noise_acceptance/benchmark-2026-12-29-baseline.csv), [final](blue_noise_acceptance/benchmark-2026-12-29-final.csv), [all paired medians](blue_noise_acceptance/benchmark-2026-12-29-paired-medians.csv). Complete run 269.64→54.30 s.

| Optimized size | CPU old → new ms | GPU Fourier+CPU ranks old → new ms |
|---:|---:|---:|
| 16² | 1.780 → .726 | 23.989 → 23.602 |
| 32² | 7.359 → 2.371 | 30.500 → 24.246 |
| 64² | 33.488 → 9.172 | 55.242 → 34.270 |
| 128² | 168.313 → 37.234 | 191.815 → 60.442 |
| 256² | 956.763 → 160.725 | 975.715 → 177.533 |
| 512² | 5556.023 → 690.716 | 5650.980 → 691.227 |
| STBN128²×64 | 10674.897 → 2360.122 | 10372.771 → 2075.625 |

Classic512 CPU 5436.8→539.97 ms (10.1×); Optimized512 GPU+CPU ranks 8.18× vs its prior version, CPU 8.04×; STBN GPU hybrid 5.0× (projection 499.859→368.495 ms). Main total-time gain is deterministic CPU ranking; GPU STBN and editor FFT changes independently measured separately. Void-and-Cluster remains CPU (512 4557→4068 ms, no intentional arithmetic speedup; reduced peak field lifetime). GPU setup ~22 ms makes small jobs slower than CPU, and even Optimized512 is approximately tied end-to-end. CPU remains default.

| Warm isolated projection stage, 5 AB/BA pairs | Old p50/p95 ms | New p50/p95 ms |
|---|---:|---:|
| STBN64²×16 global GPU + CPU spatial → batched GPU | 4.276 / 4.375 | .929 / 1.044 |
| STBN128²×64 global GPU + CPU spatial → batched GPU | 71.884 / 73.052 | 10.801 / 12.735 |
| Editor analysis all 64 frames, independent vs reused spatial workspace | 267.840 / 272.252 | 61.350 / 62.142 |

Spatial stage 128²×64 p50 6.66× faster, matched field maximum absolute error 4.6e-7, no change to the algorithm's histogram. Editor per-stack analysis p50 4.37× faster, outputs checked layer by layer. [STBN stage raw](blue_noise_acceptance/benchmark-2026-12-29-stbn-spatial.txt), [UI analysis raw](blue_noise_acceptance/benchmark-2026-12-29-analysis.txt). Warm bare GPU Fourier 16–512² .573/.143/.170/.290/.763/2.668 ms; STBN128²×64 10.513 ms vs CPU94.456 ms. Bare 16² was slower than baseline; not a universal GPU speedup.

QA archive: `C:\Users\Lis\GraphonEngine-QA-archive\2026-12-29\blue-noise-completion` (exact binaries, native editor captures, exported fixtures, hashes and raw logs). No source asset migration performed.

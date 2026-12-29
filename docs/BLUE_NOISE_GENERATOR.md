# Blue Noise Texture Generator

## Access and lifecycle
Content Browser → right-click empty space → **Создать → Текстура → Blue Noise**.
Generation runs on a worker thread with progress/cancellation; neither
the render thread nor the editor's frame loop regenerates completed textures.
Controls cover nine modes, 16–512 power-of-two size, R8/R16 depth,
seed, X/Y periodicity, STBN 8/16/32/64 layers, spectrum and CSF controls.
Save Asset writes a regular PNG or KTX2 source into assets/ and records
parameters under tex.blue_noise in the existing <asset>.meta (UID stable).
A saved source can be regenerated with the same seed.

## Algorithms and frequency objective
Classic Blue Noise and Void-and-Cluster use progressively selected sparse
voids in a periodic Gaussian energy field with incremental updates and
bounded min-heap rebuild. Optimized, Perceptual, Anisotropic, Multi-scale
and STBN apply histogram-preserving rank swaps minimizing a measured sparse
Fourier objective; STBN includes non-zero temporal modes in the same
objective as spatial modes. White Noise and Interleaved Gradient Noise
are comparison references, not blue noise.

For normalized radius r and angle theta:

    B(r)=(0.22+1.8 exp(-(r-peak)^2/(2 bandwidth^2)))
       *(1-lowSuppression*exp(-(r/(0.7peak))^2))
       *(r+0.02)^slope
    D(theta)=max(0.05,1+anisotropyStrength*(1-0.5 isotropy)
                           *cos(2(theta-direction)))
    TargetPower(fx,fy,ft)=B(r)*D(theta)*temporalFactor(ft)

The optimization minimizes squared error between |F|²/(N/12) and the
target, weighted by SpatialWeight or TemporalWeight, including CSF
weighting in Perceptual mode. Rank swaps preserve the intensity histogram.
The CSF approximation (Mannos–Sakrison-type) is

    CSF(f)=2.6*(0.0192+0.114*f)*exp(-(0.114*f)^1.1)

with f in cycles/degree from physical PPI and viewing distance.
Default profile: 60 cm, 96 PPI, 1920×1080, 120 cd/m²,
contrast 0.5, amplitude 0.05. This is an approximate perceptual error
model, **not** a guarantee that noise is invisible on all displays.
TAA and volumetric preview modes are explicitly synthetic demonstrations.

### Recipe v2

New masks use v2. Opening an existing v1 asset keeps its original generation
math, including the central-pixel CSF and explicit direction strength.
**Use v2 for next generation** changes the draft. Generate and save to
update the asset. Recipes without a version still decode as v1.

- **Anisotropic** treats zero strength in the shared settings as the mode
  default (1.0). The slider shows the effective value and allows 0.01–1.0.
  At default isotropy the resulting directional coefficient is 0.5.
  Both the density kernel and the Fourier objective use the direction.
  Switching from a default Balanced mask to Anisotropic leaves the original
  settings available for an isotropic Optimized comparison. The angle
  describes the power spectrum's major axis, in degrees from +X toward +Y.
- **Perceptual** assumes a centered viewer and one texel per display pixel.
  For each panel dimension N, pixels per degree are
  `P(N) = N / degrees(2 atan(N / (2 d)))`, with
  `d = distance_cm × PPI / 2.54`. This averages over the flat panel's angular
  extent. For frequencies in cycles/pixel the CSF input is
  `hypot(fx × P(width), fy × P(height))`. The CSF response is multiplied
  by `sqrt(2 L / (L + 120))` for luminance L in cd/m². This bounded
  adaptation heuristic has unit gain at 120 cd/m². Both optimization and
  scoring use that response. Contrast and amplitude scale the error score.
  The plotted Perceptual target includes the Fourier projection's CSF
  weighting. Set Iterations above zero to run spectral optimization.

## FFT and measured metrics
Each spatial layer is mean-centered before radix-2 FFT2D, FFT shifted and
displayed as log(1+|F|²/N). Metrics use actual samples:
- Low-frequency energy ratio: sum P(k) for 0<|k|/size<0.1 divided by all
  non-DC power.
- Spectral peak: strongest radial ring center, cycles/pixel (including diagonal frequencies up to √0.5; constant spectra report zero).
- Spectral flatness: geometric over arithmetic mean of non-DC P(k).
- Radial deviation: RMS deviation from unit-normalized TargetPower.
- Angular anisotropy: magnitude of the 2nd angular harmonic / total power.
- Histogram uniformity: one minus L1 deviation from 256-bin uniform
  histogram divided by 2N.
- Spatial autocorrelation: nearest-neighbor periodic covariance / variance.
- Temporal correlation: normalized lag-one covariance across layers, cyclic
  only when **Temporal loop** is enabled.
- Perceptual error: CSF²-weighted power / total power times squared
  amplitude and contrast.
The comparison uses identical amplitude, exposure and display transform
for both candidates.

### STBN inspection

After generating or opening an array, use **Temporal** in Measured FFT.
The time axis advances one step per stored layer, independent of preview
speed. Hover either plot to read individual bins or lags.

- Each pixel contributes the squared magnitude of its T-point time FFT
  after subtraction of the volume mean. Summing power keeps opposite phases
  from cancelling. The one-sided plot folds conjugate pairs and counts DC
  and Nyquist once. Bin k is at k/T cycles/frame. Fractions sum to one
  for nonconstant volumes.
- DC measures persistent spatial bias. The low band includes DC and all
  frequencies strictly below 0.125 cycles/frame (only DC at T=8). Peak
  excludes DC. AC flatness uses the geometric/arithmetic mean ratio over the
  original two-sided non-DC bins. A static series has no AC peak.
- Autocorrelation covers lags 0 through T−1. For a loop it divides circular
  covariance by variance. For an open sequence a zero-padded FFT gives
  linear covariance, normalized by both overlapping segments' L2 norms.
  Only real adjacent pairs enter RMS frame change. The loop seam ratio
  divides the last-to-first mean squared step by the mean interior squared
  step. A dash indicates an undefined or inapplicable measurement.
- **Compare STBN settings** uses the draft spectrum and Temporal loop for B
  while retaining A's seed, dimensions, depth and frame count. A static 2D
  comparison has no temporal curve. **Spatial** follows the selected frame
  for both candidates. Per-frame FFTs, histograms and metrics are cached
  by the worker, including when reopening an asset. The standalone
  `analysis::analyze` API reports spatial slice zero and the whole time series.

## Formats and engine integration
Grayscale PNG8/PNG16 are exported losslessly; PNG16 stores network-order
samples. KTX2 uses VK_FORMAT_R8_UNORM (9) or VK_FORMAT_R16_UNORM (70),
a Basic DFD with linear transfer and KTXwriter metadata. The exporter
writes one level with tightly packed layers and four-byte-aligned image
data. R16 KTX2 samples are little endian.

The runtime imports grayscale R16 PNG (including non-square images) and
raw, unsupercompressed R8/R16 UNORM KTX2 2D textures and arrays into
UID-addressed cooked assets. The scalar cooked payload is KTX2, not a
quantized RGBA copy. The loader retains supplied mips, every layer and
the difference between a 2D texture and an array of length one. Shader
Graph samples the native R8Unorm/R16Unorm D2 or D2Array view; R16Unorm
requires TEXTURE_FORMAT_16BIT_NORM. An unsupported adapter gets an
explicit diagnostic and missing view, never an approximate upload.
Legacy color-material APIs and thumbnails can explicitly request an
8-bit visualization of slice zero; that image is not the scalar source.
Supercompression, cubemaps, volumes, transcoding and automatic mip
generation are outside this scalar authoring path.

The generator opens mip zero of each supported authored array through the same
validated scalar decoder as runtime. Unchanged KTX2 Save/Export preserves the
entire original container, including metadata and mip tail. Only the canonical
single-level generator layout can be regenerated in place; authored/noncanonical
containers require a new export path for changed samples. External changes to the
opened source or recipe invalidate in-place saving until the asset is reopened.
Runtime supports additional sizes/layer counts beyond the generator's recipe UI.

Generation defaults to CPU; select Use GPU compute for a hardware run.
The editor supplies its existing wgpu Device/Queue to an asynchronous
generator job. White and IGN reference generation use direct compute.
Optimized, Perceptual, Multiscale, Anisotropic and STBN can run the global
radix-2 Fourier projection on the GPU. STBN also runs its per-slice spatial
FFT, energy normalization, inverse transform and 65/35 blend in the same
GPU submission. Each sweep reads back only the authored frames once for
exact host rank redistribution. Sampling, sparse swaps and exact rank
redistribution remain CPU; Classic and Void-and-Cluster are CPU solvers.
No compute runs until Generate or Compare. Per-job FFT scratch, GPU buffers
and bind groups are reused across sweeps; the editor analysis reuses its
spatial FFT workspace across layers. Device limits and the 1 GiB GPU job
payload ceiling are checked before sampling. Small textures do not
necessarily benefit.

## Authoring and shipping examples

Open **Content Browser → Create → Texture → Blue Noise**. Generate A, choose
a second algorithm, then Compare. B inherits the published A seed, precision,
resolution, spectral/viewing settings and STBN layer budget, not pending
edits in the left pane. Cancel leaves the last completed A/B usable. Save
writes the recipe that produced the pixels (including generation version),
not the pending draft. Older recipes without a version map to version 1.

Raw is the selected slice rounded to display bytes, Tiled repeats it exactly
4×4. The gradient/dark/mid-gray cases quantize a known linear target; Difference
compares the two dithered targets, and Error compares each with its clean ramp.
TAA averages the actual past samples; a static 2D texture stays static. The
volumetric model integrates absorption through two density bands at eight jittered
steps. These are synthetic visibility experiments, not timings or quality scores
for the game renderer. Display Scale changes mask footprint in the scene;
Zoom changes magnification. A/B images update without recomputing their FFTs.

Save creates an editable texture in the current Content Browser folder, reusing
the UID on regeneration. Changing an existing PNG to a multi-slice result creates
a **new KTX2 sibling** instead of flattening the data or overwriting the PNG.
Export PNG on an array exports the explicitly selected frame; Export KTX2
preserves the array. Reopening from the browser checks stored dimensions, depth
and layer count. Editor settings persist preview controls and the draft; an open
saved asset reopens from disk. Unsaved image buffers and jobs are not persisted
or silently regenerated.

- **Geometry material:** open `scenes/blue_noise_material.ges`. Its cube uses
  `materials/blue_noise_classic.gmat`, the existing unlit Surface Shader Graph
  and the authored 16² Classic mask. This exercises the stock color-material
  path, not native 16-bit array sampling on arbitrary Surface resources.
- **Render Graph:** `shader_graphs/examples/blue_noise_stbn.gsg` is a free
  compute graph for the scene compute stack. It binds
  `textures/blue_noise_stbn.ktx2` as `texture_2d_array<f32>` and writes a
  mosaic of slices to `chain_out`. In a one-pass stack this is the SSAO target;
  use it as an inspection/example pass, **not** as an ambient occlusion estimator.
  Both example textures carry generator metadata. Authored R8 gray PNG masks,
  raw gray PNG16 and supported KTX2 retain scalar payloads in the cooked cache.
  Ordinary, non-authored PNG8 import policies are unchanged.
- **Geometry material, R16/STBN:** open `scenes/blue_noise_surface_stbn.ges`
  and change **Frame** on its material. The ordinary Surface graph uses the
  assigned scalar KTX2 and separate **slice** and **lod** inputs on the
  material texture node. It needs a native pool slot and support for
  `R16Unorm`; on a limited tier it shows a missing result rather than
  a converted frame. [Authoring guide](BLUE_NOISE_SURFACE_SAMPLING.md).
  This does not add arbitrary user-declared bindings to Surface.

## Validation

See [measured acceptance, commands and scope](BLUE_NOISE_ACCEPTANCE.md).

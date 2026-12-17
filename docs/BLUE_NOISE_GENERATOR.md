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

## FFT and measured metrics
Each spatial layer is mean-centered before radix-2 FFT2D, FFT shifted and
displayed as log(1+|F|²/N). Metrics use actual samples:
- Low-frequency energy ratio: sum P(k) for 0<|k|/size<0.1 divided by all
  non-DC power.
- Spectral peak: strongest radial ring center, cycles/pixel.
- Spectral flatness: geometric over arithmetic mean of non-DC P(k).
- Radial deviation: RMS deviation from unit-normalized TargetPower.
- Angular anisotropy: magnitude of the 2nd angular harmonic / total power.
- Histogram uniformity: one minus L1 deviation from 256-bin uniform
  histogram divided by 2N.
- Spatial autocorrelation: nearest-neighbor periodic covariance / variance.
- Temporal correlation: cyclic lag-one covariance / variance across layers.
- Perceptual error: CSF²-weighted power / total power times squared
  amplitude and contrast.
The comparison uses identical amplitude, exposure and display transform
for both candidates.

## Formats and engine integration
Grayscale PNG8/PNG16 are exported losslessly; PNG16 stores network-order
samples. KTX2 uses VK_FORMAT_R8_UNORM (9) or VK_FORMAT_R16_UNORM (70),
a Basic DFD with linear transfer, one level index, tightly packed 2D
or array layers, and eight-byte-aligned image data. KTX2 R16 samples are
little-endian. Both have integer-precise import/export round-trip functions.

The normal texture import and Content Browser recognize KTX2 as a Texture.
The legacy material .gtex converter uses RGBA8/BC and material sampling
can reduce single-channel R16 precision; lossless original PNG/KTX2 is
retained as the source of truth. Full 16-bit material sampling requires
a precision-preserving GPU format and a compatible shader texture binding.
KTX2 array import for existing 2D material previews uses its first slice;
all original array layers remain available in the KTX2 source and generator.

Optional WGSL compute accepts the engine's wgpu Device/Queue for White
and IGN reference generation. Spectral solvers use CPU, maintaining a
working fallback without GPU. No extra persistent renderer resource
manager or per-frame noise compute dispatch is created.

## Validation commands
Run through Local Commander in Debug:

    cargo fmt --all -- --check
    cargo test -p graphon_app --lib blue_noise
    cargo build -p graphon_app

Verify each size 16/32/64/128/256/512 and algorithm, reproducible seed,
FFT/metrics, periodic edges, the STBN array, R8/R16 PNG/KTX2 round trips,
and headless egui at 1280×720 and 3840×2160.
Only report timings and hardware GPU results if measured.

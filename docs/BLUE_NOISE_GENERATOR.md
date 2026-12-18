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

Generation defaults to CPU; select Use GPU compute for a hardware run.
The editor supplies its existing wgpu Device/Queue to an asynchronous
generator job. White and IGN reference generation use direct compute.
Optimized, Perceptual, Multiscale, Anisotropic and STBN can run global
radix-2 Fourier projection on the GPU. Sampling, sparse swaps, exact rank
redistribution and STBN slice regularization remain on the CPU. Classic
and Void-and-Cluster have CPU rank solvers. No compute runs until Generate
or Compare. Per-job FFT scratch, GPU buffers and bind groups are reused
across projection sweeps; each sweep still requires a host transfer for
rank redistribution. Small textures do not necessarily benefit.

## Validation

See [measured acceptance, commands and scope](BLUE_NOISE_ACCEPTANCE.md).

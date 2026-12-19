# GrassGA atlas quality

Run at repository root (Debug):

```powershell
cargo run --locked -j 1 -p graphon_app --bin grassga_quality_probe
```

The default source is the straight-alpha 8-bit RGBA atlas `assets/Grass/Grass_export_Color.png` (2048 × 1024, SHA-256 `A0A9BDD911F65DDCF9CDBA3E5E7097448AB8EFD6140377D3E6844E57E43CC5C7`). RGB is interpreted as sRGB; alpha is linear UNORM8. Pass alternate input/output as positional arguments. The CSV output is written after all formats complete.

**Reference.** All three variants receive the same production reference mip chain, derived from uncompressed input. Transparent RGB is edge-filled, mip filtering uses area-weighted premultiplied linear colour, and coverage correction is applied independently to alpha at each mip. Mip 0 uses source alpha; cutoff 0.25 means bytes 64–255 pass. At coarse resolutions, actual reference coverage is reported rather than forcing fractional texels to pass. Each mip is compared to its own uncompressed reference, not to an upsampled base.

**Formats.** BC7 is an explicit production BC7 sRGB encode of this atlas, not a file already compressed with unknown parameters. GrassGA12 reconstructs R/B from BC1 sRGB and G/A from BC5 linear UNORM; GrassGA24 reconstructs R/B/A from a BC7 primary that retains the control block unless an alternate makes R/B/A strictly better without a regression and replaces G with linear R16 UNORM. The probe checks every GA24 texel: R/B/A (for every texel, including transparent padding) must lie between source and decoded BC7. This guarantees zero new cutout errors; CSV counts BC7 primary blocks that differ from control. Linear green must be within `0.5/65535 + 1e-7` of the floating reference.

**Reading `atlas-quality.csv`.** RGB-channel errors are linear-light sample-domain errors on a scale of 0–1, not errors in display codes. Green comes from the floating decoded plane, never the 8-bit preview. Red/blue use the sRGB transfer function. Visible colour uses only reference texels passing the cutoff; subdividing these into interior and edge does not drop false-negative texels. Interior = visible with four visible cardinal neighbours (coordinate clamping at the atlas boundary); edge = remaining visible texels. Combined RB/RGB RMSE pools channel-wise squared errors. Alpha MAE/RMSE/max use all texels. Tiny or empty subregions give blank undefined values, not fictitious zero error.

- `fn`: reference passes, decoded fails; `fp`: reference fails, decoded passes.
- `delta_coverage_pp`: 100 × (FP − FN) / mip area, in percentage points; `mismatch_pct`: 100 × (FP + FN) / mip area. Offset errors may cancel in net coverage.
- `delta_covered_rel_pct`, `fn_rel_to_ref_pass_pct`, `fp_rel_to_ref_pass_pct` normalize to **reference-covered** texels, not the entire atlas. These can be large for sparse mips and are undefined for a completely discarded reference.
- `ALL` pools raw counts and squared errors across mip texels before normalization. It is not a mean over levels or a camera-weighted visual metric.
- These are production CPU codec measurements on decoded texels. Hardware sample readback and rendered fixed-camera A/B are separate checks. Mip texel coverage is not rasterized, filtered silhouette coverage.

## Measured result on the shipped grass atlas

**Mip 0.** Reference cutout passes 153185 of 2097152 texels (7.30443%).

| Format | Visible G RMSE | Interior G RMSE | Visible RB RMSE | Visible RGB RMSE | All-texel alpha RMSE | FN/FP | Δcoverage (pp) | Δcovered relative (%) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| BC7 | 0.005144686 | 0.005245764 | 0.004574 | 0.004772 | 0.009988 | 1316/2156 | 0.040054 | 0.5484 |
| GrassGA12 | 0.001996947 | 0.002094044 | 0.008132 | 0.006739 | 0.008997 | 1287/2340 | 0.050211 | 0.6874 |
| GrassGA24 | 0.000004524 | 0.000004560 | 0.004574 | 0.003735 | 0.009974 | 1316/2156 | 0.040054 | 0.5484 |

**All 12 mips, pooled by texel.**

| Format | Visible G RMSE | Interior G RMSE | Visible RB RMSE | Visible RGB RMSE | All-texel alpha RMSE | FN/FP | Δcoverage (pp) | Δcovered relative (%) |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| BC7 | 0.005216008 | 0.005231987 | 0.004723 | 0.004893 | 0.010579 | 3095/3188 | 0.003326 | 0.0455 |
| GrassGA12 | 0.002183792 | 0.002146150 | 0.008925 | 0.007396 | 0.008670 | 2008/3127 | 0.040019 | 0.5478 |
| GrassGA24 | 0.000004493 | 0.000004538 | 0.004723 | 0.003856 | 0.010566 | 3095/3188 | 0.003326 | 0.0455 |

GrassGA24 selected 4396/131072 non-control BC7 blocks at mip 0; 5480/174765 over the full chain. Every R/B/A component stayed between control and reference on **all** atlas texels; linear G stayed within half an R16 step plus float slack. At mip 10 (2×1) the reference cutout is empty; a relative coverage or visible RGB statistic there has no denominator. See the CSV for individual mip results and raw counts.

**Trade-off on this atlas.** Against BC7 over the full chain, GA12 lowers visible green RMSE 2.39× and alpha RMSE 18.0%, but visible R/B RMSE rises 89.0% and RGB RMSE rises 51.1%. Across mips, cutout disagreements decline from 6,283 to 5,135; at mip 0 alone they rise from 3,472 to 3,627. GA24 lowers visible green RMSE about 1,161× and RGB RMSE 21.2%; its alpha RMSE is 0.12% lower and this **does not** change the number of cutout errors. No universal image-quality claim is implied. Measured offline codec+analysis invocation: 3.842 seconds, exit 0; this is not GPU frame time.

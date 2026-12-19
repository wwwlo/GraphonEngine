# GrassGA foliage albedo

GrassGA12 and GrassGA24 are opt-in **pairs** of ordinary filterable 2D GPU images, not new GPU block formats. Existing assets, material UIDs, and the saved `test_terrain` scene are unchanged.

| Packing | Primary | Companion | Nominal texture bits/texel |
|---|---|---|---:|
| GrassGA12 | BC1 sRGB, opaque R/B | BC5 UNORM (linear green, linear alpha) | 12 |
| GrassGA24 | BC7 sRGB, optimized R/B/A | R16 UNORM linear green | 24 |
| Comparison | BC7 sRGB, original RGBA | none | 8 |

## Try the original SpeedTree atlas

1. From the repository run `powershell -File scripts/cook_grass_ga_examples.ps1`. This builds the Debug cooker and writes the two derived `.ggrass` files next to `assets/Grass/Grass_export_Color.png`. Regenerate after changing the PNG or cutoff. The binary outputs are intentionally ignored by Git.
2. In a copy of `test_terrain`, assign `assets/Grass/GrassGA12.gmat` or `GrassGA24.gmat` in place of `Grass_export_Mat.gmat` on the same grass prototype. Each graph changes only the paths of its two original color samples; the material texture points to that exact same asset. The normal map, trilinear clamp, 16x anisotropy, separate alpha mip bias, forward + hashed alpha and cutoff 0.25 stay unchanged.
3. For your own asset: `grass_ga_cook source.png output.ggrass 12 0.25` (or `24`). Start from **uncompressed** straight-alpha sRGB, not another runtime BC image. Use the same cutoff on the material. The base dimensions must be multiples of four; a complete mip pyramid including sub-block tails is written.
4. Use the cooked asset as a material/Surface **color** texture. Use the same cooked asset for mask/alpha samples (read .a); do not assign either physical plane as an independent normal/data map. Package the generated `.ggrass` file with your build.

The source is interpreted as sRGB RGB and linear alpha. Fully transparent texels receive edge padding from nearby visible texels; mip filtering uses alpha-weighted linear light, with area weights at odd dimensions. Coverage is matched as closely as UNORM8 and the number of texels permit at the chosen cutoff; a 1x1 mip cannot represent intermediate coverage. This is coverage at **one fixed threshold**, not a guarantee of matching every stochastic/dithered alpha test. GA24 starts with the identical BC7 control block and tries another encoding with G removed. An alternate is used only if every R, B and alpha texel moves toward or stays at the source without crossing it, and at least one visible R/B or alpha improves. Ties keep the original control block. This cannot increase false positives/negatives at any cutoff for individual texels; filtered silhouette quality is checked separately. Encoding 8-bit source green into R16 does not create missing source precision. GA12 uses independent BC4 blocks inside BC5 for green and alpha; its linear G can be less accurate than sRGB BC7 on dark greens. Measure rather than assume a win.

The runtime imports already cooked planes, never recompresses the PNG or decodes blocks in the material shader. Both reads use the original sampling operation, sampler, coordinate and LOD; hardware sRGB conversion is applied only to the primary. A missing, unsupported or nonresident half cannot be substituted with a legacy RGBA material view. GA12 requires native filterable BC1-sRGB + BC5 UNORM, GA24 requires BC7-sRGB + filterable R16 UNORM (device feature). CPU previews and quality measurements are decoded separately and do not constitute a GPU fallback.

Quantitative evidence: [atlas channel, alpha and coverage error](grassga_acceptance/atlas-quality.md) · [same-camera test_terrain GPU, VRAM and image comparison](grassga_acceptance/SCENE.md).

Regression: `cargo test --locked -j 8 -p graphon_app --lib grass_ga -- --test-threads=1` passed **5/5** on the Windows checkout (targeted suite, not a full workspace test). It covers NPOT area/linear-light filtering, transparent borders, validated container readback, R16 quantization, conservative BC7 selection, logical pair merge/retirement, and reopening + hot-reloading the authored Surface graph without mixing plane generations.

### Reproduced authored atlas

Source: `assets/Grass/Grass_export_Color.png`, 2048×1024, SHA-256 `a0a9bdd911f65ddcf9cdba3e5e7097448ab8efd6140377d3e6844e57e43cc5c7`. The unmodified source was cooked with cutoff 0.25 by the Debug CLI; both files have 12 levels. These are **file/payload** sizes, not GPU pool allocation or total device usage.

| File | Encoded texel payload | File (includes header) | SHA-256 |
|---|---:|---:|---|
| `assets/Grass/GrassGA12.ggrass` | 4,194,360 B | 4,194,384 B | `dc8e456ae448189f91749294c599eabcee2059d6924bc0ca4336bf2fca83f0eb` |
| `assets/Grass/GrassGA24.ggrass` | 8,388,646 B | 8,388,670 B | `9ec0c9524f53ffdb4e10dadcff99547930abb0dfd1f3ce92b8808db6d9f1457a` |

### Container

Little endian `GGRASS01`, then four u32 values (layout 12 or 24, width, height, level count). Each mip stores primary then companion bytes, tightly packed with no row pitch. BC tails occupy a complete block; R16 tails occupy exactly two bytes per texel. The loader rejects invalid counts, truncated chains, trailing data and non-aligned bases. Whole-pair reimport replaces both generations together. The nominal table excludes mip tail padding and physical pool allocation granularity; use actual runtime VRAM accounting for comparisons.

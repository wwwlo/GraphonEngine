# Hashed foliage: grass, leaves and temporal AA

## Grass_export_Mat.gmat

`assets/Grass/Grass_export_Mat.gmat` uses `Grass/SpeedTree.gsg` with
`alpha_hashed: true`, `alpha_cutoff: 0.02`, and `fade_distance: 10.0`.
The original graph used the same trilinear texture sample for RGB and alpha.
That left sub-texel alpha details unfiltered, and the old perspective
projection jitter had no effect (it modified a zero matrix coefficient).
This branch fixes the perspective jitter and adds a **separate** alpha
texture sample with an adjustable `alpha_mip_bias` parameter (default 0.75,
range 0..2). RGB and the normal map retain their original sampling.
The modified alpha is used by the same graph in surface and shadow variants.

## Choose a reconstruction mode

- For moving grass/foliage, prefer **TAA enabled** and **Dithering
  Reconstruction disabled** while checking quality. DLAA and SMAA are
  spatial edge filters; neither can accumulate stochastic alpha.
  After the jitter fix, TAA receives true subpixel offsets in perspective.
- The default **Strict Two-Frame Resolve** freezes alpha rank and blends
  only the currently visible stable surface. It **does not** reconstruct
  fractional coverage or hidden leaf layers. Hard silhouettes with that
  mode are expected, not a bug in DLAA.
- If strict reconstruction must be evaluated, enable both
  `full_coverage: true` and `alternate_phases: true` under
  `settings.shadows.dithering`, along with
  `complementary_alpha: true` and `camera_two_frame: true`.
  This costs additional guide replays/filtering and covers only two
  reconstructed mesh layers. It does not provide multilayer transparency.
  Compare image quality and GPU cost against normal TAA before adopting it.

## Manual validation checklist

1. Open a scene containing `Grass_export_Mat.gmat`, start with DLAA off,
   TAA on and Dithering Reconstruction off. Compare static/moving camera,
   close-up grass, mid-distance grass and distant grass.
2. Vary `alpha_mip_bias` through 0, 0.75 and 1.5. Check that the **RGB
   texture stays sharp** while high-frequency alpha coverage smooths out.
   Too much bias broadens thin blades.
3. Check grass shadows, depth prepass and main pass for matching silhouettes.
4. Switch to default strict reconstruction and confirm its known hard
   silhouettes, then compare opt-in full coverage + alternate phases.
5. Test camera orbit, wind, fast motion and disocclusion for history trails.
   Verify GPU timing, not just apparent still-frame sharpness.

## Tests

`cargo test -p graphon_render foliage_jitter_tests` covers both perspective
and orthographic NDC shifts and zero-jitter identity.
Also run `cargo test -p graphon_render`, shader graph validation and a
warm (10+ frames) foliage screenshot/GPU smoke on the target machine.

Current limitation: arbitrary Shader Graph alpha textures still need an
explicit filtered alpha sampling path. These changes do not implement
alpha-to-coverage MSAA or OIT; strict coverage reconstruction is not a
replacement for ordinary TAA on dense foliage.

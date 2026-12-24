# SMAA 1x conformance

The LDR chain stores manually encoded sRGB in non-sRGB render targets (including RGB10A2). Detect edges in these display-space values. Neighborhood blending decodes each contributing texel before the directional fractional interpolation, then encodes once. Unweighted pixels pass through unchanged; debug outputs are raw weights. The previous shader applied sqrt after decoding and encoded that nonlinear result, creating halos even for an artificial constant-color neighborhood. It also swapped own red and blue weights and had a positive instead of negative Y offset in the left search.

The shipped area/search LUTs were checked byte-for-byte against [SMAA v2.8](https://github.com/iryoku/smaa/tree/v2.8). The 66x33 search atlas contains bytes 0,1,2, so the final search correction is 3.25 minus the decoded integer length, not the later packed-atlas scaling. Orthogonal searches are explicitly capped at 32 steps; the diagonal crossing-edge walk matches the v2.8 geometry and is capped at 16. No LUT bytes or user AA settings changed.

## GPU and scene verification

RTX 4070 Ti Vulkan, hardware regression `smaa_linear_neighborhood_direction_and_color_gpu`: old constant (64,80,96) produced (131,145,158), and four directional fixture results all missed their reference. New results: all four (147,128,123) exactly; constant exact; dark sub-threshold fixture zero edges/zero changes; positive staircase 23 edge pixels/14 modified pixels, no overshoot. Renderer suite 1134 passed, 66 ignored, two known demo_glass round-trip failures.

Sponza, 1872x980 saved camera; DLAA/CAS disabled only in copied diagnostics. Depth and G0/G1/G2 byte-identical across old/fixed ON and fixed OFF. Compared to OFF, old SMAA produced 63,041 pixels brighter than the local 3x3 maximum by >3 LSB, fixed 0; fixed SMAA still modifies 100,178 pixels and its direct output never exceeds the source neighborhood by >3 LSB. OFF final image bit-identical before and after. No FPS claim. Official Debug editor startup on Sponza with saved user prefs succeeded and exited cleanly.

Reproduce: `cargo test -p graphon_render --lib smaa_linear_neighborhood_direction_and_color_gpu -- --ignored --nocapture`. Logs, frame comparison, and scene probe source: `target/smaa-acceptance/`.
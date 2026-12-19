# Native scalar texture arrays in a Surface material

Open `assets/scenes/blue_noise_surface_stbn.ges`. The assigned material uses the existing R16 STBN KTX2, with a threshold on the red channel to make the individual masks visible.

1. In a **Surface** graph, add **Образец текстуры (слой)** and choose **Lod**.
2. Assign a scalar KTX2 in the material's albedo/texture field. Leave the node's **layer** input at the default: this selects the logical material texture ID.
3. Connect the independent **slice** input to a scalar parameter (for example **Frame**) or a time-dependent expression. Frames are zero-based. Supply **lod** for the mip to sample. The red output is the raw normalized linear R8/R16 value. The example exposes **Frame**, **Lod**, and **Threshold** as material parameters.
4. Existing graphs without a connected slice still use their original sampling modes/port indices. For an explicit scalar-array sample on a device with no native slot, an unavailable R16 format, an evicted asset or an out-of-range slice, the result is missing/magenta, never a converted 8-bit copy or a different asset's slice.

Physically, pools pack `slices_per_asset` contiguous D2 array planes per logical allocation. The descriptor stores the first plane and its extent; growth/shrink copies every plane at every mip. The lower eight bits of the descriptor's format word are the existing format code (14 = R8Unorm, 15 = R16Unorm); the upper bits encode the number of additional planes. Single-plane descriptors keep the previous byte representation. This is native material sampling, not automatic TAA or volumetric integration.

Targeted checks (Debug):

```
cargo test -p graphon_render --lib material_array_slice
cargo test -p graphon_render --lib material_array_slice -- --ignored --nocapture --test-threads=1
cargo test -p graphon_app --lib blue_noise_surface_ -- --ignored --nocapture --test-threads=1
```

The Surface readback fixture uses two R16 values, 32766 and 32767, with the same R8 representation. A material threshold between the two exposes precision loss in the ordinary 8-bit G-buffer. The test switches the material parameter without changing the graph, checks both slices, checks a mip whose layer values are reversed, then returns to the first slice.

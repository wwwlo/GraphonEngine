# epaint 0.36.2 (GraphonEngine patch)

Source: crates.io `epaint` 0.36.2 (SHA-256 `a0ec0308dc23130fc1a7d4623a8534c2ed069c6dc84e258ee4f3de99615aa1a3`).
Git: https://github.com/emilk/egui/tree/49682f8baa058bf49e011035cfbd6e825f88a5ef/crates/epaint .
The accompanying LICENSE-MIT and LICENSE-APACHE are from that upstream revision.

GE modifications: `src/ordered_geometry.rs`, the opt-in geometry branch in
`src/tessellator.rs`, and the feature-gated module export in `src/lib.rs`.
All shapes still pass through the original clipping and tessellation routines. The
extension needs the exact private atlas disc UVs and scratch state of the frame's
Tessellator, and leaves egui's paint stats and global debug overlays intact.
Keep this patch and its bitwise parity tests together when upgrading egui.

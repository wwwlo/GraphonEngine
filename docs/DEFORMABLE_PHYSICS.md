# Deformable physics — foundation

graphon_deform is a standalone workspace crate; it depends on graphon_gfx, the existing patched wgpu and bytemuck (already locked in the workspace). graphon_physics and graphon_jolt are unchanged. DeformableWorld owns CPU instances and immutable shared assets; handles are monotonic within a world and never reused. GPU state borrows the renderer's device and queue, with allocation on the graphics queue only. No second device or queue submission is created.

Backend selection is configuration only; simulation is not implemented yet. Disabled is the default. Collision, cloth, soft bodies, rods, coupling, debug and GPU execution are reserved modules. Weights remain in vendor/tinynedo and are not embedded into binaries. See THIRD_PARTY_NOTICES.md for release restrictions.

## Stage 3 — GPU ABI

The pinned tinyNeDO revision defines eight aligned uniform records. Rust Pod records and extracted WGSL declarations agree on field offsets and sizes; Node fixtures produced by the original JS packer validate raw bytes and default/custom step packing. StepOptions uses f64 intermediates to match JS Number rounding before writing f32. Stage-specific binding descriptors cover all 33 upstream pipelines, including sparse and empty groups. Storage records include 16-byte vectors, 8-byte index pairs, 48-byte tet inverse matrices, and a 32-byte indirect contact dispatch buffer (VT offset 0, EE offset 16). Empty arrays get at least 16 bytes or one full record; logical counts must remain zero. GPU limits are checked before allocation and layout creation. No solver kernels or dispatch scheduling are enabled yet.

Validation: cargo test -p graphon_deform --offline; explicit gpu_layout_smoke on Windows; clippy with -D warnings. GPU smoke creates layouts and buffers; full shader execution and GPU readback parity remain for later stages. Derived source retains Apache-2.0 attribution.
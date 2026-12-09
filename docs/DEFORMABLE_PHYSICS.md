# Deformable physics — foundation

graphon_deform is a standalone workspace crate; it depends only on graphon_gfx and the existing patched wgpu. graphon_physics and graphon_jolt are unchanged. DeformableWorld owns CPU instances and immutable shared assets; handles are monotonic within a world and never reused. GPU state borrows the renderer's device and queue, with allocation on the graphics queue only. No second device or queue submission is created.

Backend selection is configuration only; simulation is not implemented yet. Disabled is the default. Collision, cloth, soft bodies, rods, coupling, debug and GPU pipelines are reserved modules. Weights remain in vendor/tinynedo and are not embedded into binaries. See THIRD_PARTY_NOTICES.md for release restrictions.

# Stage 22 — GPU deformable rendering integration

The final local-space GPU stream is baked once into an isolated canonical raster vertex buffer. Indices remain shared with the source mesh. All effective mesh consumers use the same positions, normals and tangents. The renderer snapshots the last actually rendered positions on the GPU, resets history on topology changes, and writes per-section opaque motion vectors.

The triangle arena transfers those same packed vertices before BLAS build/refit and TLAS build. The native RT path marks the stream as per-frame dirty and uses the existing ALLOW_UPDATE / PreferUpdate policy. The software scene is refreshed each frame while topology allocations are retained. The two-phase occlusion path derives dynamic bounds from the current BLAS roots; CPU bounds remain fail-open if no valid GPU bounds exist.

The final-stream marker suppresses built-in skin/morph application, raster tessellation and generated surface/glass vertex displacement in the supported templates. The publisher must supply the final vertex mapping and matching index topology. Raw shader programs are rejected rather than silently double-deformed.

## Remaining validation / limitations

- Stage 11 cloth now constructs/drives a persistent Play solver on the render thread and publishes its cage output through this API. Equivalent ownership for soft bodies, rods/hair and Stage 14 topology-changing tearing remains to be completed.
- Arbitrary raw vertex code and custom geometry material passes need a dedicated composition contract. Transparent motion vectors and topology-changing tearing are not covered by the opaque overlay.
- The GPU bounds and native/software RT paths require hardware validation; no benchmark or scene-level visual acceptance is claimed here.
- The implementation uses a GPU packing/transfer pass, not a CPU readback. The RT triangle arena is used only when requested or required for supported occlusion bounds; analytic proxy GI is not a triangle-accurate deformation representation.

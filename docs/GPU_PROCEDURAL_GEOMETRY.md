# GPU Procedural Geometry, Meshlets, and Mesh Shader Backend

## Existing renderer contracts

The canonical Object ABI is 336 bytes in `shaders/objects.wgsl`; GPU procedural Scatter already populates this buffer from stable tiles and deterministic seeds. `foliage_cull.wgsl` owns hierarchical foliage visibility, while `cull.wgsl` owns material/mesh LOD selection, compaction and indexed indirect draws. New work must consume these facilities rather than create a competing Object database, draw index namespace, or CPU candidate list.

The built-in blade mesh is `MeshId::BLADE` (6) and currently has three immutable tuft LODs. Existing G-Buffer, Forward, prepass, shadow and Shader Graph paths use their canonical material and alpha-test handling. No separate foliage lighting material is allowed.

## New source components (16 December 2026)

- `crates/graphon_render/src/procedural_geometry.rs`: an 80-byte `ProceduralPlant` ABI describing root, quaternion orientation, height, width, curvature, bend stiffness, wind response, material, variant and deterministic seed. No CPU vertex list is part of the descriptor.
- `shaders/procedural_vertex_pull.wgsl`: pure analytical vertex reconstruction from `ProceduralPlant`, `vertex_index`, time, wind direction and camera. Supports a blade, five-blade clump, simple leaf and billboard vertex topology. `MeshVariant` is deliberately routed to the existing mesh pipeline. Both current and previous vertices use the same function with separate timestamps.
- `build_meshlets`: import-time topology subdivision, capped at 64 local vertex IDs and 124 triangles per meshlet, with material/LOD separation, conservative bounding sphere, optional normal cone, and indexed references to **existing** vertex attributes. Double-sided vegetation disables cone rejection. Bounds include explicit maximum wind displacement.
- `shaders/meshlet_cull.wgsl`: GPU frustum and optional conservative backface-cone culling of GPU-generated (meshlet ID, Object ID) candidates into a GPU compacted list. Uses a Frobenius bound for shear/nonuniform scale, disables cones for reflected/nonorthogonal transforms or close cameras, and carries an overflow counter.
- `MeshletGpuCuller`: an optional compute encoder accepting existing canonical Object storage and candidate/output GPU buffers. It refuses to dispatch when an output buffer is too small or hardware workgroup limits would be exceeded. The owner must use existing instanced drawing when that occurs.
- `graphon_gfx::Gfx` now records the Vulkan/DX12 adapter's actual `EXPERIMENTAL_MESH_SHADER` support separately from device-enabled features and native pipeline activation. A feature bit alone **never** sets `mesh_shader_path_active=true`. The startup diagnostic includes a machine-readable fallback reason.

## Native backend policy

The vendored `wgpu 30.0.1` provides experimental mesh pipeline and indirect mesh task APIs, with Vulkan/DX12 support subject to driver/adapter features. They are **not** a baseline requirement. Enabling `EXPERIMENTAL_MESH_SHADER` in the device descriptor without all required pass pipelines is forbidden. Default rendering continues to use the standard raster vertex path. Backend diagnostic states must distinguish **adapter advertised**, **device requested/enabled**, and **draw path compiled/validated/active**.

## Completion gates still required

The new decoder and culler are source-level building blocks; they are **not yet wired** into `MeshAsset` GPU upload, Scatter tile generation, `cs_cull_early/late` indirect argument output, renderer material buckets, G-Buffer/Forward/Depth/Shadow/Motion Vectors, or Shader Graph Naga-IR vertex composition. Therefore they do **not** yet constitute a running portable procedural rendering backend, and the native mesh path is not implemented. Existing instanced mesh rendering remains the operative fallback. Do not claim a finished GPU meshlet path or any performance improvement until the following are true:

1. Generate persistent `ProceduralPlant` records in GPU Scatter compute, without host-side full vertex expansion; reuse canonical Object IDs and dirty tile events.
2. Connect `plant_pull_vertex` through the same vertex composition and fragment surface policy used in all five scene passes, including previous-frame time, alpha/depth/shadow parity and dynamic bounds.
3. Produce and consume GPU meshlet work records in the existing cull/indirect pipeline without CPU readback. Validate overflow fail-open, winding, wind displacement, material grouping and LOD transitions.
4. Implement a separate native mesh pipeline only after actual device opt-in and full pass parity on real hardware. Absence of the feature or any pipeline error must preserve normal vegetation rendering.
5. Instrument `procedural_geometry_gpu_ms`, `meshlet_cull_gpu_ms`, `meshlet_visible_count`, `procedural_vertex_count`, `procedural_triangle_count`, `procedural_gpu_memory_bytes`, `geometry_upload_bytes`, `mesh_shader_path_active`, and `mesh_shader_fallback_reason`, using real timestamps/counters rather than estimated numbers.
6. Run Debug unit/integration tests, Naga WGSL validation, Shader Graph tests, hardware smoke, A/B frame captures and p50/p95 CPU/GPU/memory comparisons at identical vegetation density, view, resolution and quality. Use `GRAPHON_HARDWARE_GPU=true`; no Release or unapproved workspace.

Do not commit/push this stage until these acceptance gates have been met. Maintain the non-procedural instanced path for complex mesh variants and older hardware.

### Existing indexed draw range optimization (not a meshlet renderer)

The two-phase camera material compactor may reject an entire rigid stock-PBR
Back range before inserting its instance ID in either indirect list. It builds
a conservative cone from the actual triangle winding and a lower bound on
the actual triangle plane offsets. No duplicate geometry, binding, draw,
CPU visible list, or new pipeline is involved. The first five indirect words
are unchanged; only the late record's previously unused words 5 and 6
hold the cone proof. Early source, count/LOD and both destination offsets are
unchanged. The shader never modifies the shared source membership or the
visibility flags used by other passes. Probes and planar captures continue
to draw using the source membership; shadows use light-space lists.

Proofs are cached by scene serial, mesh generation, LOD and precise index
range. Cold construction examines at most 8,192 triangles per frame and
4,096 per range; oversized ranges or unavailable budget simply skip the
optimization. Positive near-uniform rigid transforms and conventional
perspective/orthographic views are eligible. Double-sided, Front,
mirrored, nonuniform, skinned, morphing, GPU-deforming, tessellated, graph
and procedural draws take the normal path. An inconsistent winding or a
closed mesh with no common normal hemisphere yields no rejection. This does
not split a draw into meshlets, and does not imply a frame-time improvement.

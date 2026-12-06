# Triangle BLAS / TLAS (software GI)

## Runtime switch

The experimental software triangle backend is enabled with
`GRAPHON_TRIANGLE_GI=1` (set before launching the engine). The default
remains the existing proxy BVH. SSR and Webray/path tracing still use the
legacy proxy scene. No hardware ray-query feature is required.

The shared RGB/Directional SH GI transport first marches screen space, then
queries the selected off-screen geometry backend, then samples the sky. A
triangle miss is a real miss; it is **not** retraced against approximate boxes.
SH projection, temporal/spatial accumulation, APV blending, units and output
targets are unchanged.

## Scene representation

- `graphon_render::raytracing` owns the CPU packing and persistent render-thread
  cache; it consumes only `RenderSnapshot`, never the gameplay World.
- A BLAS is built per unique (MeshId, selected LOD, asset generation); the
  validated baked .gem TRIS tree is reused for LOD0, otherwise the existing
  median triangle builder runs. Triangles keep their original primitive IDs.
- The TLAS contains world-space AABBs of instances, including off-screen
  geometry. A sectioned snapshot uses a triangle-index interval for its own
  material, sharing the underlying BLAS with other sections and instances.
- Affine inverse transforms preserve world-ray t (the local direction is not
  renormalized); singular transforms are skipped. Explicit LOD overrides
  are honored, default is LOD0 (independent of camera culling).
- When only instance transforms change, existing TLAS topology is refitted
  bottom-up; topology or degraded bounds cost triggers rebuild. Each BLAS
  has its own persistent allocation. Same-index geometry updates refit
  leaf and parent bounds; a changed topology, degraded SAH proxy cost, or
  periodic renewal rebuilds that BLAS alone. Unrelated allocations are
  retained; freed ranges are reused, with compaction on capacity pressure.
  The GPU upload merges dirty slot ranges; a relocated proxy prefix or
  reallocated buffer requires a full geometry upload.
- The proxy prefix remains byte-compatible with legacy consumers. The
  triangle arena starts after the proxy material table. The packed header
  carries a magic/version, root, size and instance count. Invalid or
  oversized triangle arenas publish a disabled header, retaining proxies.
  The arena uses vec4-aligned slots, with integer metadata encoded by
  f32::from_bits/bitcast rather than numeric float indices. The node format
  contains bounds, leaf payload/count and a forward escape link (the left
  child's escape also identifies the right child). Both GPU traversals
  visit intersected children near-first, pruning by the current closest t.
  The 32-entry stack is bounded by the validated baked depth <= 30 and
  balanced median-generated trees. Structurally invalid/stale baked trees
  (including bounds that exclude vertices or child bounds) are rebuilt.
  Material sections use their own cached bounds for TLAS leaves. BLAS nodes
  carry the minimum and maximum original triangle IDs so section queries
  can reject unrelated subtrees without duplicating mesh storage.

## WGSL contract

`shaders/triangle_query.wgsl` exports Ray (origin, direction, min/max t,
visibility mask), trace_closest, trace_any and trace_surface. TriangleHit
contains distance, stable 64-bit object ID split into two u32, triangle ID,
barycentrics, UV, geometric and shading normals, albedo, emissive, roughness,
metallic, transmission and IOR. The geometry mask sees all eligible base-pass
instances; the shadow mask respects cast_shadows. Ray–AABB and
dominant-axis sheared, shared-edge-consistent triangle intersections
are double-sided and distance-bounded. The f32 implementation does not
claim arbitrary-coordinate exact arithmetic or an f64 fallback.

The ray-hit PBR evaluator uses interpolated vertex color, tangent, UV and
normals, existing material color/data texture arrays (explicit texture LOD),
MR, normal and emissive maps, and alpha cutoff. Rejected alpha intersections
continue traversal, including shadow rays. Hashed alpha uses a fixed
world-space footprint and the existing hash function; it is an approximation
of the rasterizer's derivative-driven footprint. The checker material is
supported. Off-screen diffuse shading uses triangle visibility for direct
sun and point/spot lights, and retains the legacy hemispherical ambient
heuristic.

## Current limitations

This is an opt-in implementation of the software triangle foundation and
its GI integration, not a fully general hardware/Shader Graph ray tracing
pipeline. A bounded Shader Graph register compiler now evaluates supported
surface outputs at ray hits (base color, roughness, metallic, emissive,
alpha). It supports UV/world/local position, vertex color, object factors,
scalar/vector/color constants and resolved parameter pages, static switches,
arithmetic, split/combine, reroutes, and standard color texture sampling
(material/baked layer with repeat, explicit LOD 0). Programs are shared by
resolved material variant and limited to 32 instructions per output.
Unsupported dependencies, raw WGSL, sampler modes, and arbitrary graph
normal/custom-lighting outputs retain the existing PBR fallback per output;
the graph alpha is evaluated in both closest and shadow queries.
Screen-space nodes, multipass materials with no base pass, decal projection
at off-screen hits, transparent transmission/refraction, ray-cone texture
LOD and live skinned/morphed/vertex-displaced geometry are not reproduced.
Skinned/deformed meshes use their source geometry until a shared
deformed-vertex backend is introduced. Camera-dependent raster LOD is not
used for rays. Parallel/GPU BLAS build/refit and improved ray-cone LOD
remain future optimizations. No runtime SH L2 implementation is
introduced here; a future L2 projection can reuse the same trace_gi_ray
contract. Hardware, SSR/PT and editor controls are separate later stages.

## Validation

- `cargo test -p graphon_render --lib raytracing`
- `cargo test -p graphon_render --lib triangle_scene`
- `cargo test -p graphon_render --lib wgsl_shaders_parse`
- `cargo run -p graphon_app --bin directional_sh_trace_smoke` (legacy)
- PowerShell: `$env:GRAPHON_TRIANGLE_GI='1'; cargo run -p graphon_app --bin directional_sh_trace_smoke`
- The smoke includes direct compute query readback over the production
  triangle packer (range, affine transform, object ID, alpha, materials,
  shadow mask, section selection, near-first traversal, shared edges,
  tiny triangles and UV/parameter/alpha graph outputs), followed by real
  rendering tests. CPU tests also cover incremental per-BLAS refit and
  allocation reuse.

The backend remains opt-in: the triangle trace is still slower than proxies.
Sponza, RTX 4070 Ti Vulkan, 1920x1080, 24 samples, divisor 4, one ray,
spatial enabled: proxy trace 0.2121 ms; triangle before section pruning
253.1119 ms; triangle after pruning 4.0173 ms (63x improvement). Total
timed GPU frame: 7.8362 ms proxy vs 10.6627 ms triangle. These are
benchmark timings, not live-editor FPS or a guarantee for other hardware.

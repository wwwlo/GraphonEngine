# Triangle BLAS / TLAS (software GI, SSR and PT)

## Runtime switch

The editor's Rendering settings expose **Ray tracing backend** (Proxy BVH
or Software triangles). The preference is serialized with render settings;
old files default to Proxy. The environment variable
`GRAPHON_TRIANGLE_GI=1` or `0` overrides that selection for automated tests
and comparison. No hardware ray-query feature is required by the renderer.
Backend switches invalidate GI, SSR and PT accumulation keys.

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

## GPU spatial build and deformation

Dynamic instances use an independent BLAS keyed by object identity and mesh.
The CPU retains allocation, a balanced topology template, and conservative
TLAS bounds; it does not need to read GPU results back. Morph position deltas
are applied to the source vertices on the CPU. The compute skinning pass
then applies the current bone palette to positions, normals and tangents.
Skinning and bounds refit are encoded after uploads and before GI consumption.

On an uploaded/rebuilt dynamic BLAS, the GPU computes 30-bit Morton keys
from the posed triangle centroids, sorts by key and original primitive ID,
writes the reordered triangle records, and refits bounds and primitive-ID
intervals. Allocation and topology templates remain CPU-managed. If sort
scratch exceeds device limits, the existing topology and order are retained.
On a pose-only update, just the source vertex range is uploaded; the GPU
skins and refits the existing spatial order. Static baked BLASes are unchanged.
Dynamic section bounds conservatively use the whole posed mesh bounds;
dynamic meshes use LOD0 skin/morph data.

## Ray cones

Ray carries a world-space cone radius and angular spread. GI initializes
them from camera projection and pixel footprint. At a hit, the cone grows
with traveled distance and projects onto the triangle; inverse-transposed
UV gradients account for affine scale and a bounded grazing angle.
Texture dimensions and available mip count determine explicit sample LOD.
Color, MR, normal, emissive and alpha texture fetches use the computed LOD;
standard graph texture nodes also use the hit footprint. Shadow rays inherit
the hit cone. A zero-width, zero-spread ray retains LOD0 sampling.

## SSR and Webray / Path Tracing

SSR fallback uses the triangle scene for off-screen reflection rays and
evaluates the hit material and lighting instead of reprojecting a potentially
unrelated screen pixel. A true triangle miss falls through to the existing
sky/probe fallback. The proxy path is retained for compatibility or an
unavailable arena. Material texture arrays are available in compute bind
groups and refreshed when either array grows.

The PT primary and Webray indirect transport branches use the same surface
and shadow query functions. Triangle hits preserve face orientation for
enter/exit IOR, handle Schlick reflection and total internal reflection,
and propagate the ray cone over bounces. The existing approximate transport
model (diffuse/metal threshold, rough reflection, heuristic ambient) is
not an unbiased reference integrator. The CPU reference RNG no longer
halves its [0,1) output; quantitative CPU/GPU parity remains unverified.

## Dynamic work and optimizations

Skinning dispatches enough 64-thread workgroups to cover every source
vertex instead of one workgroup per mesh. Opaque any-hit shadow queries
return immediately after geometric intersection; textured/alpha-tested
surfaces retain their material-aware test. Untextured hits skip unnecessary
cone/LOD computations. No new frame-rate claim is made without profiling.

The RT geometry debug view (legacy key `gi_proxy`) visualizes the active
backend; triangle mode uses stable object and primitive IDs, geometric
normal and distance shading. It is not a BLAS-node or heat-map overlay.

## Hardware ray-query foundation

`raytracing::hardware` provides feature-gated native indexed triangle BLAS,
shared mesh instances in TLAS, affine transforms, masks and custom indices,
plus TLAS-only rebuild. The separate `ray_query_hardware_smoke` executable
requests the experimental wgpu feature only on a supporting adapter, then
validates real inline hardware ray queries through GPU readback. Unsupported
devices are skipped. The live renderer intentionally retains the software
backend: hardware material/alpha parity, dynamic geometry and integration
into production GI/SSR/PT pipelines are not yet implemented.

## Current limitations

This is an opt-in software backend, not a fully general hardware or
arbitrary Shader Graph ray tracing pipeline. A bounded register compiler
evaluates base color, roughness, metallic, emissive, alpha, tangent-space
normal, custom lighting model and custom diffuse at ray hits.
It supports UV/world/local position, vertex color, object factors, constants,
resolved parameter pages, static switches, arithmetic, split/combine,
reroutes, normal/tangent/view direction, time, sun direction/color,
vector math, and standard color/normal texture sampling.
Programs are shared by resolved material variant and limited to 32
instructions per output. Custom lighting replaces built-in direct/ambient
shading at secondary hits; custom diffuse and emissive are used as supplied.
Unsupported outputs use PBR fallback. Arbitrary function graphs, raw WGSL,
screen-space nodes, derivatives, custom samplers and custom shadow nodes
are not generally supported. The graph alpha is evaluated in closest and
shadow queries.

Graph texture LOD uses the base triangle UV footprint, not derivatives
propagated through arbitrary graph UV expressions. Explicit graph
LOD/gradient/bias modes are not lowered. Hashed-alpha threshold still uses
the fixed world-space hash footprint. Live vertex-graph displacement,
terrain-specific deformation and tessellation are not implemented. Morph
position deltas are CPU-applied to ray geometry; raster morph delivery is
still a separate task, so exact parity is not guaranteed.
The GPU build spatially reorders triangles within a CPU topology template,
not a fully GPU-generated LBVH topology. GPU sort/refit performance on
large animated scenes has not been measured. APV bake still uses its
existing backend, and standalone RT AO, hardware material parity, runtime
SH L2, full BVH visualization and GPU timing/counter diagnostics remain open.


## Validation

- `cargo run -p graphon_app --bin ray_query_hardware_smoke` (Vulkan RTX 4070 Ti: 8/8 PASS)
- `cargo test -p graphon_render --lib raytracing`
- `cargo test -p graphon_render --lib triangle_scene`
- `cargo test -p graphon_render --lib wgsl_shaders_parse`
- `cargo run -p graphon_app --bin directional_sh_trace_smoke` (legacy)
- PowerShell: `$env:GRAPHON_TRIANGLE_GI='1'; cargo run -p graphon_app --bin directional_sh_trace_smoke`
- The smoke includes direct compute query readback over the production
  triangle packer (range, affine transform, object ID, alpha, materials,
  shadow mask, section selection, near-first traversal, shared edges,
  tiny triangles, UV/parameter/alpha graph outputs, graph normals, custom lighting, GPU skinning/refit and cone LOD), followed by real
  rendering tests. CPU tests also cover incremental per-BLAS refit and
  allocation reuse.

The backend remains opt-in: the triangle trace is still slower than proxies.
Sponza, RTX 4070 Ti Vulkan, 1920x1080, 24 samples, divisor 4, one ray,
spatial enabled: proxy trace 0.2121 ms; triangle before section pruning
253.1119 ms; triangle after pruning 4.0173 ms (63x improvement). Total
timed GPU frame: 7.8362 ms proxy vs 10.6627 ms triangle. These are
benchmark timings, not live-editor FPS or a guarantee for other hardware.

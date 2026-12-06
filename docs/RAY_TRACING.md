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
The CPU retains allocation, a fallback topology template, and conservative
TLAS bounds; it does not need to read GPU results back. Sparse morph position
deltas and weights are uploaded; GPU deformation accumulates the deltas before
applying the current bone palette to positions, normals and tangents.
Morph-only meshes use the same path. Raster vertex shaders use sparse inputs
from the same snapshot, including previous-frame weights for motion vectors.
Morph assets use LOD0. GPU deformation and bounds refit precede GI consumption.

On an uploaded/rebuilt dynamic BLAS, the GPU computes 30-bit Morton keys
from the posed triangle centroids, sorts by key and original primitive ID,
writes the reordered triangle records, generates preorder radix splits,
child/escape links, leaf ranges and depths on GPU, and refits bounds and
primitive-ID intervals. The host supplies node capacity and fallback layout;
static baked BLAS and TLAS still use CPU construction. If sort scratch exceeds
device limits, the existing topology and order are retained.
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
normal and distance shading. Debug modes rt_tlas_heat, rt_blas_heat and
rt_triangle_heat show actual primary-ray traversal counts on a log scale.
rt_tlas_bounds and rt_blas_bounds ray-cast the real node-box edges. The
profiler CSV adds nine rt_* counters for arena size, active instances, BLAS,
node/triangle counts, geometry uploads and submitted build/refit jobs.

## APV and RTAO

APV bake packs the shared BLAS format, optionally GPU-reorders and builds
its radix topology, and uses the shared bounded triangle intersection.
Original primitive IDs index bake albedo/emissive data; point light
occlusion is limited to the light distance. Bake remains static world-space
geometry with a separate material table and CPU probe relocation.

With Software triangles selected, GRAPHON_RTAO=1 uses four cosine
hemisphere visibility rays per pixel in the existing GTAO output/filter
path. SSAO must be enabled. Unavailable triangle arenas fall back to GTAO.
This opt-in path is not a performance claim.

## Hardware ray-query foundation

`raytracing::hardware` provides feature-gated native indexed triangle BLAS,
shared mesh instances in TLAS, affine transforms, masks and custom indices,
plus TLAS-only refit or rebuild. The separate `ray_query_hardware_smoke` executable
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
Programs are shared by resolved material variant. See Stage 6 for the
current instruction budget and register allocator. Custom lighting replaces built-in direct/ambient
shading at secondary hits; custom diffuse and emissive are used as supplied.
Unsupported outputs use PBR fallback. Numeric function graphs are supported
as described in Stage 6; arbitrary function graphs, raw WGSL,
screen-space nodes, derivatives, custom samplers and custom shadow nodes
are not generally supported. The graph alpha is evaluated in closest and
shadow queries.

Graph texture LOD uses the base triangle UV footprint, not derivatives
propagated through arbitrary graph UV expressions. Explicit graph
LOD/gradient/bias modes are supported as described in Stage 6. Hashed-alpha threshold still uses
the fixed world-space hash footprint. Live vertex-graph displacement and GPU tessellation support are described
in Stages 3–5; terrain-specific deformation still requires parity testing.
Morph targets contain position deltas only; arbitrary custom vertex
shaders and every specialized raster pass are not guaranteed to match.
GPU topology generation applies to dynamic BLAS rebuilds and APV, while
allocation, fallback layout and runtime TLAS construction remain CPU-side.
Large-scene GPU sort/refit performance has not been measured.
Native hardware integration/material parity, runtime SH L2 and separate
GPU timing for all RT maintenance passes remain open.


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

## Stage 3: GPU-owned software BLAS/TLAS topology

Opt in with `GRAPHON_GPU_BVH=1` and the Software triangles backend. In this
mode the CPU arena contains source vertices, original primitive-ID records,
reserved node slots and instance/material data, **not** a built fallback
hierarchy. Node capacity for a BLAS is derived from the triangle count with
up to four primitives per leaf. A newly allocated or relocated tree is
unconditionally built on the GPU before any consumer. Legacy CPU topology
remains available with `GRAPHON_GPU_BVH=0`; changing the owner invalidates the
scene cache.

Build order:
1. Upload only changed source ranges; GPU morph, skin and raster tessellation
   transfer finish before the BLAS work.
2. Refit existing dirty BLASes with compatible index topology. Compute a
   normalized sum of actual node surface areas on the GPU. A persistent
   per-tree baseline and refit counter select Morton rebuild when cost
   exceeds 1.5 times baseline or after 64 refits. New allocations force a build.
3. The GPU writes indirect workgroup counts (zero for a healthy refit).
   Load actual posed triangle AABBs, reduce root bounds, calculate Morton
   keys, sort, scatter primitive records, emit preorder nodes and finalize
   parent bounds and primitive ID intervals. Scratch is retained and reused
   by the builder. The sorting backend is described in Stage 7.
4. Compute TLAS leaves from the posed BLAS, pruning section primitive-ID
   intervals and scanning partially covered leaves. Transform exact local
   section bounds into conservative world AABBs with a small outward pad.
   GPU refit of existing TLAS topology is used when instance layout and
   storage are unchanged; GPU quality evaluation selects a rebuild with the
   same policy. Instance layout changes, relocated arena and first use force
   rebuild. Tail uploads preserve reusable TLAS nodes and quality metadata.

The GPU-owned path does not map/read back the hierarchy or quality data on
the CPU. The CPU still validates geometry and deformation inputs, tracks asset
generation and dirty upload ranges, manages logical arena slots and physical
buffers, and submits candidate descriptors/individual build stages. There is
not yet a fully GPU-resident scene allocator, global dirty-list prefix-sum
compaction, or batched multi-tree build. A single workgroup reduces each
tree's bounds. The diagnostic `rt_build_jobs` counts submitted candidates,
not the number of GPU rebuild decisions. Very large scene scaling and
cross-vendor performance remain to be measured; the GPU mode stays opt-in.
If the raw scene/scratch cannot fit adapter limits the renderer does not
publish a partial triangle arena and falls back to proxy tracing.

GPU regression tests independently verify every node/escape link, primitive
coverage, exact local posed bounds, transformed section bounds, healthy
refit skipping, forced quality/periodic renewal, and TLAS motion. The test
fixtures read back GPU state only for verification; the runtime does not.

```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','bvh','fixtures','gpu','native-gpu','lifecycle','native-lifecycle','software','proxy')
```

## Morph normal/tangent channels

The optional MRPH extension NT01 stores sparse normal and tangent deltas
alongside position deltas. glTF import preserves all three channels. CPU
reference application, triangle deformation compute and raster vertex
shaders consume weighted deltas before skinning. The base tangent handedness
is retained. Existing position-only MRPH files remain readable. The GEM
round-trip and RT query fixtures cover the added channels. GPU/compile
validation is pending; arbitrary custom vertex code and tessellation are
not addressed by the morph channel extension.

## BVH GPU timestamps

The profiler's GPU toggle also records RT preparation regions in the
shared frame timestamp query set. CSV columns rt_deform_gpu_ms,
rt_blas_build_gpu_ms, rt_blas_refit_gpu_ms and rt_tlas_build_gpu_ms
contain the last completed readback. BLAS refit sums both the initial
and post-build refit regions. CPU preparation timings remain separate.
No timestamps are issued without TIMESTAMP_QUERY or with profiling off.
These are delayed samples, not current-frame synchronization points.
GPU validation is pending.

## Experimental RT tessellation and texture displacement

With Software triangles and `GRAPHON_RT_TESS=1`, RT uses the exact
effective GPU tessellation vertex buffer selected by the rasterizer,
including its proximity-dependent second stage. The CPU creates a flat
subdivision only to reserve the BLAS topology; its section primitive ranges
are multiplied by the effective factor squared. Conservative TLAS bounds
include the displacement amplitude. GPU transfer repacks the raster vertex
layout, then the existing BLAS refit/build runs before the first consumer.
Pending/dynamic raster tessellation dispatches run in the upload encoder
and the regular tessellation stage does not repeat them. Cached static
geometry is reused; dynamic and active second-stage output changes refresh
the RT scene. The path follows existing raster eligibility (built-in PBR,
no skin or morph targets) and RT LOD0 selection. Arbitrary vertex shader
and Shader Graph displacement are not yet supported. Allocation failure
uses the existing proxy fallback. Compile and GPU validation are pending.

## Experimental live hardware queries

Set `GRAPHON_HARDWARE_RT=1` before starting the application, and select
Software triangles (or `GRAPHON_TRIANGLE_GI=1`). The flag requests
wgpu's experimental ray-query feature at device creation; if the request
fails or the adapter lacks support, the application requests its ordinary
software-capable device. Native RT uses the graphics queue, not the
experimental dedicated compute queue. On a native device, an extra query
bind group is attached to GI trace (RGB and SH), SSR fallback, PT and RTAO.
The debug BVH overlays and traversal counters still describe the software BVH.

Each section receives a native BLAS with the same posed/tessellated positions
copied from the triangle arena after deformation. A primitive map preserves
original IDs independent of GPU Morton ordering. Non-opaque native candidates
are tested by the same material/alpha evaluator as software intersections;
committed hits use its PBR, texture, ray cone and supported graph outputs.
Unsupported graph operations retain the existing per-output fallback. Native
AS use the incremental native cache described in Stage 4 below.
Invalid/oversized plans disable native
queries for the entire scene, leaving software triangle traversal available.
This tessellation path is separate from the generated Surface graph vertex displacement in Stage 5; raw WGSL parity is not guaranteed.
APV offline bake remains on the shared software triangle builder.

New native shader validation and a native device option in the directional
SH smoke are included. Run in PowerShell:

```powershell
$env:GRAPHON_TRIANGLE_GI='1'
$env:GRAPHON_HARDWARE_RT='1'
cargo test -p graphon_render --lib wgsl_shaders_parse
cargo run -p graphon_app --bin directional_sh_trace_smoke
```

Live native integration is covered by the Stage 1 regression matrix below.

## Stage 1: GPU regression matrix (Windows)

Run from the repository root in PowerShell:

```powershell
.\scripts\validate_rt.ps1
# Run only selected cases:
.\scripts\validate_rt.ps1 -Cases @('gpu','native-gpu','fixtures')
```

The runner builds current Debug binaries, isolates RT environment flags,
requires nonzero test counts and explicit completion markers, and records
exit codes, timeouts, stdout and stderr under `artifacts/rt-validation/`.
The default timeout is 600 seconds per check. Hardware is required for the
native cases; the standalone hardware-query skip is only accepted when
`-AllowHardwareSkip` is explicitly supplied.

| Case | Coverage |
| --- | --- |
| cpu | raytracing, triangle_scene, WGSL parse tests |
| fixtures | numeric software triangle query, SH and proxy GPU fixtures |
| hardware-query | standalone native BLAS/TLAS queries |
| proxy / software | production render passes with proxy / triangle traversal |
| gpu | software traversal, GPU static/TLAS build and raster tessellation transfer |
| native / native-gpu | native queries, with and without GPU BVH build and tessellation |
| lifecycle / native-lifecycle | focused runtime scene/cache/tessellation regression |

The triangle integration cases check that geometry is active, and native
cases require the native instance count to match the triangle scene rather
than silently accepting a fallback. The lifecycle regression checks no
repeated uploads/builds on unchanged frames, transformed ray hits, repeated
scene removal/restoration, backend transitions and signed displacement
with a 3x tessellation factor. Debug BVH overlays still use software traversal.

The legacy single-command-buffer render API submits its optional GPU
preparation buffer before returning the scene buffer; batched rendering
retains ordered submission. Native disable replaces the old TLAS and
releases retained BLAS geometry. Tessellation groups are built before
RT dispatch and invalidated when their parameter buffer grows.

Validation is scoped to the tested adapter/driver and scene fixtures.
It is not a representative large-scene benchmark or a VRAM leak measurement.
Offline APV baking, exact hardware/software image parity, arbitrary graph
vertex displacement and layered material parity require separate coverage.

## Stage 2: RT pipeline compilation

The production GI RGB/SH, SSR fallback, PT and GTAO/RTAO trace entry points
use device-local lazy pipeline variants. Proxy/screen-space variants keep the
same shader ABI but substitute a small non-traversing implementation for the
triangle material evaluator and traversal. The ordinary GTAO variant never
compiles RTAO when it is off. GI off/APV-only uses the lightweight variant;
explicit BVH debug views still use the triangle implementation.

The shader module is shared by the entry points of each shader family.
A pipeline is compiled once per variant with a thread-safe OnceLock, retained
in FrameResources across resize and SH disable/re-enable. Pipeline selection
is based on the snapshot/actual pass requirements; a cold first use waits for
the correct pipeline, never silently substitutes a lower-quality renderer.

On Vulkan devices that expose PIPELINE_CACHE, Graphon requests the optional
feature and passes the cache to the lazy compute/render pipeline descriptors.
Cache files are segregated by expanded WGSL hash (including imports and native
query source), adapter, driver, features and engine version. Consequently a
source change invalidates only the affected shader family/variant. Files are
size-bounded, checksum-checked and atomically replaced. The driver validates
its opaque cache format and may ignore entries. Windows stores generated
data under %LOCALAPPDATA%/GraphonEngine/rt-cache-v1, not in the project or
distributed assets. The cache directory must be trusted; the checksum detects
accidental corruption, not malicious tampering.

| Environment variable | Behavior |
| --- | --- |
| GRAPHON_RT_CACHE=0 | Disable application-managed persistent cache |
| GRAPHON_RT_ASYNC=0 | Compile requested variants synchronously on first use |
| GRAPHON_RT_PREWARM=proxy | Explicitly prewarm the lightweight variants at startup |
| GRAPHON_RT_PREWARM=triangles (or 1) | Explicitly prewarm triangle variants |
| GRAPHON_RT_PREWARM=all | Explicitly prewarm both variants |

By default, the renderer queues active expensive triangle variants on workers
before scene preparation. Disabled RT functions do not prewarm expensive
variants. Explicit prewarming may intentionally compile otherwise inactive
passes. The worker and first-use path share the same OnceLock. Prewarming is
not a guarantee that a cold first frame will be nonblocking.

For profiling and regression tests (PowerShell):

```powershell
$env:RUST_LOG = 'warn,graphon_render::resources::ray_pipeline=info,graphon_render::resources::ray_cache=info'
.\scripts\validate_rt.ps1 -Cases @('cpu','pipelines','native-pipelines','proxy','gpu','native-gpu')
```

The focused pipeline fixture checks zero initialized RT pipelines immediately
after renderer creation, zero triangle pipelines with GI/SSR/PT/RTAO disabled,
SH compilation on demand, reuse after changing GI resolution and toggling SH,
and explicit asynchronous prewarming. CPU tests check proxy WGSL validation,
one compilation across concurrent first-use/prewarm, and corrupt cache envelope
rejection. Logs contain source hashes, cache load/miss/save and CPU pipeline
creation time in milliseconds. These timings include cache I/O and are not GPU
execution timings; driver-managed cache state affects wall-clock results.

## Stage 4: Incremental native acceleration structures

The live hardware scene retains native BLAS/index buffers by
`(MeshId, selected LOD, optional posed object ID, section primitive interval)`.
Multiple sections of a source share one persistent posed vertex buffer;
multiple instances of a section reference the same native BLAS.
The CPU build plan is reused for transform, material and mask-only edits:
no triangle enumeration, vertex transfer, primitive-map upload or BLAS
creation is needed in that case.

| Change | Native work |
| --- | --- |
| Unchanged frame | None |
| Instance transform or shadow mask | TLAS build only |
| PBR/graph material factors | Shared software material arena update only |
| Instance addition/removal using existing section | TLAS and primitive map update |
| Skin/morph pose or vertex data change | Copy affected posed positions, refit compatible BLAS and TLAS or rebuild |
| Tessellation/displacement | Refresh affected posed vertices when RT tessellation is prepared; refit compatible BLAS or rebuild |
| Index topology/count/section range change | Create affected section BLAS/index buffer; reuse compatible vertex buffers |
| Last instance of a section removed | Retire section BLAS; retire vertex buffer when no section uses it |
| Backend disable, empty/unsupported scene | Masked dummy TLAS and zero map header; release scene BLAS/vertex caches |

The primitive map is independent of GPU Morton ordering and remains indexed
by original primitive IDs. Arena relocation regenerates its relative
pointers but does not force native vertex transfer when the source
generation is unchanged. The map buffer grows only as needed and is reused
between frames. wgpu retains submitted resources until completion;
the renderer does not explicitly destroy an in-flight BLAS. Aborted frames
invalidate the native cache so an unsubmitted build cannot be reused.

**Native acceleration-structure updates:** Graphon patches the vendored
wgpu-core to select the HAL `Update` mode for compatible BLAS/TLAS builds
created with `ALLOW_UPDATE | PreferUpdate`. First builds, changed geometry
descriptors, mutable index buffers, changed immutable index buffers, changes
to active TLAS instance references/count/order, and unknown raw-HAL histories
use full Build. Refit is in-place and uses the driver's update scratch size.
After 32 consecutive refits, a full rebuild limits traversal degradation.
The submission-local history is validated in queue order and published only
after successful HAL submission; abandoned commands cannot establish a build.
The native vertex transfer keeps invalid non-finite positions finite because
Vulkan UPDATE cannot change active/inactive triangle status.

A per-device, per-queue scratch pool reuses GPU buffers only after the
lifetime tracker retires their submissions (or an encoder is discarded).
Idle retention is bounded to eight buffers / 256 MiB per queue; oversized
temporary allocations remain uncached. Scratch allocations and reuse and
submitted updates can be inspected with `RUST_LOG=wgpu_core::rt_refit=debug`.
Hardware remains opt-in via `GRAPHON_HARDWARE_RT=1`.
Tessellated sources are conservatively refreshed on RT scene preparation;
the entire tessellation input change-detection problem is separate.

`PrepBreakdown::native_rt` reports per-preparation BLAS creates, in-place
update requests (including refits), reuse and retirements, vertex transfers/bytes, TLAS update requests, map
upload bytes/reallocations, CPU plan rebuilds and live cache sizes. These
are operation counts, not measured GPU timings. Unchanged frames report
zero work (and retain cache size counts).

The native lifecycle smoke checks transform-only and material-only
updates, masks, instance sharing, same-topology vertex updates, changed
indices with identical counts, independent skin/morph updates, shared
section vertex buffers, retirement and tessellation displacement.

```powershell
.\scripts\validate_rt.ps1 -Cases @('native-lifecycle','native-cpu-lifecycle','hardware-query','native-gpu','native','lifecycle')
```

## Stage 5: Shader Graph vertex displacement

Generated Surface Shader Graphs with a VertexOutput execute the same vertex
WGSL block after morph/skinning and before BLAS/TLAS construction. The shader
receives the frame uniform, packed object record, graph parameter page and
supported material texture/sampler resources. Function graph names and
resources are resolved by the same code generator as rasterization.
Generated Glass vertex programs are supported for static meshes only.
This does not change ray-hit Glass material semantics.

The software RT arena stores resulting positions, normals and tangents;
hardware BLAS transfer reads those positions. Deformations are keyed by
object and section, and static displaced meshes use the frame-selected LOD.
The GPU BVH builder is required for exact post-deformation triangle bounds.
Unsupported vertex programs retain their original source triangles and log
a warning instead of disabling unrelated triangle instances.

The pipeline cache hashes the graph variant, parameter page and packed
object record; unchanged inputs can reuse a deformed BLAS. Programs reading
frame, texture or other mutable resources still refresh conservatively per
prepared frame. This is CPU-side invalidation, not GPU dirty tracking.

Experimental shared raster/RT path: set `GRAPHON_SHARED_DEFORM=1` before
starting the renderer with Triangle RT active. A versioned per-instance
lookup table follows the existing triangle arena payload. Compatible
generated Surface/Glass vertex passes (including forward and shadow)
read current positions/normals/tangents directly from that arena. Missing
entries and LOD mismatches retain the original vertex shader path. Buffer
growth rebinds raster consumers. When no ray consumer is scheduled, the
table is invalidated and raster deformation continues normally.
The flag is off by default pending GPU validation. Only enabled processes
add the read-only vertex-stage storage binding. Startup on lower-limit
adapters still requires regression testing.

The experimental path retains GPU vertex history for compatible
object/section/LOD identities and asset generations. On changed frames,
the previous local vertex positions are restored after the map and current
vertices are copied to the persistent history buffer after deformation.
Unchanged frames use current positions as previous without a copy.
Deferred and forward velocity use the previous evaluated positions where
available; new objects, topology/LOD changes, scene resets and exhausted
memory budgets fall back to current positions. There is no GPU readback.

Diagnostics: `RaySceneStats.displaced_instances`,
`shared_vertex_instances`, `shared_history_instances` and
`unsupported_vertex_instances`.

Optional `GRAPHON_DEFORM_REBUILD_FRAME=1` (with shared deformation enabled)
rebuilds un-authored normals/tangents after displacement on the GPU using
cached indexed adjacency and UVs. It preserves explicit graph outputs,
vertex splits and source tangent handedness, and handles degenerate faces
and UVs conservatively. This is a geometric reconstruction, not an exact
MikkTSpace bake; it requires GPU visual validation.

Remaining limitations: exact animated velocity requires the experimental
shared path (the non-shared skinned mesh path carries the current offset
into its previous pose); automatic normal/tangent reconstruction is opt-in; no arbitrary raw WGSL
or MaterialPass vertex contract; no combined per-instance Shader Graph
tessellation and skin/morph pipeline; no exact displaced raster culling
bounds or offline APV bake parity. Raster culling bypass remains a
conservative correctness fallback for arbitrary offsets.

Validation commands (new cases must be run on a GPU-equipped machine):
```powershell
.\scripts\validate_rt.ps1 -Cases cpu,shared-deform,native-shared-deform,shared-deform-frame,native-shared-deform-frame
```
The lifecycle fixture covers Time displacement vs rigid translation,
static cache reuse, a parameter-only edit, unsupported program isolation,
shared-map publication and backend switches. The shared path is experimental;
these additions require a fresh build and validation, not reuse of the
previous stage's smoke results.

## Stage 6: Expanded ray-hit Shader Graph compiler

The common software/native ray-hit material interpreter uses last-use
register allocation rather than one private register per instruction.
A program can contain up to 512 instructions per output, with 32 simultaneously
live registers and a bounded compiler recursion depth (256). Excess pressure,
cycles and unsupported dependencies fall back per output, not by executing
invalid bytecode. Function calls to numeric `.gsf` graphs are inlined with
typed float/vector arguments and results, with recursion rejection. The
existing flatten/repeat lowering remains in use.

Supported additions include trigonometric/exponential/logarithmic math,
rounding, modulo, step/smoothstep, length/distance, reflection/refraction
vector math, integer/scalar/bool material parameters, static/enum switches,
float/vector named constants, project globals, texture parameter pages and
their UV tiling/offset. Material array samples support explicit LOD, Bias
relative to the ray-cone LOD, and explicit Gradient (textureSampleGrad).
Standard/Bias still use the base triangle footprint rather than arbitrary
UV-expression derivatives. The default sampler is supported; custom sampler
presets and unsupported resource bindings do not silently substitute a
different shader.

The CPU cache retains active compiled material variants across RT scene
preparations using graph identity, resolved parameter page, static variant
and custom layout. The shader evaluates the graph outputs using one
interpreter call site rather than duplicating the instruction switch for
each output. The same ray-hit shading is used by native and software RT.
RaySceneStats includes material_compiled_variants and
material_unsupported_outputs; unsupported port masks are logged once when
an active variant is compiled.

The existing base color, roughness, metallic, emissive, alpha, normal,
custom lighting mode and custom diffuse outputs are supported. Connected
translucency/subsurface weight/color/radius/thickness ports are explicitly
reported as unsupported until ray transport consumes them. Arbitrary raw
WGSL / CustomExpr, arbitrary resource/function pin types, screen-space nodes,
custom shadow logic, full physically based SSS, layered BRDFs and material
pass graph parity are not claimed. Existing material transmission/IOR
factors remain in the ray-hit record, not general graph-driven BSDFs.

The numeric triangle fixture includes a chain of 80 OneMinus operations,
a float-vector function call, a static parameter preceding dynamic
parameters, texture parameter UV transforms, and deliberately different
mip colors for explicit LOD, Gradient and Bias. CPU tests cover last-use
register allocation, repeated operands and excess register pressure.

```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','fixtures','hardware-query','native-lifecycle','native-cpu-lifecycle','lifecycle','gpu','native-gpu','software','native','proxy','bvh')
```

## Stage 7: Parallel radix sort

The GPU BVH builder selects stable LSD radix sorting for jobs with at least
1024 records and retains bitonic compare/swap for smaller jobs. Both BLAS
and TLAS use the same path, including runtime adaptive rebuilds and APV
bake jobs that use GpuBlasBuilder. The reference Bitonic path is explicitly
selectable in the GPU fixture.

The ordered key is (30-bit Morton code, full 32-bit original primitive ID
or instance arena offset). Sixteen four-bit digit passes process the ID
first and then the Morton code; each pass uses three indirect dispatches:
workgroup histograms, exclusive block-prefix scans, and stable scatter.
The scatter computes local ranks using two 32-bit masks per digit and
popcount, avoiding nondeterministic atomic allocation of ranks. Only
12-byte keys (two key words and original record index) are ping-ponged;
the existing 64-byte bounds records remain in place. Topology construction
and primitive scatter consume the final sorted index array. There is no
CPU readback or CPU topology generation in this sorting path.

Radix jobs no longer require power-of-two record padding. The persistent
auxiliary buffer uses 24 bytes per real record for ping-pong keys plus
64 bytes per 64-record histogram block and 64 bytes for digit totals.
The original record buffer is 64 bytes per real record. Thus at exact
powers of two, combined scratch is larger than Bitonic, but just above
powers of two the absence of padding saves memory. Each buffer is checked
against the device binding and buffer limits. The GPU rebuild scheduler
zeros all indirect dispatch counts when a healthy refit can be retained.

Reproduce the numeric A/B and timing test on Windows:
```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','sort','bvh','fixtures','gpu','native-gpu')
```
The sort fixture uses shuffled full-width IDs, coincident centroids,
repeated Morton codes, non-power-of-two input and partial workgroups.
It compares primitive records and the entire BVH topology bitwise
against Bitonic, and validates a multi-instance TLAS plus adaptive skip
and rebuild. The large fixture is skipped only if the adapter cannot
bind the required arena. The benchmark reports median of three warmed
full builds including CPU encoding, submit and GPU completion, excluding
upload, shader compilation and readback. It is not a GPU timestamp
measurement of sort alone or a frame-rate benchmark.

Initial RTX 4070 Ti / Vulkan 581.80 measurements (ms):
| Records | Bitonic | Radix |
| ---: | ---: | ---: |
| 1,024 | 1.053 | 0.972 |
| 1,025 | 1.603 | 0.998 |
| 8,191 | 2.916 | 1.520 |
| 65,537 | 8.746 | 4.921 |
| 262,144 | 22.901 | 17.117 |

The portable four-bit implementation does not require subgroup features.
The per-digit prefix scan uses one workgroup with 64 contiguous chunks;
very large jobs may benefit from a deeper hierarchical scan or
subgroup-specific kernels. SAH/HLBVH, wide BVHs, and ray sorting are later
stages and are not changed here.

Final matrix: all 20 checks passed, including a 1,000,003-record A/B
(113.647 ms Bitonic vs 67.853 ms Radix) and a 2,053-instance TLAS
with bitwise parity, GPU skip and rebuild. See artifacts/rt-validation/
2026-12-06_16-08-23-910/ on the test machine.

## Stage 8: CPU SAH and GPU HLBVH

New CPU triangle BVHs use 16-bin object SAH across all three centroid
axes, with a deterministic median fallback for coincident centroids or
invalid split costs. Leaf capacity is four triangles and depth is
bounded by the existing 30-level traversal contract. CPU instance TLAS
uses the same partition helper with one instance per leaf. The TRIS
asset format and packed traversal ABI are unchanged. Existing valid baked
TRIS trees are reused; rebake them to obtain the new static builder.
CPU and GPU adaptive quality estimates weight leaf surface area by its
primitive count instead of treating all leaves as one intersection.

The experimental GPU hybrid builder is selected with
`GRAPHON_GPU_BVH=1` and `GRAPHON_GPU_HLBVH=1`. Existing GPU BLAS/TLAS
jobs (including deformation-driven GPU jobs and APV GPU builds) reuse
the same builder and GPU adaptive refit scheduler:

1. Generate Morton keys from current GPU bounds and sort using the
   existing Bitonic/Radix selection.
2. Form at most 64 contiguous Morton treelets, each retaining its original
   range. Workgroups reduce true treelet AABBs in parallel.
3. Build a bounded upper binary tree using 8-bin SAH across all axes.
   The upper tree may permute entire treelets; their original primitive
   ranges do not move. A median fallback bounds upper-tree depth.
4. Emit the same preorder BVH2 layout; use radix topology inside treelets.
   For lower ranges of up to eight leaves, test all legal contiguous
   boundaries with weighted SAH and refine the local split.
5. Build and finalize both the LBVH and HLBVH candidates from the same
   Morton-sorted records. Reduce each candidate's weighted SAH cost on
   the GPU. Keep HLBVH only when its finite cost is lower than LBVH
   (ties select LBVH). If the hybrid loses, emit the LBVH topology and
   finalize its bounds again, without repeating sorting or duplicating
   the node arena.
6. Save the selected tree's weighted SAH baseline and builder flag
   (quality slot w: 0 = LBVH, 1 = HLBVH). A healthy refit preserves
   that flag and skips both candidate builds via GPU-written indirect
   dispatch arguments. Quality degradation or the periodic rebuild
   threshold re-evaluates the candidates.

The upper descriptor table and treelet bounds use 4,080 bytes appended
to the existing sort scratch; adaptive selection adds 8 bytes of scratch
and a 24-byte indirect argument buffer per encoded job (plus one aligned
uniform row). If the scratch allocation does not fit the adapter limits,
or a job has fewer than 16 leaves, use the original LBVH. No host readback
is needed for either construction path. Adaptive HLBVH remains opt-in:
it improves the measured SAH bound, but evaluating two candidates and
occasionally rebuilding the losing hybrid costs extra construction time.
The original GPU LBVH remains the default. Native hardware BLAS layout is still
driver-owned; this change improves the software triangle hierarchy,
not the driver's internal acceleration structure.

Validation:
```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','hlbvh','hlbvh-fixtures','hlbvh-gpu','hlbvh-native-gpu','sort')
```
The HLBVH fixture covers coincident centroids, clustered and overlapping
triangles, partial workgroups and both sorting backends. It checks full
primitive coverage, containment, preorder links and depth, deterministic
rebuilds, healthy refit skips and periodic rebuild. It also exercises a
2,053-instance TLAS. Readback is test-only; an independent f64 cost
calculation checks the GPU quality baseline, verifies the exact selected
nodes against both independent candidates and reports LBVH/HLBVH/adaptive
build times. It exercises both decisions, ties, refit skips and periodic
rebuild; the 2,053-instance TLAS regression must reject the inferior HLBVH. Numeric ray-query fixtures and integrated smoke cases use the
same hybrid setting. Local refinement is not a general post-build
rotation/ reinsertion optimizer; no spatial splitting, global SAH
optimality, ray-throughput gain or FPS improvement is claimed.

## Stage 9: Quantized BVH4 / BVH8

Opt in at process startup with `GRAPHON_RT_BVH_WIDTH=4` or `8`.
Unset or other values select BVH2. The setting is immutable for a
renderer process and is independent of CPU SAH / GPU LBVH / GPU HLBVH.

The binary arena remains the authoritative source for refit, geometry,
section intervals, native RT transfer and debug boxes. After GPU
deformation, BLAS/TLAS build/refit and uploads, the wide converter
collapses two (BVH4) or three (BVH8) binary levels into frontiers,
including earlier leaves. Each child references its original binary node.
The converter never duplicates primitive payloads. Parent bounds remain
full precision; child bounds are quantized relative to those bounds
with six 8-bit coordinates, floor/ceil plus one cell of outward rounding.
Decode adds an absolute-coordinate floating-point error pad. Tiny spans
encode the whole interval; invalid or extreme parents fall back to BVH2.

A versioned directory follows the original binary payload. Each tree
has a compact map (one u32 per source node) and variable-size records:
one count word plus three words per child (pointer, qlo.xyz, qhi.xyz),
padded to vec4. Thus a full BVH4 record is 64 bytes and BVH8 is 112 bytes,
excluding the shared binary parent and map. Parallel conversion compacts
records with a per-tree GPU atomic cursor; each lane owns a complete
map vec4. Reserved record slots are bounded by the binary edge count
(N-1), so no GPU readback or dynamic host allocation is required.
The sidecar is regenerated on scene preparation; unchanged scene cache
hits retain it. If memory limits prevent allocation, binary traversal
remains available. The shared-deformation map follows this sidecar.

Software closest/any-hit queries and APV bake share the same decoder.
Wide traversal tests quantized child boxes, orders hits near-first, and
rechecks exact binary node AABBs and section masks when popped. The
80-entry stack accommodates up to seven pending siblings per three
levels of a depth-30 binary tree. Missing/invalid wide records fall
back to binary children. Default lazy BVH2 shader variants retain
their 32-entry stack and disable wide code using a source constant.
Native hardware BVH layout remains driver-owned.

The sidecar stores compact records, but **total resident memory is not
reduced** because the binary hierarchy and worst-case reserved regions
remain allocated. Full wide-only storage, incremental conversion of
individual dirty treelets, tighter allocation, SIMD/subgroup child tests,
and real traversal-throughput measurements remain future optimization.
The experimental setting is off by default pending GPU validation.

Diagnostics: `RaySceneStats.wide_width` and `wide_bytes` describe the
selected width and reserved sidecar size, not actual packed bytes.
The fixture independently walks wide frontiers, checks leaf coverage and
conservative decoded AABBs, and reports used vs reserved bytes. The
HLBVH fixture exercises 63–16,385 triangles and 2,053 instances; the
numeric ray fixture covers posed vertices, alpha and Shader Graph
materials, and integrated smoke exercises runtime preparation.

```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','wide4','wide8','wide4-fixtures','wide8-fixtures','wide4-gpu','wide8-gpu','wide8-cpu','wide8-native','wide8-shared','wide4-apv','wide8-apv')
```

## Stage 10: Wavefront path tracing and ray sorting

The camera PathTrace mode can opt into a GPU wavefront transport pipeline
with `GRAPHON_RT_WAVEFRONT=1` and Triangle RT enabled. The existing
megakernel remains the default and is used for the indirect GBuffer
branch, Proxy mode, unsupported limits and pipeline creation failures.
When the triangle arena is unavailable, the generation kernel evaluates
the existing proxy camera integrator. Temporal accumulation, denoising,
post-filtering and sample conventions are unchanged.

Each tile owns one independent path per pixel, with 80 bytes of state
and a 96-byte material hit record. The state retains pixel ID, PCG RNG,
origin, direction, ray cone, throughput, radiance and ray class. A
shared transport-event function is used by both the original megakernel
and the wavefront shading pass. It preserves the same five intersection
events (primary plus four bounce budget), termination thresholds,
dielectric sampling, emissive, custom diffuse and material behavior.

For each bounce, GPU histogram, prefix and scatter compact live paths
into an index queue. Up to 128 buckets group camera, diffuse, specular
and transmission paths by class, direction octant and coarse spatial
cell bits. This is a bucket sort, not a global Morton/radix sort of rays.
`GRAPHON_RT_RAY_SORT=0` keeps the compact queue but disables primary
bucket classification. The intersection pass uses existing software
BVH2/BVH4/BVH8 or hardware ray query and writes hit records.

Shadow requests are generated from eligible hits, histogrammed by light
(sun plus at most 32 punctual lights), prefix-scanned and scattered into
a separate index range. Any-hit tracing writes occlusion into two
atomic bitmask words per path. The shade pass consumes those bits in
the original light order, then advances the ray or writes its final
sample. No atomic floating-point accumulation, CPU readback or CPU
sorting occurs in the normal render path. All active-ray, shadow and
shade dispatch sizes are GPU-generated; the host encodes a bounded
five-event loop and fixed-size histogram scans. Empty queues dispatch
zero workgroups in intersection/shadow/shade.

The largest queue holds at most 34 u32 indices per tile pixel (one
transport index and 33 potential shadow requests). Tile capacity is
bounded by adapter buffer, storage and dispatch limits, at most
131,072 pixels and typically 127,098 with a 65,535-workgroup limit.
Persistent scratch is approximately 320 bytes per tile pixel, about
39 MiB at the typical limit, plus a small counter header. Large images
are processed in sequential tiles without changing per-pixel RNG.

Validation mode `GRAPHON_RT_WAVEFRONT_VALIDATE=1` compares the raw
sample for every pixel against the same-frame megakernel using identical
initial RNG. It checks finite output within 0.001 absolute + 0.001
relative tolerance and no unfinished paths; the smoke fixture reads
back only the four counters. The validation mode is expensive and
not intended for normal use. New CPU tests validate WGSL, native shader
injection and tile capacity. Reproduce the GPU A/B checks:

```powershell
.\scripts\validate_rt.ps1 -Cases @('cpu','wavefront','wavefront-unsorted','wavefront-native','wavefront-wide8','wavefront-cpu')
```

This initial implementation is experimental. Ray-hit material evaluation
remains inside the shared intersection API (alpha testing requires it);
there is no independent material-ID sort or material-specialized shading
kernel yet. GI, SSR, RTAO, APV and the multi-ray GBuffer indirect PT
branch continue using their existing kernels. The bucket histogram is
global atomic and prefix scans are bounded serial GPU kernels, not a
hierarchical parallel radix sort. No frame-rate gain, GPU throughput
gain, or completed GPU validation is claimed before on-device tests.

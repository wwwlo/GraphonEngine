# Stage 22 — GPU deformable rendering integration

The final local-space GPU stream is baked once into an isolated canonical raster
vertex buffer. Stable-topology deformables keep sharing the source index/edge
buffers. Topology-changing Stage 14 streams instead publish a
`GpuDeformableTopology` containing replacement triangle indices, current-vertex
to source-vertex lineage and per-material section ranges.

All effective mesh consumers use the same positions, normals, tangents and
current topology. The vertex packing compute pass uses lineage when a crack
duplicates a material vertex, so immutable source attributes such as UV, color
and material payload are duplicated without GPU-to-CPU vertex readback. The
bridge creates replacement index/edge buffers when `topology_generation`
changes and resets temporal history on that frame.

CPU-authored draw arguments also query the dynamic topology. G-Buffer, Forward,
Depth Prepass, CSM/point shadows, shadow graph passes, planar shadows, material
passes and the deformable motion overlay therefore draw the current triangle and
material-section ranges instead of the source MeshId ranges.

The triangle arena transfers those same packed vertices before BLAS build/refit
and TLAS build. For topology-changing streams the RT scene builds its CPU
topology mirror from the current indices plus lineage and includes
`topology_generation` in the BLAS generation key. A fracture therefore rebuilds
the BLAS topology; later position-only frames can use the normal deformable
update/refit path. The two-phase occlusion path continues to derive dynamic
bounds from current BLAS roots and remains fail-open when no valid GPU bounds are
available.

The final-stream marker suppresses built-in skin/morph application, raster
tessellation and generated surface/glass vertex displacement in supported
templates. It is now set as soon as the solver publishes a stream, even on
the first Play frame before dynamic raster allocation, so neither the
morph palette nor skin/tessellation can run a second time during that frame.
The shared raster resource accessor additionally hides any stale
material tessellation state for a registered deformable mesh; Forward,
glass-depth, G-Buffer and shadow passes therefore cannot accidentally choose
old tessellated vertex/index buffers instead of the solver's fractured mesh.
The tessellation job list also excludes active deformable meshes so the GPU
does not rebuild unused material-tessellation geometry. Raw WGSL is accepted
on deformables only when the author
explicitly opts into the final-local-space contract:

```wgsl
// Include this in an authored raw surface WGSL program.
fn graphon_deform_final_local() -> bool { return true; }
```

The renderer parses/validates the shader via Naga and requires a literal true
return. Its `vs_mesh` entry must treat location(0) as already-deformed local
space position, without applying skin, morph, displacement or tessellation a
second time. This is an explicit authoring contract, not automatic rewriting of
arbitrary raw vertex programs. The raw fragment stage remains unrestricted by
the deformable bridge. Missing/false declarations are rejected with an
actionable diagnostic.

Glass and other transparent deformables now use a separate RGBA16Float
velocity/coverage accumulation attachment after the forward-transparent color
pass and before TAA. Layers are ordered back-to-front by camera-space object
depth and blended by alpha-over, using the interpolated vertex-color alpha
times a per-mesh coverage multiplier. The accumulation stores premultiplied
velocity in RG and union coverage in A. A fullscreen resolve converts the
accumulated velocity to the RG16Float TAA velocity target, blending against
the preexisting opaque velocity by the remaining transparent coverage.
The transparent pass tests against *opaque* depth using LessEqual, even when
glass-depth is enabled: depth_merged contains only the nearest glass surface
and must not reject rear layers. Opaque deformation motion still uses Equal.
No full-mesh CPU readback is introduced.

## Stage ownership

- Stage 11 Cloth owns a persistent Play solver and publishes Simulation Cage
  output through this bridge.
- Stage 12 Soft Body publishes four-weight tetrahedral reconstruction.
- Stage 13 Rod/Hair publishes camera-facing GPU ribbons.
- Stage 14 Tearing/Plasticity now publishes topology-changing cloth after the
  safe damage synchronization/rebuild point.
- Stage 15 Simulation Cage allows the Cloth owner to publish a visual vertex
  stream denser than its physics cage; Stage 22 still consumes only the final
  reconstructed GPU positions/normals/tangents.

## Stage 1–2: WGSL module composer and vertex evaluation

Shader Graph surface/glass/material passes can attach a WGSL vertex module using
`ShaderGraph::set_vertex_module_source(Some(source))`. The module is part of the
serialized graph structure and its variant identity. It exports either
`fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult`
or a single compatible `@vertex` entry (entry name can be arbitrary) using
the documented position/normal/tangent/UV/previous-position/index ABI.

The composer parses and validates with Naga, namespaces user-defined symbols
in the Naga module, resolves compatible resources against the existing host
layout (including group/binding relocation for the same named resource),
emits canonical WGSL, links it to each generated shader host, and validates
the linked result again. Incompatible resources and unsupported extra bind
slots return explicit errors; they are not silently bound to another resource.
The composer caches successful variants by host, module, pass and layout
fingerprint. Source-map metadata carries user declaration names and line
locations; pre-link parse errors report the user file's line number directly.

The shared vertex contract contains current and previous local geometry,
normals/tangents, UV, vertex/instance IDs, topology and tear-side metadata,
current/previous model and view-projection transforms, frame time/index, and
material parameters. The current/previous clip projections are derived from
one evaluation result. Generated Surface GBuffer, Forward (lit/fill), shadow,
glass, and material-pass vertex hosts use the same insertion contract.
Raw vertex modification runs after the upstream GPU solver's FINAL-local
geometry; the Shader Graph's upstream deformation is not applied twice.
When topology history is invalid, motion projection falls back to the
current clip position rather than using stale history.

Limits: new resource layouts require explicit runtime BGL support; the
automatic remap covers compatible resources already provided by the host.
Full authored raw surface shaders (`.wgsl` files supplying their own
`vs_mesh` entry and fragment stage) remain a separate SG16 pipeline, not
an automatically rewritten Shader Graph module. GPU scene/BLAS and exact
previous-frame solver history are tracked by later stages.

## Stage 3 — Render-frame history and tearing (incremental)

The deformable bake uses GPU-only `render_history` to preserve the **last
actually rendered** local-space position for each vertex (rather than the
previous physics substep). After a topology rebuild, teleport, first frame or
global temporal reset, the previous-position output is initialized to the
current position. Dynamic indices and source-vertex lineage are refreshed on
`topology_generation` changes.

The reset decision is now latched **during encode**, before updating the
raster cache. This is important because the object uniforms consumed by
Shader Graph are prepared afterward: comparing against the updated raster
generation would incorrectly restore temporal history in the fracture frame.
The reset bit follows the same decision as the GPU vertex bake. Raw WGSL
modifiers can discard history but **cannot re-enable** it after the engine
marks topology/teleport history invalid; `graphon_previous_clip` also returns
the current clip position on invalid history.

## Stage 4 — Shader variant consistency (incremental)

The same parsed raw WGSL modifier can be composed for GBuffer, Forward,
Shadow, Glass and geometric MaterialPass hosts. The standard Z-prepass uses
the same static mesh vertex shader as GBuffer; custom Shader Graph geometry
is excluded from the opaque indirect prepass and writes depth in its own
GBuffer variant. Naga validation and source-identity checks cover the
generated raster variants. The pure composer accepts distinct variant keys
for GBuffer, Forward, Depth, Shadow, Motion and RayGeometry.

**GPU post-solver vertex composition is now integrated for supported raw
WGSL modules:** after the regular deformable vertex bake, a cached compute
pipeline executes the vertex module ONCE over the canonical packed GPU
vertices. Current position, normal, tangent and last-rendered history are
written in place, before raster draws, shadows, motion overlays and RT
triangle transfer. The motion overlay reads the same post-modifier current
and previous geometry, rather than evaluating a potentially time-varying
program a second time with the wrong frame parameters. First frames, tears,
teleports, source-program changes and explicit history invalidation produce
zero deformation motion. Per-vertex previous normal/tangent history is
also preserved across valid frames.

Generated Shader Graph raster vertex hosts skip their raw modifier when the
object is marked as a FINAL-local deformable, eliminating double application.
The integration composes user WGSL through Naga with the same vertex context
and preserves shader-module variant caching. GPU readback validation tests
current, previous and persistent positions across two frames; a fractured
Stage 14 Play scene also has a shader-enabled acceptance path.

**Limits:** this compute path supports independent raw WGSL helper functions
and vertex-entry adapters with no separately bound resources. Modules
requiring textures, samplers or arbitrary @group/@binding resources are
rejected explicitly until an equivalent cross-pass binding plan exists.
A single MeshId must have one compatible vertex module and matching material
parameters across its surfaces; otherwise the bridge rejects the stream rather
than giving raster and RT different geometry. Full authored SG16 shader
programs retain their explicit final-local-space contract and are not
automatically rewritten. GPU scene/BLAS performance and the resource-bound
cases still need wider acceptance coverage.

## Resource-bound post-solver WGSL (2026-12-10)

Independent user `@group/@binding` declarations can now be supplied to
the final-local-space GPU compute modifier. Naga validates the user module,
namespaces its declarations, relocates independent bindings deterministically
into compute group 1, emits canonical WGSL and validates the linked compute
module. Host-owned resources remain at group 0.

The owner registers each original binding on `Renderer` using
`set_gpu_deformable_vertex_resources(mesh, Vec<PostModifierBinding>)`
(or directly on `DeformableGpuBridge::set_vertex_resources`). Each entry supplies
its original group/binding, `wgpu::BindingType`, and an owned GPU
`Buffer`, `TextureView` or `Sampler`. Missing, duplicate, extra,
or incompatible resource classes and layouts produce diagnostics BEFORE
GPU vertex bake. Layout-specific compute pipelines are cached separately
from resource objects. Texture reuploads can change the bind group without
recompiling an unchanged shader variant.

The GPU post-modifier still executes once on the final vertex buffer before
raster, shadow, motion and RT access. A real-adapter regression test exercises
a user WGSL modifier sampling a bound texture+sampler and uniform, with
current/previous GPU vertex readback.

**Important remaining constraints:** Shader Graph raster variant generation
and arbitrary authored SG16 shaders do not yet bind independent resources
automatically. Modules requiring independent resources must be provided on
a compatible final-local deformable path with explicit GPU registrations;
other raster/RT shader hosts still enforce their own layout restrictions.
Storage texture/texture array support is limited by the declared wgpu
layout and device features; implicit derivative operations are invalid in
compute. Composition remains an IR-based symbol/binding transform followed
by Naga WGSL emission, host insertion and revalidation, **not** a complete
handle-to-handle Naga IR linker. Full Shader Graph/RT end-to-end acceptance
is still required before claiming unrestricted WGSL.

## Remaining validation / limitations

- Dynamic Vertex Split supports high-resolution Simulation Cage meshes by
  clipping fine triangles at separated simulation edges and rebuilding their
  per-fragment bindings, indices and vertex attributes. The source render mesh
  must still be un-LODed. Folded/overlapping rest-space surfaces and crack
  tips spanning multiple unrelated simulation faces need additional surface
  arrangement validation.
- Generated Shader Graph raw vertex modules without independent GPU resources
  now execute after the solver in one shared compute pass. Full authored SG16
  shaders still use explicit final-local-space opt-in, and resource-bound
  modifiers need further GPU binding integration. Custom geometry
  MaterialPass resources require separate scene acceptance.
- Transparent deformable motion now accumulates multiple overlapping layers
  before TAA into a separate RGBA16Float attachment and resolves the weighted
  velocity into the opaque RG16Float velocity target. This is alpha-over
  composition for supplied per-vertex coverage, not last-writer-wins.
  Coverage defaults to 0.5 for transparent deformable meshes and can be set
  explicitly using `Renderer::set_gpu_deformable_motion_alpha(mesh, alpha)`.
  Final coverage is multiplied by interpolated vertex-color alpha.
  This does not yet reproduce fragment-specific transparency from custom
  Shader Graph material textures, hashed clipping, or refractive coverage.
  Geometry is sorted per object/section rather than per triangle, so
  self-overlapping/folded transparent cloth needs finer-depth ordering for
  perfect alpha compositing. These are explicit remaining acceptance limits.
- Targeted validation (2026-12-10): `deformable_shaders_validate`,
  `transparent_motion_tracks_glass_depth_enablement` and the real-adapter
  `transparent_motion_pipeline_compiles_on_gpu` each passed. The adapter smoke
  verifies pipeline creation/validation, not per-pixel glass coverage,
  multi-layer motion quality or an end-to-end rendered cloth scene.
- Weighted transparent velocity GPU acceptance (2026-12-10): real-adapter
  `transparent_weighted_motion_two_layers_gpu` passed. Two overlapping
  alpha=0.5 layers moving in opposite directions and an opaque velocity
  background produced the expected RG16F result (0.5625, 0.25).
  `transparent_motion_pipeline_compiles_on_gpu` and
  `deformable_shaders_validate` also passed. These checks cover resource
  creation, pipeline validation and the alpha-over resolve, not a fully
  rendered fracturing/high-poly cloth scene.
- The GPU bounds and native/software RT paths still require physical-hardware
  scene acceptance; no benchmark claim is implied by compilation alone.
- The implementation remains GPU-resident for vertex deformation. The bounded
  Stage 14 fracture event/state readback occurs only at the explicit safe
  topology mutation boundary; it is not a per-vertex render readback.

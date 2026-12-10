# Deformable physics — foundation

graphon_deform is a standalone workspace crate; it depends on graphon_gfx, the existing patched wgpu and bytemuck (already locked in the workspace). graphon_physics and graphon_jolt are unchanged. DeformableWorld owns CPU instances and immutable shared assets; handles are monotonic within a world and never reused. GPU state borrows the renderer's device and queue, with allocation on the graphics queue only. No second device or queue is created.

At the foundation stage, backend selection was configuration only. Disabled is the default. Collision, cloth, soft bodies, rods, coupling, debug and GPU execution are reserved modules. Weights remain in vendor/tinynedo and are not embedded into binaries. See THIRD_PARTY_NOTICES.md for release restrictions.

## Stage 3 — GPU ABI

The pinned tinyNeDO revision defines eight aligned uniform records. Rust Pod records and extracted WGSL declarations agree on field offsets and sizes; Node fixtures produced by the original JS packer validate raw bytes and default/custom step packing. StepOptions uses f64 intermediates to match JS Number rounding before writing f32. Stage-specific binding descriptors cover all 33 upstream pipelines, including sparse and empty groups. Storage records include 16-byte vectors, 8-byte index pairs, 48-byte tet inverse matrices, and a 32-byte indirect contact dispatch buffer (VT offset 0, EE offset 16). Empty arrays get at least 16 bytes or one full record; logical counts must remain zero. GPU limits are checked before allocation and layout creation. No solver kernels or dispatch scheduling are enabled yet.

Validation: cargo test -p graphon_deform --offline; explicit gpu_layout_smoke on Windows; clippy with -D warnings. GPU smoke creates layouts and buffers; full shader execution and GPU readback parity remain for later stages. Derived source retains Apache-2.0 attribution.
## Stage 4 — V3 model weights

ModelWeights loads the pinned external V3 manifest and FP16/FP32 files from an explicit repository root. It validates the architecture and all 28 tensor names, shapes, offsets and lengths, exact file lengths, pinned SHA-256 and finite values. Missing preferred precision may fall back to the other verified original file and convert using IEEE binary16; corrupt files never fall back silently. Converted data retains its source precision and exposes its actual SHA-256. FP32 expanded from FP16 does not recover original precision.

DeformableGpuState owns a lazy WeightCache: retain one GPU context per device and share Arc<GpuWeights> across cloth/soft-body instances. The cache holds at most one buffer per precision; FP16 is selected only when SHADER_F16 is enabled on the existing device, otherwise FP32. An explicit FP32 request supports reference comparisons. Weight buffers have STORAGE and COPY_SRC usage, not COPY_DST. No runtime JS, Python or ML framework, no binary embedding or per-instance allocation. No solver dispatch or app integration yet; callers must retain the shared GPU context. SHA-256 uses the new sha2 dependency; half, serde, serde_json and thiserror were already in the workspace lockfile.

Validation: original files, exact FP32-to-FP16 parity, round trip, bad manifests and binary corruption, missing-file fallback, shared GPU allocation on Vulkan RTX 4070 Ti. Release provenance restriction remains unchanged.

## Solver scheduler

The standalone GPU runtime now exposes `solver::gpu_schedule::GpuSolverScheduler` and
`solver::schedule::FrameClock`. Build the scheduler once per instance using the shared
device, queue, pipelines, V3 weights and persistent SimulationBuffers. Select the Gpu
backend in DeformableSolverConfig. The fixed tick is divided into 1–16 substeps, with
1–64 solver iterations per substep; fixed_dt is restricted to 1–100 ms. The caller
sets a catch-up budget of 1–32 ticks per render frame (recommended 8). Backlog is
retained and reported, not discarded. Recreate the clock on a fixed_dt change.

The order follows pinned step_sequence.js: prepare, broadphase, DAT prediction,
then per iteration optional broadphase rebuild, vertex/elastic/tet gradients,
VT/EE contact gradients, three-level V-cycle, DAT update and scale commit; finish
updates velocity. VT/EE dispatches use indirect byte offsets 0/16. Prediction reads
pred_disp, update reads update_out. SolverHooks expose afterPredict, afterElastic,
afterContact, afterApply, afterSubstep and publication. They are extension points,
not implementations of SDF, rods, rigid coupling or tearing. Tearing must rebuild
topology/bindings at a safe boundary outside the pass.

advance_frame samples inputs at fixed tick start time and submits each tick before
uploading the next uniforms. It snapshots previous render-frame positions once
(including zero-tick frames) and publishes current/previous buffers after the last
tick on the same queue. Render integration, scene authoring and end-to-end GPU
trajectory parity are separate tasks; this is the standalone execution API.

Validation commands: `cargo test -p graphon_deform --test scheduler` and `cargo test -p graphon_deform --test scheduler_gpu -- --ignored --nocapture`. The latter compares GPU trajectories at nominal 30/60/120 FPS in FP32 and, if supported, FP16, and checks pool allocation counters. GPU execution must be verified on a supported adapter.


## Numerical conformance against tinyNeDO

The original pinned conformance suite lives under vendor/tinynedo/conformance:
12 binary goldens (six scenes, two weight precisions), original tolerances.json,
scene pack generator, reference mesh.js, and compare.mjs. The Rust test runner
loads the exact TNPK input arrays (including the original CSR, masses and layer
IDs), checks the golden pack fingerprints, and records the actual GPU buffers
from GraphonEngine, not upstream execution. It covers both neural forward inputs,
proposed log scales, physical gradients, first frame, late trajectory checkpoints,
and pinned vertices. Scripted capsules and pin targets use the original 1-based
frame rules; the broadphase is rebuilt every fourth iteration as in engine.js.
All six trajectories are mandatory; no self-contact scene is skipped.

FP32 weights use goldens/f32; FP16 weights use goldens/f16 (original FP16
weights widened to FP32 for the reference). The comparator selects the original
software or hardware tolerance tier by adapter name and checks finite values,
pin drift, floor/sphere/capsule penetration, layer crossings and strain.
No tolerance edits or golden regeneration are permitted. FP16 shader execution
requires SHADER_F16; unsupported devices print an explicit skip.

Run from repository root (Node.js is needed only for testing):
```
cargo test -p graphon_deform --lib conformance
cargo test -p graphon_deform --lib tiny_nedo_gpu_conformance -- --ignored --nocapture
```
The second command writes per-scene TNPK outputs and JSON report to
vendor/tinynedo/conformance/out/graphon-results-<pid>. Upstream comparator failure
fails the Rust test. Numerical parity is not established until this test passes
on the relevant adapter(s).

### Verified hardware run (2026-12-09)

Windows, NVIDIA GeForce RTX 4070 Ti (driver 581.80), Rust 1.95.0, Debug:
2 CPU tests passed; the GPU conformance test passed all 184 original comparator
checks across 6 scenes and 2 precision variants. All six regenerated scene-pack
fingerprints matched both original golden families. The worst measured errors
were forward 4.3631e-6 (limit 3e-5), forward.small 3.2014e-5 (1.5e-4),
gradient 1.5197e-6 (1e-5), log scale 9.5368e-6 (1e-4), first frame
0.12654 mm (scene limit 0.5 mm), late centroid 7.2447 mm (40 mm), late
extent 28.1669 mm (100 mm), and mean strain 0.002792 (jelly_tet limit 0.05).
Pinned drift, floor/sphere/capsule penetration and layer crossings were zero.
No tolerances or goldens were changed. All trajectories ran without skips.
The report and per-scene GPU outputs are in conformance/out/graphon-results-13840.
Bit-exact fingerprints, software rasterizer limits and the subgroup shader tier
were not checked by this hardware run. Numerical parity is specific to the
original scene/checkpoint coverage and is not a claim of bitwise determinism.


## Stage 11 — GPU Cloth Simulation

Stage 11 is the first deformable type wired end-to-end through normal Editor
Play. `ClothComponent` accepts arbitrary triangle simulation meshes and owns
surface density, stretch/compression stiffness, hinge bending, damping,
friction, physical thickness, gravity, VT+EE self-collision, fixed substeps and
solver iterations. Hard attachment/bone targets become pinned solver vertices;
fractional animation targets remain a render-cage skin/cloth blend.

### Aerodynamics and anisotropy

Wind volumes are collected after Behavior Graph/animation updates, transformed
from the cloth node's local frame to world space and averaged into the fixed
solver input. `wind_drag` and `wind_lift` drive the existing GPU aerodynamic
term. `warp_scale` and `weft_scale` now act along a per-face fiber basis
derived from render UV tangent/bitangent directions when simulation/render
vertex mapping is one-to-one. Missing or degenerate UVs deliberately fall back
to the geometric local triangle basis. Directional scales both above and below
1.0 are supported, so a fiber family can be stiffer or softer than the
isotropic base.

The shared compute ABI stores the basis in `face_fiber` as
`warp.xy, weft.zw`. Legacy/conformance meshes synthesize
`[1, 0, 0, 1]`, preserving the pinned tinyNeDO reference behavior.

### Play and rendering

The main thread sends immutable `ClothPlayFrame` inputs only. The render
thread owns `ClothGpuRuntime`, the existing renderer `Device/Queue`, shared
V3 weights/pipelines, persistent `SimulationBuffers`, per-object
`FrameClock` and animation cursor. No second GPU device is created.

Each active cloth entity uses the per-entity forked `MeshId`, prepares the
simulation mesh in world space, advances tinyNeDO at a fixed 60 Hz with bounded
catch-up, reconstructs the visual mesh through `SimulationCageComponent`, and
publishes GPU-resident positions/normals/tangents directly through
`GpuDeformableStream`. The draw model is set to identity for that stream so
the original scene transform is not applied twice. Removed/Stopped Play
instances remove their published stream and GPU runtime state.

Behavior changes to Wind Volume, attachment targets and animation reset epochs
are therefore consumed by the running cloth solver on the following render
frame. A source mesh with a different visual vertex count is supported by cage
mapping; animated hard-pin targets require an explicit one-to-one simulation
vertex mapping if exact seam welding changes physical vertex identity.

### Material presets

The planned presets are represented both in `ClothPreset` and as native
`.gdfm` assets under `assets/deformables/materials/`:

| Preset | Density kg/m² | Thickness m | Stretch | Bend |
|---|---:|---:|---:|---:|
| Silk | 0.08 | 0.0004 | 12 | 0.00002 |
| Linen | 0.28 | 0.0010 | 30 | 0.00012 |
| Denim | 0.42 | 0.0018 | 75 | 0.0008 |
| Rubber | 0.90 | 0.0030 | 15 | 0.001 |
| Leather | 0.75 | 0.0025 | 100 | 0.004 |
| Canvas | 0.55 | 0.0020 | 90 | 0.002 |

The Inspector can apply these presets and then override the complete Stage 11
parameter set per instance.

### Acceptance

CPU/ABI coverage is part of the normal crate tests. The physical-GPU acceptance
test creates a pinned Canvas flag, enables wind and non-isotropic UV fibers,
runs the fixed solver, reconstructs the cage and verifies that pinned vertices
stay fixed while free vertices deform with finite positions/normals:

```
cargo test --locked -p graphon_deform --test cloth_stage11_gpu
cargo test --locked -p graphon_deform --test cloth_stage11_gpu -- --ignored --nocapture
cargo check --locked -p graphon_app -p graphon_deform
```

The ignored command is the hardware acceptance path; passing compilation alone
is not reported as a successful GPU run.


## Stage 12 — Soft Body Physics

`SoftBodyComponent` prepares tetrahedral volume assets for the existing fixed-step
GPU deformable scheduler. The authoring material uses density, Young's modulus and
Poisson's ratio; import converts these to per-tetrahedron Lamé `mu`/`lambda`.
A `.gtet` asset may contain a material table plus one material id per tetrahedron,
so stiffness and density can vary spatially inside one body. The preprocessing path
lumps each tetrahedron's mass onto its four vertices and exposes total mass, center
of mass and inertia computed from those exact solver masses.

The stable Neo-Hookean tet kernel remains the tinyNeDO-derived model, with the
volumetric derivative written as `lambda*(J-1)-mu` (algebraically equivalent to
the original expression without division by `lambda`). GraphonEngine adds an
opt-in anti-inversion cubic barrier controlled by minimum determinant, stiffness
multiplier and stress cap. Legacy/conformance meshes leave these values zero;
`SoftBodyComponent` enables them by default before `J` reaches zero.

Boundary faces are extracted from the tetrahedral volume and therefore participate
in the existing VT/EE broadphase/contact stages. The solver publishes deformed
physics vertices exactly like cloth. `VisualBinding` binds arbitrary render
vertices inside/on the volume to a rest tetrahedron with barycentric weights and
reconstructs the visual mesh from deformed physics positions.

### Tetrahedral assets and generator

GraphonEngine's native interchange format is JSON `.gtet` version 1. Import also
accepts TetGen `.node` + `.ele` pairs. Runtime loading never tetrahedralizes a
surface implicitly.

A separate import-time tool generates `.gtet` from suitable closed OBJ meshes:

```
cargo run -p graphon_deform --bin softbody_tetrahedralize -- input.obj output.gtet
cargo run -p graphon_deform --bin softbody_tetrahedralize -- input.obj output.gtet --interior x y z
```

The generator validates a closed two-manifold surface, repairs consistent winding,
computes (or accepts) an interior point and only emits a fan tetrahedralization when
that point lies in the surface kernel. Open, non-orientable, degenerate or unsuitable
non-star-shaped surfaces are rejected instead of producing overlapping/inverted
tetrahedra. Complex non-star-shaped production meshes should be tetrahedralized by a
constrained-Delaunay tool and imported through TetGen or converted to `.gtet`.

### Play / GPU scene acceptance

Stage 12 is wired through normal Play, not only the standalone scheduler.
`collect_soft_body_frames` snapshots the live scene component and isolated
per-entity `MeshId`. The render thread owns `SoftBodyGpuRuntime`, prepares the
world-space tetrahedral mesh, preserves four-weight volumetric visual binding,
advances the fixed GPU solver and publishes reconstructed positions/normals/tangents
through the same `GpuDeformableStream` used by the renderer.

Scene acceptance and the physical GPU path are covered separately:

```
cargo test --locked -p graphon_app --test deformable_stage12
cargo test --locked -p graphon_app --test deformable_stage12 -- --ignored --nocapture
cargo test --locked -p graphon_deform --test soft_body
cargo check --locked -p graphon_app -p graphon_deform
```

The ignored test starts a real `World` from the Soft Body preset, enters Play,
collects the Stage 12 frame, executes the tetrahedral GPU solver, reconstructs the
visual mesh, publishes it to the renderer bridge and renders an offscreen frame under
a WGPU validation scope. It is the Stage 12 hardware acceptance gate; compilation
alone is not reported as a successful GPU run.


## Stage 13 — Cosserat Hair / Elastic Rods

`RodComponent` prepares one or more arbitrary segment chains for the same
fixed-step Tiny-NeDO GPU optimizer used by cloth and soft bodies. The ported
`rod_grad.wgsl` keeps the pinned upstream axial stretch and anisotropic
cross-wind drag, and extends discrete curvature bending to subtract the authored
rest curvature. Curved tails, hoses, cables and branches therefore recover their
authored centerline instead of being forced straight.

GraphonEngine adds the rotational state that the pinned upstream WebGPU demo did
not contain. Every segment owns a material director and angular velocity.
Adjacent segment directors produce a signed twist angle after minimal parallel
transport; `rod_twist_grad` accumulates torsional torque and
`rod_orientation_integrate` advances the director with circular-section
torsional inertia and angular damping. Authored per-segment directors preserve a
pre-twisted rest state. Root segments may pin both position and material
orientation.

The generated rod data uses the existing fine/coarse/super CSR hierarchy.
Centerline segments are also registered as deformable edges, so optional EE
self-contact goes through the existing zero-readback broadphase. Character/body
collision reuses the existing 32-capsule deformable ABI. `HairSimulationComponent`
inflates animated body capsules by a configurable separation margin and enables
moving root targets. No second collision or solver implementation is introduced.

Runtime flow for animated hair is:

1. Build guide strands as `RodChain` values and call
   `HairSimulationComponent::prepare`.
2. Each animation tick, obtain complete root position/director arrays from
   `PreparedRod::root_targets` and upload them with
   `GpuSolverScheduler::update_rod_roots`.
3. Supply the character capsules returned by
   `HairSimulationComponent::character_capsules` to the normal fixed-step
   scheduler input callback.
4. Configure wind/damping/contact through
   `HairSimulationComponent::configure_step`.
5. Render the published centerline positions and optional
   `PublishedGeometry::rod_directors`; the latter is the material orientation
   required for tube/hair reconstruction. For upstream-style camera-facing
   hair ribbons call `GpuSolverScheduler::build_rod_ribbons`; the generalized
   GPU extruder accepts variable-length chains and returns GPU-resident
   position/normal/tangent streams without readback.

Typical uses all share the same elastic-rod representation: hair guide strands,
tails, cables, ropes, hoses and flexible branches. Radius, density, axial
stiffness, bending stiffness, torsional stiffness, linear/angular damping,
friction, contact radius, root pinning, wind drag and self-collision are
component parameters.

### Editor Play and renderer integration

Stage 13 now owns a persistent `RodGpuRuntime` on the render thread. Editor Play
collects Rod, Rope and Hair components after animation updates, reconstructs the
directed segment chains in world space, remaps authored source vertex/segment IDs
to solver order, advances the fixed GPU solver and emits camera-facing ribbons
directly into `GpuDeformableStream`.

The ribbon compute writes positions, normals and tangents. A separate
`rod_ribbon_output` permutation keeps the render stream in original source
vertex order, so Hair root bindings, attachments and the two-vertices-per-node
preset topology do not depend on solver chain traversal order. Animated Hair
roots/directors use the normal `AnimationFrame` path and animated body capsules
are inflated by `HairSimulationComponent::body_collision_margin` before the
fixed-step solver consumes them.

Targeted checks:

```
cargo test --locked -p graphon_deform --test rods
cargo test --locked -p graphon_deform --test scheduler_gpu gpu_rod_recovers_stretch_and_keeps_material_frames -- --ignored --nocapture
cargo test --locked -p graphon_app --test deformable_stage13
cargo test --locked -p graphon_app --test deformable_stage13 -- --ignored --nocapture
cargo check --locked -p graphon_app -p graphon_deform
```

The ignored app test is the Stage 13 hardware gate: it starts real Editor Play
worlds from both Elastic Rod and Hair presets, executes the GPU solver/ribbon
path, publishes through the renderer bridge and renders an offscreen frame under
a WGPU validation scope. Existing cloth/tet conformance packs contain zero rod
counts, so Stage 13 does not alter their numerical command sequence.

## Stage 14 — Tearing and Elastoplasticity

Stage 14 ports the pinned tinyNeDO `tear_plastic.wgsl` face-yield, face
deactivation and hinge-failure behavior and deliberately exposes two different
fracture modes.

### Element deactivation

`TearingMode::ElementDeactivation` is the low-cost upstream-compatible path.
After every physical substep, after `FinishStep`, the GPU evaluates cloth
stretch. A face above `tear_threshold` gets `face_area = 0` and `faces.w = 1`;
broken bending hinges get zero weight. `GpuSolverScheduler::damage_render_topology`
publishes the live `faces` and `face_area` buffers so the renderer can cull the
same elements that the physics solver has disabled. No vertex/index topology is
created or destroyed in this mode.

### Dynamic vertex split

`TearingMode::DynamicVertexSplit` is a GraphonEngine extension. Fracture is
detected per material edge on the GPU, but topology mutation is performed only
at a safe synchronization point outside the compute pass:

1. `TearEdges` accumulates progressive connection damage and emits an
   `EdgeBroken` event when the effective strength is exceeded. The live GPU edge
   is immediately replaced by an invalid sentinel so later EE broadphase passes
   no longer treat the broken connection as a collidable structural edge.
2. Call `GpuSolverScheduler::collect_damage_readback()` after the frame. It
   copies the bounded event queue, positions, velocities, plastic rest frames,
   face/hinge activation and edge damage in one staging readback.
3. `DynamicClothTopology::apply_readback()` retains crack-tip edges across
   frames, partitions affected one-rings across broken edges, duplicates
   material vertices only when a crack actually separates the one-ring and
   distributes the original nodal mass across those copies. New vertices inherit
   current position, pin state, rest position and velocity.
4. Active faces are remapped to the duplicated vertices. The returned
   `TopologyUpdate::render_indices` is the new triangle-list topology used for
   rendering the open crack. `TopologyUpdate::vertex_lineage` maps every new
   vertex back to its original material vertex, so UVs/material attributes can
   be duplicated consistently; `expand_pin_targets()` applies the same mapping
   to kinematic pin targets.
5. Fine adjacency, structural edges and bending hinges are regenerated from
   active faces. `ClusterGraph::rebuild_local` preserves untouched cluster
   membership and reclusters crack-adjacent fine clusters. The same projection
   and local rebuild is applied to the super-cluster level.
6. Rebuild `PreparedDamage` and the identity fracture render binding, then
   replace the solver allocation with
   `SimulationBuffers::create_with_damage_and_render_mesh`, passing the returned
   velocities and `DynamicTopologyCapacity`. The new allocation therefore owns
   the same changed vertex/index topology for both physics and Stage 22
   reconstruction. Capacity has configurable headroom and grows geometrically
   only when a crack exceeds the reservation.

This is intentionally distinct from merely setting an element's stiffness to
zero. Dynamic splitting changes vertex identity, adjacency, collision edges,
multigrid membership and render indices.

### Elastoplasticity and progressive damage

Plasticity keeps the upstream deformation-gradient formulation but stores the
relaxed `face_dm_area` as persistent rest-state data. Above
`yield_threshold`, `yield_rate` permanently relaxes the rest frame, so the cloth
keeps residual deformation after unloading. Rates are expressed per second and
multiplied by substep `dt`, avoiding a direct dependency on configured substep
count.

Connections begin weakening at `weakening_start`. Damage accumulates over time,
monotonically reducing the corresponding bending-hinge stiffness and lowering
the effective fracture threshold from `tear_threshold` toward
`min_strength`. Fracture, face deactivation, hinge failure and plastic updates
are emitted as typed `DamageEvent` records. The GPU queue is bounded by
`event_capacity`; overflow is reported and topology mutation is rejected rather
than silently dropping fracture state.

`advance_frame()` clears the damage-event header immediately before the first
fixed tick actually executed by that call; a zero-tick render frame preserves
unread events. Applications that consume damage must call
`collect_damage_readback()` after a ticking `advance_frame()` and before the
next ticking call. Simulation itself remains zero-readback when damage events
do not need to be consumed.

### Editor Play and Stage 22 rendering

`SceneDeformableComponents::tearing` attaches Stage 14 to a Cloth component and
is editable in the Inspector. `ClothGpuRuntime` owns the safe topology
synchronization point: after a ticking GPU frame it reads the bounded damage
packet, applies `DynamicClothTopology`, rebuilds damage/render buffers only
when the active topology changes, expands animation pin targets through material
lineage, increments `topology_generation` and invalidates temporal history.

Topology-changing presentation uses `GpuDeformableTopology`. It publishes the
current triangle list, current-vertex to source-vertex lineage and contiguous
material-section ranges. Stage 22 uses lineage to duplicate immutable packed
attributes such as UV/color while positions, normals and tangents remain
GPU-owned. Replacement index/edge buffers are consumed by G-Buffer, Forward,
Depth Prepass, shadows, planar shadows, material passes and motion vectors.
Software/native RT topology keys include `topology_generation`, so a split
rebuilds the BLAS topology instead of refitting stale triangles.

The fracture contract supports high-resolution render meshes through a
fracture-aware Simulation Cage: visual triangles intersecting a separated
simulation edge are clipped and rebound to each physical side, with new
attribute interpolation weights. The source mesh must remain un-LODed.
Complex overlapping/folded rest meshes and long visual polygons at crack tips
still require dedicated surface-arrangement validation.

### Relevant checks

```
cargo test --locked -p graphon_deform --test damage
cargo test --locked -p graphon_app --test deformable_stage14
cargo test --locked -p graphon_deform --test scheduler_gpu gpu_tearing_splits_render_topology_and_solver_continues -- --ignored --nocapture
cargo test --locked -p graphon_app --test deformable_stage14 -- --ignored --nocapture
cargo check --locked -p graphon_app -p graphon_deform -p graphon_render
```

The deformable GPU smoke proves the solver lifecycle: fracture, damage readback,
material vertex split, render-index update, multigrid rebuild and continued
fixed-step simulation. The Stage 14 app hardware gate then takes a deterministic
real `DynamicClothTopology` split with duplicated vertices and replacement
indices through the complete Stage 22 renderer under a WGPU validation scope.

## Stage 15 — Simulation Cage and Render Mesh

Stage 15 separates simulation topology from visual topology. `PreparedMesh`
remains the only topology consumed by Tiny-NeDO/Multigrid. A
`PreparedRenderMesh` is an optional presentation attachment reconstructed after
the fixed physics step.

### Cage mapping

`SimulationCageComponent::bind()` accepts an arbitrary indexed high-resolution
`RenderMeshAsset`. Each visual vertex is projected to the closest active
simulation surface triangle. The binding stores three barycentric weights in
the upstream 48-byte `CageBinding` plus a local tangent/bitangent/normal rest
offset, so visual geometry may sit away from the simulation surface without
becoming part of the physics mesh.

`SimulationCageComponent::subdivide_once()` ports the upstream demo's 4x
Loop-style cage construction. Existing cage vertices keep identity bindings.
Edge vertices use the smooth `3/8, 3/8, 1/8, 1/8` stencil when the two
incident face normals pass `subdivision_smooth_cosine`; creases and boundaries
use a linear midpoint.

### GPU reconstruction

`upsample_cage.wgsl` reconstructs high-resolution positions directly from
`pos_curr` after simulation. `normals.wgsl` keeps the upstream fixed-point
atomic smooth-normal pass and extends it with UV-derived tangent/bitangent
accumulation. Finalization orthonormalizes the tangent against the normal and
stores tangent handedness in `tangent.w`.

`GpuSolverScheduler::reconstruct_render_mesh()` submits four render-only compute
dispatches:

1. `UpsampleRender` — cage deformation.
2. `ClearNormals` — clear frame accumulators.
3. `AccumNormals` — accumulate smooth normals and UV tangent frames per face.
4. `FinalizeNormals` — normalize normals, Gram-Schmidt tangents, calculate
   handedness.

The result is `PublishedRenderMesh` containing GPU-resident position, normal,
tangent, UV and index buffers. No CPU readback is required.

### Solver cost isolation

Render counts are stored only in `SimulationBuffers::render_counts`. They are
not fields of `TopologyCounts`, `StepMeshCounts`, `NedoUniforms`, `GridCounts`
or `StepPlan`. Therefore adding visual vertices increases only the explicit
render reconstruction work; Neural Solver, collision broadphase and multigrid
dispatch dimensions continue to use simulation-cage vertices/faces/clusters.

`SimulationBuffers::create_with_render_mesh()` enables the cage path for normal
instances. `create_with_damage_and_render_mesh()` provides the corresponding
Stage 14 + Stage 15 allocation path.

### Scene authoring and Play ownership

`SceneDeformableComponents::simulation_cage` stores the per-instance cage
mapping settings in `.ges`. Existing scenes remain byte-stable when the default
component is used because the default value is omitted from serialization.
The Inspector exposes binding distance and the subdivision smooth-edge threshold.

The Cloth Play owner forwards the authored component into
`ClothGpuRuntime`. For ordinary cloth it binds the scene's visual MeshId to the
prepared low-poly simulation surface and allocates the resulting
`PreparedRenderMesh`. A change to cage authoring invalidates/rebuilds that
runtime instance. The visual MeshId may contain many more vertices than the
`.gdf` physics mesh; only the render reconstruction dispatch scales with that
visual count.

The Stage 15 acceptance scene deliberately pairs an 81-vertex render mesh with
a 4-vertex physics cage. The ignored hardware gate advances the real GPU solver,
reconstructs all 81 visual vertices, publishes them through Stage 22 and renders
an offscreen frame under a WGPU validation scope.

### Relevant checks

```
cargo test --locked -p graphon_deform --test render_mesh
cargo test --locked -p graphon_app --test deformable_stage15
cargo test --locked -p graphon_deform --test scheduler_gpu gpu_render_cage_reconstructs_normals_and_tangents -- --ignored --nocapture
cargo test --locked -p graphon_app --test deformable_stage15 -- --ignored --nocapture
cargo check --locked -p graphon_app -p graphon_deform -p graphon_render
```


## Stage 16 — Primitive collisions and graphon_physics integration

Stage 16 adds a collision bridge from the live rigid-body world into each GPU
deformable solver. `PhysicsWorld::collider_snapshots()` exports shape,
transform, collision-layer mask, friction and linear/angular velocity without
giving the deformable system mutable access to the rigid solver. Compound
colliders are flattened into leaf proxies while preserving the rigid body's
motion origin.

### Collision representation

The GPU stream is independent from Tiny-NeDO's legacy `CapsuleSet[32]` ABI.
`BufferConfig::max_colliders` and `max_collision_triangles` are allocation
capacities chosen per solver instance; they can be increased for a scene and do
not impose a special capsule count. Sphere, Capsule and Box/OBB use analytic signed-distance queries from native
`graphon_physics` snapshots. `graphon_physics::ColliderKind` currently has no
native infinite Plane; Stage 16 exposes `ColliderProxy::plane` as the analytical
plane path for scene/world-plane integration. Cylinder and Cone have dedicated analytic
queries. Convex Hull uses its outward hull planes; Triangle Mesh uses a signed
nearest-triangle SDF query. Both geometry-backed paths use a conservative
bounding sphere before touching triangle storage.

### Contact and filtering

Each proxy carries its rigid entity id, the body's collision-layer mask,
friction, contact stiffness and contact thickness. `CollisionFilter` selects
the deformable layer, owning entity and arbitrary excluded entities. Sensors
are omitted. The shader repeats owner/layer checks for uploaded custom proxies.

For moving colliders, the contact surface velocity is:

`v_surface = v_linear + omega x (contact_point - rigid_body_origin)`.

Friction therefore reacts to translating and rotating rigid geometry rather
than treating every scene collider as static.

Call `GpuSolverScheduler::sync_physics_colliders()` after rigid-body transforms
and velocities are current and before advancing the deformable solver. The
upload reuses persistent buffers; reducing the collider count does not require
clearing stale records because `CollisionParams::count` is authoritative.

### Relevant checks

```
cargo test -p graphon_deform --test collision
cargo test -p graphon_deform --test abi
cargo test -p graphon_deform --test stage567
```


## Stage 17 — Lossless contact overflow and adaptive pair buffers

The GPU spatial hash stores bounded vertex-triangle (VT) and edge-edge (EE)
pair streams. The existing GPU overflow fallback processes all eligible
contacts through direct enumeration in `physics_grad.wgsl` and
`planar_dat.wgsl` whenever either bounded stream fills. The overflowing
physical substep is completed; pairs are not silently discarded and the
solver does not rewind its neural or rigid state. In an overflow frame, the
affected narrowphase is more expensive, O(vertices × faces) or O(edges²).

`SimulationBuffers::grow_contact_capacity` now expands just the affected
pair buffer(s), updates `IndParams` and clears sticky diagnostics. It preserves
GPU positions, velocities, deformation, mesh topology and neural state.
The previous GPU bind groups must be dropped before changing the buffers;
the next `GpuSolverScheduler` reconstructs them using the new capacities.
The growth factor is at least 2× with a small 1024-pair floor, bounded by
the device's storage-buffer and dispatch limits.

Normal Editor Play owners for Cloth, Soft Body, Rod and Hair probe sticky
overflow flags once every 16 simulated fixed ticks and apply the growth
between frames. This avoids blocking CPU/GPU synchronization on every frame.
Until the next probe, direct enumeration remains the correctness fallback.
When an adapter cannot allocate larger streams, the physics continues through
that fallback with a warning. A new simulation allocation clears all four
pair-count diagnostic words, including sticky flags retained by reused buffers.

Hardware acceptance test:
```text
cargo test --locked --offline -p graphon_deform --test contact_overflow_gpu -- --ignored --nocapture
```
The test deliberately uses a single pair slot for both VT and EE, verifies
both overflow flags, compares positions against a 4096-slot reference, then
grows the contact streams and verifies GPU positions are preserved and the
next step no longer overflows. Unlike the pre-existing shader-only checks,
it exercises the physical GPU dispatch and the post-overflow buffer lifecycle.

## Stage 18 — BVH-accelerated sparse GPU mesh SDF

The pinned upstream mesh_to_sdf.wgsl and voxel_sdf.wgsl are adapted in graphon_deform.
Prepare indexed local-space geometry with SdfMesh::prepare, choosing resolution
R32/R64/R128/R256 and positive padding. Exact position welding is used for
the oriented edge-incidence closure test. Reject invalid topology or opt into
UnsignedShell for nonclosed geometry. Degenerate triangles and invalid indices
are rejected. Closure is not a self-intersection proof.

Create SdfBaker on the existing device, then use SdfCache::get_or_bake.
The baker builds a balanced 4-triangle-leaf BVH once per mesh and traverses it
on GPU for nearest-surface queries and ray-parity inside/outside classification.
Its traversal prunes distant triangle ranges instead of scanning every triangle
for every voxel; worst-case geometry can still degrade toward linear traversal.
RGBA16Float stores local normal XYZ and signed distance W. The dense fallback
uses 0.25/2/16/128 MiB at R32/R64/R128/R256.

For volumes with sufficiently low occupancy, the default baker packs conservative
8^3 virtual bricks into a compact 3D atlas with 1-voxel halos (physical brick
pitch 10), and uploads a u32 virtual-to-physical page table. Triangle AABBs
expanded by four virtual voxels activate surface bricks. Signed meshes retain
all deep-interior bricks using BVH-accelerated CPU ray classification. GPU
sampling uses the page table and hardware trilinear filtering inside each brick;
missing exterior bricks return a far positive distance. The atlas is selected
only when its texture plus page-table memory is smaller than the dense fallback,
and GPU 3D texture limits are respected. This is portable shader-managed sparse
storage, not platform-dependent hardware sparse texture residency.

GpuSdf::read_asset explicitly reads back the baked texture and reconstructs
the dense field from active atlas bricks for SdfAsset::save. Missing exterior
bricks are materialized as finite positive-far texels during this explicit
editor/export operation.
GSDF0001 stores resolution, bounds, signed flag, geometry key and a SHA-256
payload checksum followed by tightly packed little-endian binary16 texels.
SdfAsset::load and upload avoid rebaking. The cache is in-memory and explicitly
cleared by the owner; reported bytes reflect resident atlas and page-table
allocations. No eviction policy is implemented.

Create SdfContactPipelines once, bind each field to SimulationBuffers, update
BoundSdfContact with SdfTransform, ContactMaterial and substep dt before
submission, and pass SdfContactHooks to GpuSolverScheduler::advance_frame.
The hooks add contact gradients after elastic gradients and project after
prediction/application. Sampling uses trilinear texture filtering in local
space; rigid transforms and positive uniform scaling are supported. Moving
surface velocity includes angular velocity. Nonuniform scale requires rebaking
transformed vertices. Ensure padding covers the contact margin and motion;
queries outside the texture bounds are skipped. Do not simultaneously register
the same geometry as a Stage 16 triangle collider. Automatic scene/editor SDF registration is not implemented. The GPU SDF
projection pass now traces a bounded conservative segment from the previous
cloth vertex position toward its candidate, sampling either the dense field
or the virtual-brick sparse atlas. Empty sparse bricks are crossed in bounded
sub-brick increments rather than treating their +65504 sentinel as a distance.
The sweep accounts for first-order collider surface velocity and falls back
to endpoint penetration correction. This is not a full continuous deformable
collision solver: initially penetrating vertices, rapidly rotating colliders,
and sweeps exceeding the iteration budget still require dedicated acceptance. Sparse GSDF serialization is not introduced: GSDF0001 remains
an intentionally dense interchange format. Sparse atlas construction uses CPU
mesh metadata and does not perform GPU-driven brick allocation. Hardware
performance comparisons and very large mesh stress tests remain to be done.
Projection hooks are not a full SDF-aware Planar-DAT separator implementation.
Tests in tests/sdf.rs cover size, closure policy, cache key, serialized asset
integrity and WGSL validation; GPU numerical and performance validation remain
required.



## Stage 19 — One-way Jolt coupling

Jolt remains authoritative. RigidHistory::capture records CPU snapshots after
each fixed update; supply virtual character capsules and other non-rigid-body
proxies as extra snapshots. Real rigid bodies take precedence by entity ID.
Collider-origin velocity includes the angular correction from center of mass.

RigidHistory::pack_at interpolates positions, rotations and velocities between
the latest two CPU snapshots. Sampling outside this interval clamps to the
nearest endpoint; no extrapolation is performed. New bodies appear at their
current pose, removed bodies disappear, and teleport/recreation requires
invalidate_previous after capture. Reset the history on world restart.

Provide conservative world-space QueryBounds for each deformable, including
motion and deformation margin. QueryBounds::from_positions and
QueryBounds::from_mesh construct a validated mesh AABB with a caller-provided
max_motion margin; RigidHistory::pack_at_mesh applies those bounds to
interpolated collider snapshots. The mesh helper uses the positions supplied
by the caller: for a live GPU-only deformable the caller must provide a
conservative displacement envelope or updated CPU bounds, rather than assuming
the initial rest mesh is a live dynamic AABB. Proxies overlapping the bounds
are sorted nearest first; compound children are flattened and
layer/owner/sensor filters are retained. The selection is CPU linear scanning,
not a spatial index.
The proxy buffer retains the Stage 16 ABI and configurable capacities.

Use GpuSolverScheduler::advance_frame_with_rigid with a callback returning
history.pack_at(sample_time, filter, material, bounds). The solver preflights
all substep packs before submitting a fixed tick. Each substep uploads its
own pack and submits before the next upload. The CPU and GPU clocks must share
the same time origin. For catch-up across multiple CPU ticks, advance the
deformable solver immediately after each CPU tick: the history stores only two
snapshots. Ordinary advance_frame retains its existing batched submission.

No impulses, forces or transforms are written back to Jolt. Existing rigid
vehicle bodies and dynamic objects are supported; virtual characters and
raycast wheels require caller-supplied proxies. App fixed-update wiring and
automated bounds extraction are not included. Mesh geometry is currently
copied/repacked per snapshot; static geometry caching is future optimization.
Tests cover interpolation, lifetime, teleport invalidation, selection and
invalid time/bounds; runtime GPU and scene validation remain required.


## Stage 20 — Bidirectional rigid/deformable coupling

The GPU solver provides both modes through
`graphon_deform::coupling::rigid_gpu::{RigidGpu, CouplingMode}`:

- **Hybrid**: CPU `graphon_physics::PhysicsWorld` (graphon_jolt) remains
  authoritative. `HybridCoupling::new` takes stable body IDs, a generation
  map, impulse limits, and a preallocated staging ring. `capture_jolt_bodies` imports
  the CPU sphere/box collider shape, orientation, linear/angular velocity,
  mass and inertia. Body removal/recreation requires a changed generation;
  stale packets never modify a replacement.
- **GPU-only**: `CouplingMode::GpuOnly` leaves rigid bodies and force/torque
  accumulators GPU-resident. `rigid_integrate` advances velocities,
  orientation and position at `AfterSubstep`. Neither the solver nor
  `RigidGpu` requests a staging readback. An explicit debugging/test copy
  of the body storage buffer is still possible.
- Both modes use the upstream tinyNeDO `rigid_couple.wgsl` contacts and
  reaction force with bounded fixed-point atomics. Reaction forces are
  **recomputed after each contact iteration**; only the final estimate is
  consumed for a substep rather than summing all nonlinear solver iterations.

### Fixed-tick execution contract

1. Initialize `GpuSolverScheduler`, `RigidGpu` (or
   `HybridCoupling`), and a `FrameClock` for one config.
   Set `RigidParams.dt = config.fixed_dt / config.substeps as f32`.
2. Call `GpuSolverScheduler::advance_frame_hybrid` with the mutable Jolt
   world, entity generation map, and `cpu_step` closure. The closure must
   execute the authoritative physics step **once per fixed tick**. Do not
   also step the same CPU world elsewhere for that tick.
3. At each tick boundary, the scheduler polls wgpu **without waiting**,
   applies completed reaction packets to Jolt, executes `cpu_step`, then
   captures the authoritative Jolt state in `RigidHistory`. Each GPU substep
   uploads its interpolated rigid pose and velocity at that substep time.
4. For every deformable substep the scheduler dispatches tinyNeDO and
   submits the GPU work. It then copies its 8 × i32 / body impulse
   accumulator to one preallocated staging slot **before the next clear**.
   No blocking readback occurs in the physics loop. When the ring is full,
   the next fixed tick is not submitted and must be retried after polling;
   packets are not silently dropped.
5. The consumer uses (tick, substep, entity ID, generation), rejects
   duplicates, future packets, stale packets and missing bodies, scales
   late reactions through `ReactionLimits::delay_damping`, applies capped
   linear impulse and angular impulse including center-of-mass offset.
6. The coupled path clears the separate Stage 16 scene collision buffer so
   the same rigid object is not counted twice. The caller must not re-add
   identical bodies through legacy collision options in the same step.

### Deliberate scope limits

The GPU rigid coupling accepts sphere, oriented box, capsule, cylinder and
cone snapshots from graphon_jolt. Capsule/cylinder/cone use the existing rigid
ABI: `vel_rad.w` stores radius, `half_kind.y` stores axial half-height, and
`half_kind.w` stores shape discriminants 3/4/5. Their SDF contact normals are
evaluated in local space and rotated with the body; cone normals use a finite
difference of its capped-cone SDF. No new GPU allocations per shape are needed.
GPU-only floor support for axial shapes is conservative, not exact.

This **is not a complete graphon_jolt GPU port**: Jolt joints, arbitrary mesh,
convex hull and compound rigid colliders, and full rigid-rigid ABD contact are
not exposed as supported by `capture_jolt_bodies`. Unsupported CPU collider
types are rejected rather than silently approximated. Coupling still uses a
scalar GPU inverse inertia; Jolt's full inertia tensor is not reproduced.
Rebuild the coupling when body count/order changes. Only identified,
non-sensor bodies may exchange forces. GPU-only body state is not mirrored to
Jolt. Hardware GPU validation has not been run for these newly supported
shapes.

### Acceptance checks

- `cargo test --locked -p graphon_deform --test coupling` validates
  Jolt snapshot conversion, force/torque response, generation and timestep
  guards, and Naga validation of all four WGSL compute entrypoints.
- `cargo test --locked -p graphon_deform --test coupling_gpu -- --ignored`
  requires a GPU. It verifies a heavy CPU Jolt box pushes cloth down and
  receives upward response, plus GPU-only gravity integration without an
  implicit CPU readback dependency.
- `.github/workflows/tinynedo-stage20.yml` builds the bridge and compiles
  both acceptance suites on CI. GPU tests are intentionally opt-in because
  GitHub-hosted CI runners need not expose a compatible physical adapter.

The supplied tests are the acceptance procedure, not a claim that they passed
on a machine without an available Rust runner or GPU.

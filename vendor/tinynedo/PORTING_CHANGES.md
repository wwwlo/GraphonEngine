# Porting changes

Upstream revision: d191873e9884e951caafde9fc64914d63d9a00c0.

| Upstream path | GraphonEngine path | Modification |
|---|---|---|
| LICENSE | vendor/tinynedo/LICENSE | Unmodified copy |
| NOTICE | vendor/tinynedo/NOTICE | Unmodified copy |

The six v2/v3 FP16, FP32 and manifest files under upstream weights/ are copied unchanged to vendor/tinynedo/weights/; Git blob IDs match UPSTREAM.md. No source files have been ported in stage 1. For each later source import record upstream path, destination, pinned revision and substantive changes. Preserve original copyright and attribution notices, retain Apache-2.0 for derived code, and add a prominent modified-file notice in each changed file (including translations to Rust/WGSL). Newly authored independent GraphonEngine code remains MIT. Do not replace original attribution with an MIT-only header.

## Stage 3

| Upstream | GraphonEngine (under crates/graphon_deform/) | Modification |
|---|---|---|
| uniforms.js; shader structs in physics_grad, planar_dat, tet_grad, tiny_nedo_v2 and tiny_nedo_v3_super | src/solver/uniforms.rs; shaders/abi.wgsl | Typed Rust ABI and extracted WGSL declarations |
| engine.js; engine.d.ts; step_sequence.js | src/solver/step_params.rs; src/gpu/pipelines.rs; src/gpu/storage.rs; src/gpu/buffers.rs | Typed options, binding schemas, storage records, indirect args and checked allocation |
| uniforms.js | tests/reference/uniforms.mjs | Unmodified reference packer (extension changed) |
| engine.js | tests/reference/step.mjs | Extracted packStepUniforms fixture harness |

All are derived from the pinned revision above. The generated fixture binaries contain synthetic test data, not model weights.
## Stage 4

Original V3 binaries and manifest remain unchanged in vendor/tinynedo/weights. The new Rust loader in crates/graphon_deform/src/solver/weights.rs implements validation, SHA-256 integrity and conversion; gpu/weights.rs owns the shared device-context cache. No additional upstream code or weights are copied.

## Solver scheduler

| Upstream | GraphonEngine | Modification |
|---|---|---|
| step_sequence.js | crates/graphon_deform/src/solver/schedule.rs | Typed streamed dispatch order, fixed-tick clock, bounded iteration and catch-up settings |
| step_sequence.js; engine.js | crates/graphon_deform/src/solver/gpu_schedule.rs | Persistent prediction/update bindings, fixed-time inputs, per-tick queue submission and geometry publication |


## Numerical conformance

The original pinned conformance goldens, manifests, fingerprints, tolerances,
README, compare.mjs, scenes.mjs, pack_scenes.mjs, lib/tnpk.mjs, .gitignore and
mesh.js are copied byte-for-byte (verified Git blob SHA). A minimal local
package.json selects ES modules without dependencies. The Rust test runner
under crates/graphon_deform/src/solver/gpu_schedule/conformance.rs adapts the
upstream run_webgpu.mjs and TNPK format to GraphonEngine's production wgpu
solver. Original Apache-2.0 notices remain applicable.


## Stage 13 — Cosserat Hair / Elastic Rods

| Upstream | GraphonEngine | Modification |
|---|---|---|
| `shaders/rod_grad.wgsl` | `crates/graphon_deform/shaders/rod_grad.wgsl` | Ported axial stretch, discrete curvature bending, cross-wind drag and tapered ribbon extrusion from pinned upstream. Extended bending with authored rest curvature; added per-segment material directors, signed torsion after parallel transport, kinematic root orientation, angular damping, diagonal-implicit torsional stabilization and bounded per-substep frame rotation. Ribbon extrusion was generalized from fixed `num_strands * nodes_per_strand` topology to explicit per-node prev/current/next mappings, allowing variable-length GraphonEngine chains. |
| rod setup in `demo.js` | `crates/graphon_deform/src/rods/mod.rs` | Re-authored as typed Rust preprocessing/components for arbitrary variable-length chains, physical nodal mass/torsional inertia, CSR hierarchy, root targets and character capsule integration. |

The upstream rod shader did not provide a torsional rotational degree of freedom;
the director/twist state and its GPU integration are GraphonEngine extensions.
The modified WGSL file carries an explicit pinned-revision and modification
notice in its header.

## Stage 14 — Tearing and Elastoplasticity

| Upstream | GraphonEngine | Modification |
|---|---|---|
| `shaders/tear_plastic.wgsl` | `crates/graphon_deform/shaders/tear_plastic.wgsl` | Ported per-face stretch fracture, residual `face_dm_area` relaxation and hinge failure from the pinned revision. Added explicit deactivation/split modes, time-scaled plasticity, progressive edge weakening, edge fracture state, live-edge removal, bounded typed damage events and overflow reporting. |
| tear preset, tear uniform packing and `afterSubstep` scheduling in `demo.js` | `crates/graphon_deform/src/damage/mod.rs`; `src/solver/schedule.rs`; `src/solver/gpu_schedule.rs`; `src/gpu/simulation_buffers.rs` | Re-authored as typed Rust configuration and runtime integration. Damage stages run after `FinishStep`. GraphonEngine adds safe CPU-side dynamic vertex splitting, adjacency/hinge regeneration, local fine/coarse/super multigrid rebuild, render-index regeneration, velocity/mass preservation and pooled dynamic topology capacity. |
| torn-face culling behavior in `demo.js`/render path | `GpuSolverScheduler::damage_render_topology`; `TopologyUpdate::render_indices` | Separates upstream element culling from full dynamic material separation. The former publishes live GPU face state; the latter returns remapped triangle indices referencing duplicated crack vertices. |

The upstream demo performs element deactivation only; the dynamic vertex split,
multigrid repair, allocation strategy and typed damage-event system are
GraphonEngine extensions. The modified WGSL file carries the pinned-revision
and modification notice in its header.

## Stage 15 — Simulation Cage and Render Mesh

| Upstream | GraphonEngine | Modification |
|---|---|---|
| `shaders/upsample_cage.wgsl` | `crates/graphon_deform/shaders/upsample_cage.wgsl` | Ported the 48-byte cage binding and coarse-to-fine local-frame deformation. Added robust frame fallback and a renderer-facing output path independent of solver dispatches. |
| `shaders/normals.wgsl` | `crates/graphon_deform/shaders/normals.wgsl` | Ported GPU fixed-point normal accumulation. Extended it with UV-derived tangent and bitangent accumulation, Gram-Schmidt orthogonalization and tangent handedness. |
| 4x Loop cage construction in `demo.js` | `crates/graphon_deform/src/render_mesh/mod.rs` | Re-authored as typed Rust preprocessing with crease-preserving Loop stencils. Added arbitrary imported high-poly surface binding using closest-triangle barycentric coordinates plus a local-frame rest offset. |
| post-solver upsample/normal dispatches in `demo.js` | `GpuSolverScheduler::reconstruct_render_mesh` and optional render buffers in `SimulationBuffers` | Render-only compute work is submitted explicitly after physics and is excluded from `StepPlan`, `NedoUniforms` and multigrid counts. Added GPU tangent output and index/UV publication. |

The upstream demo generated its fine topology from the simulation surface.
GraphonEngine additionally supports an independent imported render mesh and
keeps its vertex/face counts outside all Neural Solver dimensions.


### Stage 20 — Rigid/deformable two-way coupling (2026-12-09)

- Ported upstream `shaders/rigid_couple.wgsl` to
  `crates/graphon_deform/shaders/rigid_couple.wgsl` under Apache-2.0.
- Added bounded fixed-point force/torque atomic accumulation, robust sphere
  normal at a coincident center and bounded contact penetration.
- Split the integration into CPU-Jolt-authoritative Hybrid (asynchronous,
  preallocated per-substep readback ring, generation/tick guards) and a
  GPU-resident rigid path without implicit CPU readback.
- Added interpolation of Jolt transforms/velocities at every GPU substep
  through `RigidHistory`, plus bidirectional coupling smoke tests.
- Original upstream GPU-only rigid integration is intentionally distinct
  from a complete graphon_jolt GPU port, particularly for rigid-rigid
  collisions, arbitrary colliders and joints.

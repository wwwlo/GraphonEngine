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

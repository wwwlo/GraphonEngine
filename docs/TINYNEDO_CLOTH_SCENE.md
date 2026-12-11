# tinyNeDO Cloth test scene

Open `assets/scenes/tinynedo_cloth_test.ges` in GraphonEngine and press **Play**.

## Contents

- **Cloth A (left, entity 10):** 9×9 preset cloth mesh, rotated vertically, pinned at vertices **0** and **8** to scene groups **101** and **102**. Uses 4 substeps, 5 iterations, self-collision, and wind with turbulence.
- **Cloth B (right, entity 20):** independent instance of the same preset cloth asset; drops onto a **static rigid sphere** (entity **201**) without any attachments or wind.
- **Floor:** static box collider, shared by both tests.
- **Frame:** visual top bar and two posts next to Cloth A. Pins are separate editable groups.

The scene references existing assets:
- `assets/deformables/presets/cloth.gdf` — GPU simulation grid.
- `assets/deformables/presets/cloth.gltf#cloth` — rendered mesh.
- `assets/deformables/materials/fabric.gdfm` — physical material explicitly assigned to both cloth entities in the scene.

## Expected in Play

1. Cloth A stays attached at both upper corners; its lower edge responds to gravity and wind.
2. Cloth B falls and contacts the sphere/floor rather than passing through rigid geometry.
3. Both cloth panels deform independently despite reusing a single source asset.
4. Normals, shading, shadows and bounds follow the deformation. Stop/Play restores the starting mesh.

This test scene uses the existing cloth preset (tearing disabled); use the Inspector to configure tearing/plasticity for fracture-specific testing. GPU results depend on the active renderer, compute backend and available solver resources; YAML loading alone does **not** prove successful GPU simulation.

## Focused smoke test

```powershell
$rust = 'C:\Users\Lis\.rustup\toolchains\stable-x86_64-pc-windows-msvc\bin'
$env:PATH = "$rust;$env:PATH"
& "$rust\cargo.exe" check --offline --locked -p graphon_app --test tinynedo_cloth_scene --jobs 1
```

The test checks scene deserialization, topology asset references, pin binding IDs, independent runtime handles and scene round-trip. It does not replace a real Play/GPU acceptance test.

## Uncapped realtime scheduling and conditional damage snapshots

The Play cloth runtime keeps independent fixed-step clocks. Every frame retains
elapsed time up to the existing 250 ms debt cap, including during GPU
backpressure and actual topology readback. Objects with more whole overdue
ticks are scheduled first (stable order for ties). Each due object retains a
base tick; a shared bounded catch-up allowance allocates up to four total ticks
to an overdue object, reduced by queue depth. No render FPS cap is imposed.

Damage-enabled cloth uses a persistent structural event stream, sized to hold
all faces, edges and hinges for the current topology. The regular asynchronous
probe copies only a 16-byte header into a staging buffer in the frame command
batch. A pending probe does not block the solver. An empty probe never triggers
a full snapshot. If later ticks ran while the header was pending, the runtime
probes again even on a zero-tick frame. Plastic relaxation and progressive edge
weakening remain GPU-resident; streaming mode omits redundant per-face plastic
notifications, while legacy synchronous callers retain them.

A positive header triggers an authoritative full snapshot after all submitted
ticks of that object. The same encoder drains the event header only after
copying event records, positions, velocities, inverse rest matrices, face
areas, hinge weights and edge damage. Only this object's simulation is frozen
until the snapshot is applied. Structural changes may therefore be published
a few frames after GPU detection; the rebuild uses the latest state, never the
older header-probe state. Overflow or failed readback is a visible runtime
error rather than silently discarding events. GPU topology rebuild and
explicit scene reset create a fresh stream.

CSV fields distinguish header traffic from full snapshots:
cloth_damage_probe_requests, cloth_damage_probes,
cloth_damage_probe_pending_objects, cloth_damage_structural_events,
cloth_total_backlog_ms and cloth_backlog_object. Existing
cloth_damage_pending_objects now measures actual full-snapshot blocking,
and cloth_fixed_step_budget is the maximum allocated per-object budget
in the frame.

GPU acceptance tests:
- graphon_deform / scheduler_gpu / gpu_streaming_damage_retains_events_without_freezing_quiet_ticks
- graphon_app / tinynedo_cloth_scene / tinynedo_quiet_damage_stream_uncapped_clocks_gpu
- graphon_app / tinynedo_cloth_scene / tinynedo_full_scene_solver_fracture_bounds_and_blas_gpu

The uncapped clock test drives 120/240 Hz frame cadence with actual GPU work,
but is not a wall-clock FPS benchmark.
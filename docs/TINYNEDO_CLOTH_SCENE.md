# tinyNeDO Cloth test scene

Open `assets/scenes/tinynedo_cloth_test.ges` in GraphonEngine and press **Play**.

## Contents

The expanded scene contains eight independent 9x9 cloth instances. The original
three-object workload is preserved byte-for-byte in
`assets/scenes/tinynedo_cloth_baseline.ges` for repeatable FPS/profiler comparisons.

| Cloth (entity) | Scenario |
| --- | --- |
| A (10) | Two pinned corners, turbulent wind, fabric. |
| B (20) | Free fall onto static sphere and floor. |
| C (30) | DynamicVertexSplit under tensile loading. |
| D (40), E (50) | Offset transparent denim/silk layers falling onto an inclined rigid box (401); inter-object VT/EE contacts and transparent rendering. |
| F (60) | Four-corner canvas hammock, dynamic sphere (605) falling onto it. |
| G (70) | Anisotropic denim, plastic relaxation enabled and tearing disabled. |
| H (80) | ElementDeactivation under tensile loading. |

All use the existing cloth.gdf and cloth.gltf preset. Materials use their own
.gdfm asset references. In Play, inspect independent deformation, rigid and
inter-object contacts, plasticity, damage, transparent rendering, shadows,
dynamic bounds and reset on Stop/Play. The falling sphere is a dynamic rigid
body; this scene alone does not establish two-way cloth-to-rigid force feedback.
Neither successful YAML loading nor a transparent flag proves correct
multi-layer motion-vector composition or physical GPU results.

The full-scene GPU fracture acceptance test loads the expanded scene. Fixed
workload FPS, profiler and quiet-clock tests use the original baseline scene.
Do not compare extended-scene FPS directly with historical three-object FPS.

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
## Fused neural dispatch, peer geometry batching and CPU/GPU queue profiling

The production V-cycle fuses NedoEncode with NedoRestrict and NedoUpdate
with NedoProlong on all three shader tiers. The override constants are enabled
by production pipeline construction; historical source modules keep their
13-dispatch schedule. The fused V-cycle uses 11 dispatches, preserves
fixed-point coarse accumulation and the debug h0 intermediate, and leaves
global synchronization boundaries before coarse/neighbor-dependent phases.
Profiler NedoEncode and NedoUpdate timings now include the fused work;
NedoRestrict and NedoProlong have zero dispatches and no separate timestamp.
Do not compare the individual fused kernel times without their eliminated
predecessors/successors; compare the full cycle.

Peer geometry expansion combines up to three independent mesh sources in
one 2D dispatch, processing their triangles and edges into disjoint ranges
of the shared scene-domain buffers. The X dimension covers primitives, Y
selects a source object. Devices without four bind groups, eleven storage
bindings and three uniform bindings use the legacy expansion. Empty domains
also retain the legacy path. The global hash and contact query boundaries
remain unchanged. This is not a packed multi-object neural V-cycle: the
per-object solve order and inter-object contact dependencies remain intact.

Contact diagnostics are captured and sticky overflow/motion cleared in the
shared frame command batch. Mapping starts only after submit; subsequent
overflows belong to the next epoch.

CPU phase accounting separates exclusive setup, solver wall, topology,
reconstruction, readbacks, publication and final batch flush. Batch
encode/submit/map columns are inclusive breakdowns, not additional wall
time. GPU profiling records observed graphics queue completion markers before
and after swapchain acquire, including the original completed frame ID,
oldest pending age, callback latency, acquire attempts, acquire call time,
recovery time, actual present mode and the overhead of nonblocking polling.
The markers are bounded to 64 and no additional GPU submission or blocking
wait is introduced. Callback latency includes scheduling and polling; it is
not an isolated GPU execution timestamp. Queue observations are absent when
GPU profiling is disabled. Compare acquire with queue depth and completed
frame IDs; do not infer exact compositor/GPU wait durations from callbacks.

Tests: tiny_nedo_gpu_conformance; tiny_nedo_gpu_kernel_benchmark with
GRAPHON_NEDO_BASELINE_REF=76fa27f6; forced_vt_ee_overflow_matches_unbounded_reference;
peer_batch_matches_legacy_gpu; profiler CSV tests.
## 180 FPS optimization: exact inter-object hierarchy and deadline spreading

The centroid spatial hash and its per-query large-primitive full scans have
been replaced with a GPU-resident implicit binary AABB hierarchy, eight
primitives per leaf. Bounds are independently refitted from the current
expanded peer geometry, and stackless DFS rejects nonoverlapping subtrees.
Uniformly owned nodes can reject the local owner before leaf traversal.
Unlike the old centroid hash, build/query do not depend on a matching cell
size or a maximum primitive extent. Mixed owner nodes and deleted primitives
remain conservatively handled. This is a fixed topology hierarchy, not a
SAH/Morton-sorted BVH; the direct refit costs O(N log N) in the worst case.

The persistent source bindings are reused while object IDs, buffer identities
and primitive counts remain unchanged. Other owners' positions are immutable
during the current sequential owner solve, so their expanded geometry and
BVH are reused across every substep of that call, including catch-up ticks.
A new owner solve refits again. Local candidates are always current; no
stale local pair list, distance cutoff approximation or motion extrapolation
is introduced. Peer geometry sources are collected at render-frame start,
so topology replacements become visible to other owners at the next
source collection, as in the previous runtime. Cross-owner parallel
neural dispatch is not introduced.

VT and EE queries share a single 2D dispatch with per-domain traversal and
local gradient accumulation before atomics. Separate-domain fallbacks remain.
The previous clear/insert hash stages no longer exist. GPU detail profiling
records PeerExpand, PeerRefitVT, PeerRefitEE, PeerQueryCombined (or separate
PeerQueryVT/PeerQueryEE on single-domain paths). CSV counters record refits,
reused substeps, query dispatches, timestamp pairs and expected pairs.

The V-cycle now uses nine dispatches: NedoReduce clears super_acc,
NedoCoarse1 emits super restriction directly, and NedoEncode cooperatively
evaluates eight vertices per 64-thread workgroup. Packed FP16 weights and
FP32 ordered normalization/accumulation are preserved. Historical shader
sources retain their own dispatch geometry and fusion flags for A/B.

At high render rates a soft per-frame owner-slot allowance spreads due
fixed ticks, with debt priority and a deadline bypass at two overdue ticks.
The step remains 1/60 s; owners are never advanced early, and delayed ticks
remain queued. This changes presentation-frame grouping, not the solver's
configured iterations/substeps. The no-work path skips scheduler/binding
construction for already reconstructed streams while still collecting damage
and contact readback state.

Acceptance: 180 FPS means 5.556 ms average wall frame time with >=99% of
required physical ticks, no lost simulation time, and active inter-object
contacts. An offscreen benchmark is not a swapchain/interactive FPS test.
The fixed-cadence 180 Hz clock test checks scheduling only. The physical-GPU
peer_bvh_gpu test compares contact gradients with exhaustive all-pair
enumeration (including large primitives, deleted primitives, non-power-of-two
counts, full owner IDs and mismatched old hash cell sizes), then compares
GPU timestamps against immutable 1b34300e. Tests do not establish worst-case
acceleration for fully overlapping geometry.
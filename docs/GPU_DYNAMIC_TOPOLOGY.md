# GPU dynamic cloth topology and multigrid reference transaction

This branch introduces a GPU-only topology transaction and a deterministic two-level hierarchy builder. The reference core is physically GPU-tested. The latest Play integration is described at the end of this document; earlier boundary descriptions record historical milestones.

## Device-resident transaction

- `gpu::dynamic_topology::TopologyLayout` defines capacity-strided topology
  storage. For fixed material faces that only split/deactivate, `for_cloth`
  reserves at most three edges per face and initial vertices plus three
  vertices per face. Allocation is checked against the adapter limits.
- `VertexState`, `FaceState`, `EdgeState` preserve current/previous positions,
  velocities, rest data, pins, material lineage, face inverse rest matrices,
  fibers, face area, damage and hinge weight.
- `GpuTopologyRebuild::encode` records four logical phases: connected corner-fan
  reconstruction and fine CSR, coarse graph, super graph, conditional commit.
  A split preserves material-vertex mass by incident face area. Unsplit
  interior crack tips retain the fracture flag; separated boundary edges
  preserve accumulated damage. The old state is immutable during reconstruction.
- New render indices and DrawIndexedIndirect arguments are produced on the GPU.
  The authoritative state buffer has INDEX and INDIRECT usage.
- The fine CSR contains sorted, unique symmetric adjacency and self entries.
  Both hierarchy levels implement the deterministic full bounded BFS algorithm
  of `ClusterGraph::build`, with reciprocal sizes and quotient CSR.
- Commit copies topology and all three graph outputs only if all candidate
  statuses are successful. Failed candidates do not replace the previous
  committed state or hierarchy. Header status 1 means invalid input, 2 means
  exhausted capacity. Zero graph counts mean no successful publication yet.

No CPU readback, CPU allocation, or host decision is required between these
four logical phases. Initial state upload is CPU-authored; the integration test
then produces a fracture flag with a GPU compute pass and runs repeated
transactions without intermediate host mapping.

## Acceptance

```powershell
cargo test --offline --locked -p graphon_deform --test multigrid_rebuild_gpu -- --include-ignored --test-threads=1 --nocapture
```

Tests validate both WGSL modules, compare the two hierarchy levels against
the CPU full-build oracle on multiple successive input graphs, verify a
two-triangle fracture on a physical GPU, check mass/lineage/velocity/pins,
plastic face data, edges, indices and graph contents, and exercise a
capacity failure after a successful transaction.

## Initial reference integration boundary (historical)

The topology transaction and hierarchy construction currently use one
invocation per reference build. This is intentionally deterministic for
numerical verification; its worst-case runtime and large-mesh GPU watchdog
behavior are not established. The commit is parallel. The reference hierarchy
is a complete rebuild, not the existing CPU local reclustering policy.

The active solver still uses `SimulationBuffers` structure-of-arrays storage,
host `TopologyCounts` and direct workgroup dimensions. The active runtime
still collects the asynchronous damage snapshot and performs CPU topology
reconstruction. The new packed GPU state is not yet a replacement for those
buffers. There is no claim of a GPU-resident Play path, rendering/BLAS
integration, high-poly cage fracture, real-time performance, or original
local-rebuild trajectory parity.

The production adoption requires a GPU SoA publication bridge (including
optimizer/pin/collision state), GPU count/uniform and indirect-dispatch
generation, scheduling after structural damage, GPU render/cage publication
and capacity-safe contact/BLAS updates. These must be tested with physical
fracture events in the real solver before removing the CPU path.

## Native neural V-cycle publication

`GpuMultigridPublication` copies committed Fine/Coarse/Super CSR sections into
persistent native SoA graph buffers and derives `NedoUniforms`, `SuperParams`,
and all 13 indirect dispatch argument records from GPU headers.
`MultigridCycle::new_gpu_rebuilt` uses the ordinary production shader pipelines,
weights and scratch buffers with those graph bindings. It retains the indirect
buffer in cached bindings. The original constructor and direct schedule are
unchanged. The reserve must accommodate the worst-case active vertex count at
every level (including isolated vertices). Before the first successful
publication, the generated neural dispatches have zero workgroups.

The physical-GPU acceptance test executes both the original and the fractured
hierarchy with the same native neural bind groups in one command submission,
without reading back graph data between operations. The 64 -> 66 vertex test
crosses the 64-thread workgroup boundary and compares native neural updates
against independent CPU-built graphs for FP32, FP16 and FP16 Subgroup.

The active Play physics stage counts, damage detection/pack/scatter integration,
collision, render and BLAS paths are still separate from this neural publication.

## Native GPU-resident physical cloth scheduler

`GpuResidentCloth::allocate` reserves native solver streams for the fixed
material-face upper bound, plus persistent transaction and hierarchy buffers.
`GpuResidentClothScheduler` runs the existing production StepPlan, prediction,
self-contact, elastic, V-cycle, DAT, plasticity and fracture shaders. Host
step uniforms still supply material and time inputs, but active counts are
patched from the committed GPU topology header before every substep.

After the native structural damage stream becomes nonempty, the GPU generates
indirect arguments, packs the current native position/history/face/damage
records, reconstructs topology and hierarchy, then conditionally scatters
the result back into the same native allocation. New vertices inherit
per-vertex optimizer history and pin targets from the transaction source.
Only successful transactions drain the structural events. Quiet substeps
use zero indirect workgroups for pack/rebuild/scatter. The committed GPU
hierarchy is published in native SoA form. No topology or physics readback
is needed between substeps, even in one fixed-tick submission.

Physical test: a pinned four-triangle cloth fan is stretched, the original
TearEdges kernel emits real fracture events, and the original physical solver
continues for three fixed ticks (two substeps each). FP32, FP16 and FP16
Subgroup all split 5 -> 12 vertices, preserve mass, pin state and plastic
data, and advance unpinned split vertices under gravity. The final quiet
step performs zero topology rebuild workgroups.

Remaining production boundary: this is an explicit native solver mode, not
yet selected by graphon_app Play. External hooks that assume CPU active
counts (including the current inter-object contact and animation paths) are
not accepted by this mode. The renderer still expects CPU topology,
high-poly cage clipping and BLAS metadata. Native GPU indices and draw
arguments are available, but not yet used by those consumers. The
rest-exclusion radius remains a host material/step option; the current
runtime's CPU-derived post-fracture radius policy has not been ported.
The graph reference builders remain single-invocation; large-mesh timing
and interactive acceptance are not established. Graph SoA copy operations
currently still record on quiet substeps (no actual topology rebuild).

## Stable GPU visual cage for dynamic fracture

`FractureAwareCage::prepare_gpu` prepares a fixed triangle-corner render
layout once in the intact rest mesh. It preclips potential material crack
edges using the existing finite-edge clipping algorithm, preserves
barycentric source attributes and material surface ranges, and builds
visual fan adjacency annotated with shared physical corner comparisons.
This trades a larger initial visual allocation for stable indices and no
runtime topology-dependent renderer allocations.

`GpuResidentRenderCage` resolves those visual fans on the device, using
the current native face corner IDs. Intact fans share one representative
position and a smooth normal/tangent frame; separated fans reconstruct
independently. Four parallel kernels weld fans, reconstruct positions,
compute triangle frames and smooth per-fan frames. The last published
render position stream is retained exactly for motion history, including
frames with fracture. The fixed index list is compatible with the existing
CPU-authored renderer topology ABI without needing per-fracture host data.

Acceptance: a visual triangle crosses a radial material edge in a
four-triangle simulation fan. Rest-space preclipping produces three
triangles, preserves area and interpolated source attributes. The native
solver fractures the fan, a GPU-only test producer opens one separated
triangle, and the visual cage reconstructs without host rebinding.
The test verifies three disconnected visual slot pairs, orthonormal
frames, and the exact previous-render position stream on RTX 4070 Ti.

Limitations: this is a fixed preclipped layout, not identical to the
legacy on-demand clipping representation. The prepass inherits the
existing nearest-owner / finite-edge clipping limitations for arbitrary
nonlocal or overlapping visual projections. Fan processing is parallel
across visual vertices, with serial union and smoothing within each fan.
Large-mesh performance, actual graphon_app Play selection, raster/BLAS
consumption, animated pin targets and inter-object active counts still
require end-to-end acceptance.

## Multi-workgroup deterministic hierarchy rebuild

The hierarchy rebuild now records five stages per level: parallel CSR row
validation, ordered bounded BFS membership, parallel quotient adjacency
construction, compact row-prefix scan, and parallel CSR fill. Disjoint
scratch intervals are sized by the sum of input member degrees, requiring
only O(nnz) extra words. Sorted unique output and reciprocal cluster sizes
retain the CPU full-build contract. The resident damage bridge generates
separate serial and capacity-parallel indirect arguments, both zero for
quiet substeps. No host count or readback is introduced.

GPU acceptance covers a 544-vertex grid, disconnected grid, high-degree
star, isolated vertices, and repeated rebuilds for cluster targets
1/1, 5/7 and 32/8. All 15 valid transactions match the CPU oracle at both
levels; three asymmetric inputs are rejected. The previous native solver,
GPU fracture, rollback and render cage tests also pass.

BFS membership and the compact prefix scan remain single-invocation to
preserve the exact ordered policy. Dynamic physical topology construction
itself remains serial. This is not a measured real-time speedup; large
cloth timings and watchdog limits remain to be established.

## Material-lineage animation and resident batched scheduling

The material-space animation target stream retains the authored vertex count.
A device pass expands it through the current topology lineage into physical
hard/soft pin targets and fractional visual targets. The native cage uses
fractional skin blend without applying a second physical pin displacement.
The resident scheduler shares the existing rigid pose atlas, fixed-clock
interpolation and staged frame-batch uploads. Final visual targets expand
even on zero-tick frames. Reset epochs require recreating the resident owner
rather than overwriting just the original vertices. Inactive edge slots
are invalidated on the GPU for reserved-range peer BVH consumers.

Acceptance: after actual solver-generated fracture, all four hard-pin copies
track the moved target. The test verifies physical and visual target values
for all 12 live vertices, two ticks in one submission, no intermediate maps,
and clearing animation on a zero-tick frame. All 14 GPU/reference tests pass.

## Play integration and inter-object active counts

DynamicVertexSplit with tearing enabled selects the resident owner and stable
GPU visual cage during instance construction. Other tearing modes retain their
legacy paths. The resident branch uses frame-batched scheduler bindings, rigid
pose atlas, material-lineage animation, existing fixed-clock budgeting and
renderer publication. It does not schedule damage header or damage snapshot
readback. Contact diagnostics are still asynchronous and are not topology
readbacks. Peer BVH source dimensions use reserved edge ranges with invalid
inactive slots; VT and EE local queries read actual counts from the GPU state
header. Legacy peer owners supply their existing counts through a small buffer.
The immutable visual topology is published through the existing renderer ABI,
including the normal, tangent and previous-position streams. Diagnostic callers
use live_gpu_topology instead of the legacy CPU-count accessor.

Acceptance status: the core animation and topology suite passed 14/14 on
RTX 4070 Ti. The initial application compilation identified an extraneous
argument in the legacy render-rebuild call; it has been removed. The repeat
application build was blocked by the shared Cargo artifact lock. Full-scene
fracture, peer-contact, raster, software triangle BLAS and profiler acceptance
are not established by the core tests and must not be reported as passed.
The adapted full-scene test observes the GPU header only for acceptance and
requires physical vertex growth with unchanged visual slot capacity.

Remaining boundaries: serial physical topology reconstruction and ordered
cluster BFS/prefix scan; full rebuild rather than local-recluster trajectory
parity; preclipped visual allocation overhead and finite-edge limitations;
rest-exclusion radius still derives from the initial prepared mesh; quiet
substeps retain graph publication copies. ElementDeactivation is not migrated
by this change. Large-mesh timings and the 180 FPS target remain unmeasured.
The branch exposes software triangle tracing, not a hardware BLAS backend.
## Play acceptance results (commit 3c9af1a4)

The repeat graphon_app build succeeded. Full-scene physical GPU acceptance
passed on RTX 4070 Ti: tick 1, physical vertices 81 -> 85, fixed visual
slots 384 -> 384, committed topology generation 0 -> 3. The test exercised
peer hooks and the real renderer including software triangle BLAS.
The same compiled test executable passed GPU timestamp profiling and all
three uncapped clock cadences (120/180/240 Hz). Every object advanced 119
ticks with zero dropped time, zero damage header probes, zero structural
snapshots, and zero damage-blocked frames. This establishes cadence
correctness, not measured interactive FPS. Logs are retained under
logs/builds/gpu_dynamic_topology_play_*.log. Subsequent core changes require
their own validation.

## Commit-conditional publication and post-fracture exclusion radius

The transaction header word 11 now contains the squared rest-space
exclusion radius computed from the average length of the committed edge
set, including duplicated boundary edges. It is patched into the native
SimParams uniform before each physical substep. This follows the CPU
full-rebuild formula using GPU FP32 arithmetic. Failed transactions retain
the prior header. SimParams COPY_SRC is enabled for diagnostic acceptance.

Three parallel publication passes copy fine, coarse, and super CSR data
into the native graph streams only after a committed transaction; the
same indirect dispatch condition controls neural uniforms and schedule
publication. Quiet and failed substeps execute zero publication workgroups.
Initial publication retains the existing direct-copy path. The GPU test
writes a sentinel into an unused native CSR row and verifies that a quiet
substep does not overwrite it. Radius tests compare against independently
computed CPU edge lengths and verify the actual native solver uniform.
The former reserved-word assertion was updated to check its new value.

GPU acceptance: 14/14 multigrid/topology/animation tests and 1/1 peer BVH
oracle/benchmark test passed on RTX 4070 Ti. The peer test changes the live
header from 100 to 73 vertices without reallocating or changing dispatch
dimensions, verifies zero gradients outside the active range, and matches
the exhaustive oracle to within 5.69e-14. Full-scene Play tests passed on
the preceding application build; the new core changes are verified by
physical GPU tests, not by a fresh full application build.

Remaining: ordered BFS membership and prefix scan, serial physical
topology reconstruction, non-dynamic tearing modes, large-mesh stress
tests and measured real-time performance. Do not equate synthetic clock
cadence or the standalone peer BVH benchmark with achieved scene FPS.

## Hierarchical parallel CSR prefix scan

The sequential row prefix loop is replaced by three GPU phases:
64-thread inclusive block scans, cooperative scan of block totals, and
parallel application of the exclusive block offsets. The block totals
reuse the BFS queue scratch after quotient construction; no extra buffer
or host readback is required. The cooperative pass assigns contiguous
ranges of blocks to its 64 lanes. Its per-lane serial span is bounded by
ceil(vertex_capacity / 4096) blocks. Overflow and zero live-row counts
propagate a failure sentinel, preventing publication of an invalid CSR.
The existing GPU indirect transaction gate controls all three passes.

Hardware acceptance: 15/15 multigrid/topology tests on RTX 4070 Ti.
The new regression exercises 36 transactions with a fixed 8257-vertex
capacity, sizes 1/63/64/65/127/128/129/4095/4096/4097/8193/8257,
variable row degrees, disconnected components and targets 1/1, 3/5,
16/7. Both hierarchy levels match the CPU oracle across shrink/regrow
cycles. Existing fracture rollback, quiet-step publication, animation,
render cage and FP32/FP16/subgroup neural tests pass.

The scan retains one cooperative block-total pass with bounded per-lane
loops, not a fully recursive device-wide scan. Ordered BFS cluster
assignment and physical topology reconstruction remain serial. No
full application rebuild or real-time performance measurement was
performed for this change.

## Parallel physical fine-CSR reconstruction

The topology transaction now separates candidate face/edge construction
from parallel fine adjacency rebuilding. A per-vertex atomic cursor
buffer is initialized with self degrees, counts both endpoints of each
active edge, and serves as the scatter allocator. The hierarchical scan
uses 64-lane blocks and reuses the expired fan-head scratch. Each row
is sorted and checked for duplicate neighbors and exact cursor coverage.
The fine graph status remains invalid until final validation succeeds;
commit additionally checks this status. The native indirect transaction
gate skips all fine reconstruction workgroups on quiet substeps. The
additional cursor allocation is 4 * (vertex_capacity + 1) bytes.

Acceptance: 16/16 GPU/reference tests on RTX 4070 Ti. The new large
topology test starts with 1025 disconnected quads (4100 vertices),
marks 513 interior edges in a device-only producer, and runs two
transactions with no intermediate readback. The committed mesh grows
to 5126 vertices and produces 16402 fine CSR entries. The exact index
stream and both neural hierarchy levels match the independent CPU
oracle constructed from the expected triangles. Existing numerical,
animation, rollback, quiet-publication and render-cage regressions pass.

Remaining limitations: physical fan discovery/vertex split and edge
emission remain ordered on one GPU invocation. Cluster assignment
retains exact ordered BFS; block scan and quotient/CSR construction
are parallel. Additional dispatches and atomic scatter need measured
performance acceptance. The application executable has not been
rebuilt for these latest two changes.

## Parallel vertex fan splitting and edge/hinge emission

The initial ordered incidence validation constructs at most two material
neighbor links per face corner, reusing temporary area and target scratch.
One GPU invocation per source vertex discovers connected fans using
minimum-corner union-find, accumulates area and assigns local fan ordinals.
An ordered allocation pass reserves the exact duplicate vertex IDs.
Parallel emission preserves position/history, optimizer lineage, pin
state and nodal mass. The original source-vertex and ascending-corner
ordering is preserved, rather than using nondeterministic atomic IDs.

Edge classification is parallel over the source edge array, with zero,
one or two output edges and at most one hinge per source edge. A compact
ordered allocation pass computes non-overlapping edge/hinge ranges.
Parallel emission preserves the source order, boundary damage state,
interior hinge weights and opposite vertices. Additional allocation
is eight bytes per reserved edge; existing vertex cursor and corner
scratch are reused. The GPU transaction gate covers every pass.

Validation: standalone Naga succeeds. All 17 tests pass on RTX 4070 Ti,
including 513 simultaneous cuts, exact index/edge/hinge oracle checks,
per-material-vertex mass conservation and native neural/animation/render
regressions. A distinct edge-capacity exhaustion test confirms that
vertex allocation can succeed while the edge allocation fails, without
changing the authoritative topology or published hierarchy; retry with
the same allocations succeeds.

Remaining serial GPU work includes initial incidence validation and
adjacency setup, the ordered duplicate/edge/hinge allocation scans,
the rest-radius and draw-index finalization, and bounded BFS cluster
assignment. The additional dispatches have not been benchmarked for
real-time performance. No fresh full graphon_app build was performed
for this change.

## Parallel incidence, deterministic allocations, component clustering and deactivation

Atomic face-slot ownership detects duplicate and missing edge incidences
in parallel. The vertex incident lists are assembled with atomic exchange
and sorted locally before fan processing. Face and vertex records are
copied concurrently; each corner resolves its two material neighbors
from the validated edge ownership. The authoritative state and all three
graphs remain unchanged if a malformed incidence is rejected.

A shared 64-lane exclusive scan allocates duplicate vertices, edge/hinge
pairs and compact triangle indices, preserving the previous deterministic
vertex, edge and face ordering. Block totals use a cooperative scan; a
strided logical-block dispatch covers unequal vertex/face/edge capacities.
No host-side prefix scan or CPU count is needed. DrawIndexedIndirect
counts reflect only the surviving physical triangles.

The multigrid builder discovers connected components by monotonic atomic
union-find and path compression. Independent components run their exact
bounded BFS concurrently. Per-component linked-list merge sort maintains
ascending seed order; a three-channel parallel prefix scan compacts seed
IDs, member offsets and quotient scratch offsets. Exact global cluster
ordering is preserved even if component vertices are interleaved. The
ordered BFS within a single connected component remains sequential;
the parallel component/compaction method is not a new approximate
clustering policy. The two levels share temporary component scratch.

ElementDeactivation now uses the resident topology transaction with a
mode flag that disables vertex splitting. The original native tear kernels
disable material faces. The GPU rebuild removes dead-face incidences,
updates live edge and hinge counts and rebuilds the hierarchy and compact
physical draw indices. The stable render cage collapses disabled visual
patches to zero-area triangles, preserving material ranges and fixed
visual capacity. The Play runtime selects the resident mode for either
enabled tearing mode. No structural damage probe is needed.

Core acceptance: 19/19 tests passed on RTX 4070 Ti. The expanded
stress test retains exact indices/edges/hinges and mass for 513 cuts
(4100 -> 5126 vertices); the 8257-capacity hierarchy test retains exact
CPU membership and CSR across 36 transactions. Malformed incidence
claims and both vertex/edge allocation overflows roll back successfully.
Native ElementDeactivation progresses 2 -> 1 -> 0 live triangles,
keeps all 6 vertices, collapses visual triangles, clears inactive
edge slots and retains a valid singleton neural graph without
intermediate topology mapping. All three native numerical tiers pass.
The full-scene application acceptance is separate from this core result.

### Follow-up: cooperative clustering and Play acceptance

The follow-up implementation assigns a 64-lane workgroup to each large connected component, with cooperative neighbor eligibility, ranking, queue linking and assignment. Greedy seed ordering is retained; small components remain independent. Cluster size one bypasses component discovery. The regression fixture now includes interleaved components and cluster targets 129/97, plus a native deactivation edge-only fracture case. Play now selects resident topology for both enabled tearing modes, and full-scene acceptance requires visible damage in both modes and zero structural readbacks.

Verification boundary: the 19/19 RTX 4070 Ti result above applies to commit 5cb73c51. The subsequent cooperative shader passed Naga validation. Final hardware and Play acceptance are not recorded as passed: the shared Cargo artifact directory was locked by other builds, the initial app build hit E0061 in the A-Life presentation API (the workspace source and cached artifact have different signatures), and Desktop Commander returned a device-response timeout. A per-workspace compiler wrapper in the existing target was prepared to isolate workspace crate hashes without changing other workspaces. The initial failure log is retained in logs/builds/gpu_dynamic_topology_shared_cache_failure.log. No FPS acceptance result is claimed.

## Stage 10 — Integration with BLAS, Bounds, and Collision

The existing resident Play pipeline publishes a fixed-capacity fracture-aware
visual stream through `DeformableGpuBridge` before raster, shadow, occlusion,
and software-triangle ray passes. Physical vertex splitting and element
deactivation change the GPU-produced positions without requiring a CPU topology
snapshot. The visual index layout remains stable; `RaySceneCache` transfers the
final post-modifier vertices to its GPU triangle arena and refits the associated
BLAS on each frame. This is a software triangle BLAS integration, not an assertion
of hardware-RT BLAS availability.

`GpuBlasRefit::encode_occlusion_bounds` writes current-frame `Object.bounds`
from the refitted root, including the complete affine model transform. A
non-finite or invalid root produces conservative fail-open bounds. Until the GPU
bounds are ready, the renderer also uses a fail-open sphere rather than
rest-pose bounds. Inter-object VT/EE hooks use the resident topology's GPU
active counts and invalidated structural edges; reserved buffer capacity is
not interpreted as the active collision topology.

Acceptance coverage includes `tinynedo_full_scene_solver_fracture_bounds_and_blas_gpu`
(eight live cloth objects, both fracture modes, GPU peer queries, shadows,
occlusion and software triangle RT),
`physical_gpu_fracture_displacement_blas_and_occlusion_bounds` (original,
fractured and non-uniformly scaled post-displacement BLAS/bounds), and the GPU
resident/multigrid tests. The new scene assertion requires peer contact query
dispatches after fracture; the bounds regression covers world scale (2, 0.5,
3), in addition to the existing unit-scale cases.

Validation on 2026-12-13: `cargo check --offline --locked --lib -j 1 -p
graphon_app -p graphon_deform -p graphon_render` passed, and the updated
`multigrid_rebuild_gpu` suite passed 12/12 physical-GPU tests on RTX 4070 Ti.
The expanded three-frame BLAS/bounds GPU test passed 1/1 from the rebuilt
`graphon_render` test executable on RTX 4070 Ti. The modified render unit test
and the Play scene test both passed `cargo check` in test configuration, and
both modified Rust files passed `rustfmt --check`. The full Play executable
build was interrupted because the shared Windows target build was excessively
slow; fresh end-to-end Play scene execution is not claimed here. The original source-compiler quota error
(os error 1816) was avoided by limiting Cargo to one job and using the existing
worker-03 workspace compiler wrapper. No FPS target is claimed.

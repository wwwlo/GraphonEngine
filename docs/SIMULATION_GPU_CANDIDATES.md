# Addressable simulation GPU candidates

`graphon_simulation_gpu` retains the aggregate `SpatialBatch`/`SpatialGpuExecutor`
API and separately exports `CandidateBatch`, `CandidateGpuExecutor` and their
input/result types. This is the spatial candidate foundation of design section 19,
not an implementation of a GPU physics solver or dedicated async compute queue.

## Input and ownership

`CandidateBatch` contains an immutable owned snapshot: `CandidateStamp { epoch:
SimulationEpoch, tick: SimulationTick, revision: u64 }`, `eye`, three inclusive
distance bands, `cell_size`, `neighbor_radius`, and `Vec<CandidateEntity>`.
Each entity carries a full 64-bit persistent ID, 64-bit generation, position and
bounding-sphere radius. IDs and generations are packed as two u32 words each;
they are never truncated to batch-local indices.

The host advances revision whenever positions, membership, radii, eye or query
parameters change. A new simulation owner/load uses a new epoch. Submission,
polling, cancellation and destruction belong to the render/device owner.

Inputs reject duplicate IDs, NaN/Inf, non-monotonic bands, negative radii,
unsupported grid coordinates and capacity violations before GPU submission.
Cell size is finite in `[1e-10, 1e10]`, each coordinate divided by cell size has
absolute value at most 1,000,000, positions/eye/bands have magnitude at most
1e15, `neighbor_radius <= cell_size`, and each sphere radius is at most
`cell_size / 2`. Larger query extents must use a larger cell size or CPU fallback.
Negative cell coordinates use floor, not truncation.

## Bounded persistent GPU work

`CandidateGpuExecutor::new(device, CandidateLimits)` validates device storage,
buffer-size and dispatch limits, then allocates input, hash heads, hash links,
output and readback buffers once. Defaults: 4096 entities, 4096 hash buckets,
64 entries per neighbor/broadphase list and a two-tick deadline. Each executor
has exactly one reusable in-flight slot and no backlog; it cannot retain a
second submitted batch. Memory does not grow with repeated submission.

`try_submit(device, queue, batch)` returns:

- `Ok(None)`: ordinary compute dispatch accepted into the single slot.
- `Ok(Some(result))`: immediate empty reference result.
- `Err(RejectedCandidateBatch { reason, batch })`: caller retains its snapshot
  for immediate CPU work; Busy is explicit backpressure.

Three ordered compute passes clear hash heads, build linked hash buckets and
query spatial candidates. Hash collisions compare full integer cell coordinates
and do not create duplicate candidates. Queries visit a 5x5x5 neighborhood:
the extra guard cell preserves inclusive f32 boundary behavior when subtraction
rounds a just-over-radius pair onto the distance threshold. Hash collisions
affect work cost, not correctness. Worst-case query work remains quadratic when
entities collapse into a cell/bucket; there is no claimed performance gain for
that case.

The executor uses the supplied standard `wgpu::Queue`. It does not claim a
dedicated vendor/native async queue, timeline or lifetime-fence integration.
Readback uses `map_async`; render calls `device.poll(Poll)` and then
`executor.poll(expected_stamp, current_tick)`. There is no blocking device wait.

## Results, overflow and fallback

Every `CandidateResult` carries its original stamp and an execution source:
`GpuCompute`, `CpuReference`, `CpuDeadline` or `CpuMapFailure`.
Rows preserve snapshot order and return persistent ID/generation, distance band,
integer cell/hash and sorted batch-local neighbor/broadphase index lists.
Resolve an index through **the same result's rows**; it is not a scene handle.
Neighbors pass the inclusive distance test, broadphase candidates pass inclusive
bounding-sphere overlap. Actual LOS, pathfinding and physics narrowphase remain
host subsystem responsibilities.

`CandidateResult::is_current(stamp, entities)` checks the complete stamp,
row count, IDs and generations. `poll` discards a mismatched stamp with `Stale`
and retires the slot. The main owner must also recheck IDs/generations immediately
before use; a revision must describe all mutable query input. A stale snapshot
must be recomputed from current host state, never applied as an old CPU result.

Both output lists have configured hard bounds. `overflow == true` means the row
is incomplete: a missing index is **not evidence of no neighbor/obstacle**.
Use the matching snapshot's `complete_neighbors(index)` for an exact CPU
recheck, or run the subsystem's CPU candidate path. The complete result is
bounded by the accepted snapshot size, at most `entities.len() - 1` entries in
each list. Truncated GPU list membership/order can differ from truncated CPU
membership; completed fallback and non-overflow rows must agree.

`batch.cpu(limits)` is the independent all-pairs reference implementation and
returns the same bounded row format. It also signals overflow.
CPU fallback after a missed readback deadline or map failure retires the map and
delivers one CPU result. `cancel()` retires delivery. A retired slot remains
Busy until `queue.on_submitted_work_done` confirms physical queue completion;
subsequent `poll` calls reclaim it. Cancellation/map failure is not itself a GPU
completion fence. This keeps repeated deadlines/cancellations from accumulating
an unbounded queue of submitted GPU work. A failed map is not unmapped twice.
CPU reference fallback costs CPU time on the caller; host logic must keep its
ordinary CPU candidate path available without waiting for a render result.

## Host integration required

Create the executor next to the existing spatial executor on the render owner,
carry `CandidateBatch` through a bounded owned render-job variant and return
owned results over the host's bounded result channel. Main simulation advances
revision, validates stamps/generations, feeds non-overflow candidate rows into
spatial/perception/navigation jobs and performs complete CPU fallback for missing,
rejected, stale or overflow results. Broadphase only filters the ordinary physics
candidate set; it does not replace the physics solver.

The module itself does not mutate World or implement the host transport, LOS,
visibility or navigation kernels. Dedicated async compute, multiple-device parity
and device-loss recovery remain separate verification/integration work.

## Verification commands

```powershell
cargo test -p graphon_simulation_gpu --lib
cargo test -p graphon_simulation_gpu --lib addressable_gpu_parity_bounded_slot_deadline_and_recovery -- --ignored --nocapture
cargo clippy -p graphon_simulation_gpu --all-targets
```

The explicit physical-GPU test covers 1/4/63/64/65/257/512 entities, one/31/256
hash buckets (including total hash collisions), negative and inclusive float cell
boundaries, full-width IDs/generations, bounded overflow, Busy, stale epoch,
deadline fallback, cancelled-map fallback, 100 rejected submissions while a
retired slot awaits its queue completion callback, and subsequent slot reuse. It compares
complete rows against the CPU oracle and checks overflowing entries against
complete CPU neighbor sets. A cancelled map exercises readback failure recovery,
not actual hardware device loss. Select a backend with
`GRAPHON_CANDIDATES_GPU_BACKEND=vulkan` or `dx12` and run on each target adapter
separately. The implementation was verified on an NVIDIA GeForce RTX 4070 Ti
using both Vulkan and DX12; that does not establish parity on other GPUs.

## Local navigation consumer

`graphon_app/src/navigation_candidates.rs` connects the simulation owner to
the render thread through one bounded request slot and a one-result channel.
The render thread lazily allocates its executor and polls without blocking.
The simulation owner expires the request lease after two logical ticks or
on replacement. A cancelled slot remains occupied until its GPU fence signals.

For 32–4096 online actors with capsule radii up to 1 m the query runs in the
horizontal XZ plane. Its 24 m search covers the 13 m maximum extent of the
current two-segment detour and up to 4 m motion per participant since submission.
The consumer checks the original stamp, ID sequence, generations and movement
before reusing rows. A movement outside this envelope during the same steering
pass invalidates subsequent rows. The exact test still runs on current positions
and checks vertical overlap, region, NavMesh and segment clearance. Changes to
the geometry in `graphon_navigation::choose_online_detour` must preserve the
envelope or update the guard. Empty inbox, stale work, overflow, oversized
capsules and unsupported batch sizes use the complete CPU neighbour list.
This path shares the normal render queue. Perception, physics and visibility
still need separate consumers.

The focused validation command is
`cargo test -p graphon_app --lib navigation_candidates -- --include-ignored`.
The physical-device test submits a 32-actor batch through the bounded transport
and verifies the indices used by the steering filter. The CPU test covers
motion invalidation, generation changes, deadlines and overflow.

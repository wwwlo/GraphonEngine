# Visibility for finite light segments

GraphonEngine keeps visibility distinct from radiance history. No cached colour,
coarse bounding box, or previous frame declares a shadow. The optional
`GRAPHON_RT_SEGMENT_MASKS=1` path below classifies **finite point/spot-light
segments** for software-triangle direct lighting. Set it before starting the
process (the ray pipeline source is specialized at creation). Default: off.

## What is reused

At a shaded triangle with at least two punctual lights, `rt_segment_frontier`
reads the top two levels of the current GPU TLAS once. Splitting a binary node
replaces it with *both* children. A leaf remains in the cut. Thus four entries
cover every instance, even for an arbitrarily large TLAS; four is **not** an
instance limit. Bounds are full-precision world-space bounds from this frame.
This is local reuse across rays, distinct from the separate cross-frame radiance
cache; it adds no storage bindings or persistent allocations.

For each eligible segment, take the componentwise bounds of the biased origin
and endpoint, expanded for float multiply/add error. A subtree is excluded
only by strict interval separation on a world axis. Touching a face, an edge,
or overlapping the box does not establish occlusion. The zero mask certifies
clear. A proper subset seeds normal TLAS/BLAS traversal at every remaining
subtree. An all-bits mask uses the ordinary near-first root traversal. The
original ray interval, material evaluation, shadow-caster flags, alpha masks,
cone and section tests still determine any-hit. There is no new self-ID skip.
Invalid cut, unsupported range or unbounded sun segment: use the exact path.

Native ray queries use their own AS; they never accept a proof from the
software TLAS. Proxy geometry and the independently queued wavefront shadows
also use their existing traversal. Proxy PT/GI/SSR now share the same OBB
normal decoder and punctual irradiance function; a blocker suppresses rather
than enables the light, and the segment ends at the actual emitter.

## Reproduce

From the repository root on a physical GPU:

```powershell
cargo build -j 8 -p graphon_app --bin directional_sh_trace_smoke
$env:WGPU_BACKEND = 'vulkan'
.\target\debug\directional_sh_trace_smoke.exe --transport-visibility-only
```

The probe compares filtered vs unfiltered queries over the same packed and
GPU-built BVH. It checks a thin proxy divider with emitters in front and behind,
mixed sphere/box IDs, planar grazing, endpoint/self bias, non-casters,
alpha-cutout graph and texture materials, skinned/morphed geometry,
unbounded ranges and invalid cut capacity. In a second dispatch it moves the
same opaque plane, updates its inverse and model row and refits the GPU TLAS.
A previously clear ray must hit; the vacated ray must become clear. The probe
prints class counts and TLAS-node visits; these counts are **not frame-time
measurements**. Measure frame time in fresh processes on the same shaded scene
with two or more punctual lights. Comparing against the old reversed proxy
shadow predicate is not a valid speed or image-quality baseline.

## Physical run (2026-12-19)

Debug profile, NVIDIA GeForce RTX 4070 Ti, Vulkan / NVIDIA 581.80, BVH2.
The command above exited **0**. All 10 proxy checks and all 23 pre-existing
triangle checks passed. In the first 192 finite/fallback cases the GPU reported
82 certified-clear masks, 107 partial masks, and 3 full traversal fallbacks.
Every result matched the unfiltered query; the masked queries visited a total
of **380 fewer TLAS nodes**. After moving the same caster and refitting the
GPU TLAS, all 192 queries again matched, including both required visibility
flips. This is a geometric/semantic acceptance measurement, not a frame-time
speedup: the proof itself has a cost. Cold driver creation of the large
multi-case fixture pipeline took 96.53 seconds; that is not traversal time.

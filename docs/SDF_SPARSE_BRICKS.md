# P1: sparse narrow-band terrain clipmap

Enable **GPU SDF Clipmap** and **GPU SDF Clipmap: sparse bricks**. Environment equivalents:
`GRAPHON_SDF_CLIPMAP=1`, `GRAPHON_SDF_SPARSE_BRICKS=1`. Both default to off;
with just the first option the P0 dense implementation remains available as a reference.
Use `GRAPHON_SSRTGI_HYBRID=1` to consume the field in Hybrid GI. This feature does
not change materials, probe visibility policy, the retained Grass spheres or the
exact fallback. It accelerates **terrain**, not arbitrary meshes.

## Representation and ownership

Three toroidal 128^3 *logical* grids use 8^3 pages. Sparse selects **instead** of
the three dense textures one 64x64x128 R16Float atlas per cascade (1,024 owned
physical bricks per cascade, 3,072 total). This is a portable application page
table, not a hardware sparse-texture feature. The table stores world coordinates,
required/resident generations and a 32-bit descriptor: physical index+1, an empty
page, an empty 2x2x2-brick parent, or unavailable. The descriptor tail shares the
existing GPU binding. No extra storage binding is needed by fragment/compute GI.

GPU bytes on the P0.6 terrain source, eight logical updates/frame:

| Allocation | Dense | Sparse |
| --- | ---: | ---: |
| R16Float fields | 12,582,912 | 3,145,728 |
| Page metadata, constants, jobs | 245,968 | 295,120 |
| Staging | 131,072 | 131,072 |
| Index into actual terrain tile headers | 65,536 | 65,536 |
| Total owned by clipmap | 13,025,488 | 3,637,456 |
| Max additional per-update upload | 98,496 | 98,752 |

These are GPU resource descriptor sizes, not a driver heap/residency measurement.
The external terrain arena is shared; do not charge its 8,449,904 bytes twice.
Dense and sparse arenas are never deliberately retained side-by-side; in-flight
commands can keep the previous GPU resources alive during hot switching.

## Why an empty-block skip is conservative

A worker retains padded world bounds for the union of **all** exact terrain
triangle cores in each XZ tile (including overhang and vertical triangles).
For each scheduled job, test a 2x2x2 parent, then a single brick against these
bounds with a band-expanded, closed AABB in double precision. A positive
intersection is inconclusive; bake original two-sided voxel samples in the
physical brick if space permits. A disjoint box is a certificate about actual
triangles, even for an open surface. Being below terrain is **not** a free-space
or occupancy sign. Point queries return unsigned clearance; occupancy, material,
normal and first hits still require the appropriate exact source.

In a certified empty region, Hybrid advances only to its conservative ray-box
exit. A midpoint proof uses the smaller forward/backward extent. Contract the
faces by the world position/reconstruction error *before* division, plus
direction error for the bounded chord; subtract the usual final numerical guards.
Unknown/stale/over-cap/unsupported queries fall back to the existing exact
triangles. Never use an unrelated coarser guess for an ambiguous texel. Regular
retained proxies are still tested.

## Work budget and lifecycle

A batch of at most the configured number of logical updates publishes descriptors
on the GPU. Only physical near bricks dispatch voxel work and issue texture
copies; uniform and saturated pages have no voxel job. Overflow is a tagged
*unavailable* descriptor (zero clearance), never an alias of another page. After
movement or edits release physical slots, the scheduler may refill eligible
overflow pages, only when higher-priority pending work drains, and only up to the
same page budget. A full, unmoving heap is not retried every frame.

Release and generation invalidation precede reuse in command order. Entering
slots receive fresh epochs even on A -> B -> edit A -> A. Edits invalidate
the old/new covered XZ columns and the full possible parent certificate footprint.
A full/submitted-frame distinction is preserved by the renderer. The mode switch
drops the old clipmap and its layout before creating new textures; bind groups
use actual GPU handles. At steady state valid pages do not cause update work.

`ClipmapFrame.sparse`: `atlas_pages`, `empty_pages`, `empty_parents`,
`overflow_pages` count currently published descriptor kinds. `voxel_jobs` and
`skipped_jobs` describe the last encoded frame; the renderer reports zero
jobs on idle frames. Ordinary `resident` counts published world tags, not
guaranteed available payload: subtract `overflow_pages` for usable descriptors.
An allocated near brick can still contain an explicitly ambiguous/uncertified
texel.

For final frame timings and image parity see `docs/HYBRID_P1_ACCEPTANCE.md`.
Raw focused tests are under `target/p1-sparse/`. Empty-block and storage wins
do not by themselves imply lower full-scene GPU time or higher Present FPS.

## Targeted hardware acceptance (RTX 4070 Ti / Vulkan 581.80)

- Before implementation: preserved actual-terrain manifest had 12,582,912 field bytes
  and 13,025,488 owned bytes, failing the sparse 3/4 MiB field/cache targets.
- Final CPU/Naga: 8/8. Final physical: 3/3 including the existing dense regression.
- Tested the production point, forward and midpoint shader entry functions, not a CPU
  replacement. Each of two scene origins, (0,0,0) and (+65536,0,-131072) m, supplied
  8,112 directed queries against independently intersected f64 triangles, a tilted
  floor and two sheets 50 micrometres apart. Tested axis-aligned and nearly parallel
  directions; for each empty certificate additionally tested all eight allowed 0.125 m
  origin-error corners. Of 12,480 certified empty intervals, 8,071 forward exits were
  at least 0.25 m longer than a point-sphere step; 4,494 pointed towards a triangle.
  Neither one-sided nor symmetric midpoint proof advanced beyond a triangle.
- Forced over-capacity fixture: 2,448 live atlas bricks, 688 local/5,568 parent
  empty descriptors and 3,584 unavailable pages. Every unavailable descriptor gave
  invalid/zero clearance, all accepted point clearances were conservative against the
  triangle oracle, and A -> B -> edit A -> A did not revive the old certificate.
- Dense control: 6,160,384 retained voxels were byte-identical after moving the
  window. 1,848 signed samples and 50 transition samples passed.

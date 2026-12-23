# Local mesh SDF: physics and GI

## What the engine provides

`graphon_sdf` owns local mesh preparation, the BVH, sparse brick planning, the GPU baker, the per-device cache and the dense interchange asset. It has no dependency on the editor, renderer or physics solver. `graphon_deform::sdf` re-exports the existing physics API; contact bindings, transforms, materials and solver hooks stay in `graphon_deform`. The two consumers share geometry and traversal code, not necessarily a GPU field.

| API/representation | What is kept resident | Use |
| --- | --- | --- |
| `SdfBaker::bake` / `SdfCache::get_or_bake` | `RGBA16Float`: local normal.xyz, signed or unsigned distance.w | Existing physics and `GpuSdf::read_asset` |
| `bake_gi(..., None)` / `get_or_bake_gi(..., None)` | `R16Float` distance only | Lighting/visibility queries |
| `bake_gi(..., Some(ids))` | `R16Float` plus separate `R32Uint` voxel IDs | When a caller actually knows the source triangle IDs |

- Prepare from finite local-space vertices and indexed triangles with `SdfMesh::prepare`. The chosen resolution is 32, 64, 128 or 256 per side. Padding is in mesh-local units; assure adequate narrow-band resolution. A signed field requires closed, consistently oriented edge incidence. This check is not a self-intersection proof. Reversing all faces does not reverse inside/outside. An open mesh may instead use `UnsignedShell`, which reports distance to its surface on *both* sides, not solid ground underneath it.
- Treat prepared geometry as immutable; a changed public field with a stale geometry key is rejected at bake/cache access. Use one baker and cache per device, and rebuild after device replacement. Separate typed entries prevent RGBA/R16 aliasing; optional IDs participate in the GI cache key. Caches are owner-cleared, not an eviction system.
- Both outputs use the same nearest-triangle and shared-edge parity rules and the same 8-cubed virtual bricks with one-voxel halos. The memory decision accounts for the bytes per voxel of the requested representation and the actual page table. An atlas is used only if cheaper than dense storage. The GI kernel packs two half distances per 32-bit word into a transient storage buffer with 256-byte-aligned rows and copies to the GPU texture. No shader-f16, writable R16 texture feature, CPU conversion, or transient RGBA field is needed. There are still ordinary compute, binding, allocation and 3D texture limits; the baker can return an error. Transient/driver allocations are not included in `resident_bytes()`.

## GI query contract

Use `GiSdf::grid_params()`, the distance texture, the sparse page table (or a four-byte dummy buffer for dense), and the shared `GI_SAMPLE` WGSL include. `sdf_gi_query(p)` accepts a point in the original mesh-local coordinates. For a scaled instance, transform both coordinates and the returned distance correctly; an arbitrary nonuniform transform is not a world-space distance. No renderer path is switched to this API by this change.

1. Outside the volume or on a missing sparse page: **unknown**, `valid=0`, `safe_step=0`. Use the caller's exact/fallback geometry path or a separately proven hierarchy bound. Never march by a missing-page sentinel.
2. On allocated pages, distance and gradient are from eight R16 taps, including the halo. `safe_step` is a conservative positive local clearance for this field: it subtracts a voxel diagonal plus half-precision/coordinate roundoff allowances. Zero is **not proof of a hit**. Refine near surfaces. Validity does not account for other meshes; a future scene trace must consider them too.
3. `normal_valid` rejects very weak/implausible interpolated gradients. It does not certify geometric uniqueness at sharp edges, medial axes, or the two sides of an unsigned shell. Retrieve an exact triangle normal when needed.
4. Material input uses one caller-supplied `u32` per original triangle. `u32::MAX` is reserved for unknown; integer IDs are not filtered. `sdf_gi_material` returns a common ID only where the eight nearest-voxel IDs agree, otherwise unknown. This is advisory even on agreement: a subvoxel detail can be missed. Source triangle refinement is required for an authoritative hit material.

## Compatibility and contact regression

The `GSDF0001` interchange is still dense little-endian RGBA16F; old and new sources use the same API and byte layout. For physics export only, absent sparse pages can materialize as positive-far texels; these are not trusted GI distances. The independent editor/asset `BakedSdfFile` GSDF/GSDB and legacy JSON paths remain intact. There is no on-disk R16 substitution or silent conversion of an existing asset.

The original Vulkan error was a six-entry bind group supplied to a seven-entry layout: the projection kernel now read the previous position for its sweep, but only the gradient bind group supplied binding 3. Both entries now receive it. A separate readback revealed that the bound of a padded volume could be mistaken for a surface hit. The sweep clips its search interval to the SDF box and only uses actual field distances inside the interval. This is a bounded first-order contact sweep, not a full angular/deformable CCD solver.

## Acceptance on physical hardware

Windows, NVIDIA GeForce RTX 4070 Ti, Vulkan driver 581.80, Debug; GI device requested no optional features. Distances use fixture-local units. Independent f64 full triangle enumeration, closest points and solid-angle winding validate the actual GPU textures and the live query shader. Normals are scored only where a reference normal is defined; GI angles below additionally require a stable reference across the local stencil. All represented center distances are scored regardless of normal uniqueness.

| Fixture | Center absolute error p95 / max | Interpolated absolute error p95 / max | Physics normal angle p95 / max | GI normal angle p95 / max |
| --- | ---: | ---: | ---: | ---: |
| Dense aligned box, 32 | 0.000137 / 0.000234 | 0.02155 / 0.03848 | 0.005 / 0.014 deg | 0.000 / 0.000 deg |
| Dense oblique closed, 32 | 0.000217 / 0.000487 | 0.01948 / 0.03681 | 0.011 / 0.037 deg | 0.336 / 0.916 deg |
| Sparse reversed box, 64 | 0.000869 / 0.001949 | 0.01301 / 0.07854 | 0.012 / 0.020 deg | 0.895 / 0.895 deg |
| Open, slanted, tiny face, 32 | 0.000208 / 0.000487 | 0.00955 / 0.02232 | 0.014 / 0.024 deg | 0.435 / 1.854 deg |

The sparse fixture intentionally has 0.25-unit voxels: 0.07854 is interpolation error relative to a triangle, not half quantization error. Across 651 actual sparse brick crossings GPU distance versus independent trilinear interpolation of half samples differed by at most 0.00000056. In all four fixtures: 112,128 represented voxel centers tested for both formats; 112,126 non-ambiguous sign comparisons; 128,148 valid queries and 283,800 invalid/outside queries; no unsafe step above reference clearance (assertion tolerance 1e-6). Dense R128 and sparse R256 also exercised real allocation/copy/sampling, but not an exhaustive 256-cubed oracle.

| Fixture | Physics | GI distance | GI distance + IDs |
| --- | ---: | ---: | ---: |
| Dense 32 cubed | 262,144 B | 65,536 B | 196,608 B |
| Sparse virtual 64 cubed, physical 30 cubed | 218,048 B | 56,048 B | 164,048 B |

R128 dense GI occupied 4,194,304 bytes; R256 sparse GI with physical 40-cubed atlas occupied 259,072 bytes including the page table. These are logical resident payloads, not observed totals in a GPU memory manager.

Warm uncached build+wait latency (ms; 32 observations per representation, interleaved ABBA after warmup):

| Fixture | RGBA16F p50 / p95 | R16F p50 / p95 |
| --- | ---: | ---: |
| Dense 64 | 2.698 / 4.360 | 2.531 / 4.058 |
| Sparse 128 | 3.309 / 5.830 | 3.245 / 5.128 |

This diagnostic includes CPU BVH/page planning, resource creation, queue submit and GPU completion. It is not a GPU timestamp, runtime sampling cost, or evidence of an FPS change.

Physics regression used actual position readback: with 0.1 padding, the old projection stopped at x=-0.11207 for a surface at zero and contact margin 0.012. Now the static hit is x=-0.01217; translating collider x=+0.00783 (reference +0.008); pinned, grazing and missed vertices were not moved. An initial overlap was corrected to x=-0.01204. Test coverage also includes closure policy, old asset roundtrips, corrupt payload rejection, signed/unsigned mode, source material IDs and cache separation, and gradients on smooth patches. Exact behavior for all self-intersecting meshes, very long sweeps and high angular velocities is not claimed.

### Reproduce

Run from the repository root in the Windows Debug development environment; serialize GPU tests:

```text
cargo test -p graphon_sdf --lib
cargo test -p graphon_sdf --test conformance -- --include-ignored --test-threads=1 --nocapture
cargo test -p graphon_deform --lib --test asset_formats
cargo test -p graphon_deform --test sdf -- --include-ignored --test-threads=1 --nocapture
cargo test -p graphon_app --test deformable_stage24
```

Local raw acceptance outputs are under `target/sdf-foundation/`: `red-gpu.log`, `green-contact.log`, `physics-hardware-final.log`, `gi-final.log`, `bake-latency.log` (includes per-sample values), `asset-formats.log`, and `stage24-current.log`. No world clipmap, removal of terrain Proxy OBB, SSRTGI or Ambient Cube integration is part of this layer.

## Installed Debug build

Official `cargo build -p graphon_app --bin graphon_app --offline --locked -j 8` completed successfully (3m 50s). A hidden isolated-settings editor smoke run loaded `directional_gi_cornell`, created a responsive main window, and closed normally (exit 0). This checks startup, not the new GI renderer path. The source scenes, metadata, user editor settings and profiler history CSV retained the exact pre-task SHA-256 values.

- `target/debug/graphon_app.exe`: `14CF029037420468B5D9D3D46C230FB38F98530D6040E0F7EA7C672125D1166D`
- `target/debug/graphon_app.pdb`: `28734F5652C530F8A63FB49B6F07C2DA9EDAD758F6A8CEBB3DF6E77D19953A3D`
- Verified previous EXE/PDB backup: `target/sdf-foundation/before-install/`.
- Build log: `target/sdf-foundation/official-build.log`. No commit or push.

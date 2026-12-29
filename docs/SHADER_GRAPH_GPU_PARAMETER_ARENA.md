# Shader Graph — persistent GPU parameters

Status: infrastructure implemented and hardware-tested on 2026-12-18 in
`feature/shaders-20261218`, integrated into master on 2026-12-28. **This is not yet a production-renderer migration.**
The existing Shader Graph passes continue to use their fixed uniform pages and
`MAX_SG_PARAMS = 16`; increasing that constant does not complete this design.

## Storage contract

- `SgParameterLayout::compile` creates a deterministic, name-ordered layout
  independent of parameter values. Each scalar/vector/color parameter occupies
  one 16-byte `vec4<f32>` row; scalar arrays occupy consecutive rows.
  A texture descriptor is immediately followed by its UV transform row. The descriptor uses the same typed material ABI as the legacy page: x is the logical texture ID, y encodes data/color role and 2D/array shape, and z/w carry the exact low/high generation bits. The next row contains tiling.xy and offset.zw. Unresolved or incompatible resources remain invalid; they are not silently reinterpreted as RGBA.
  Buffered constants follow dynamic parameters.
- `SgParameterArena` manages 16-byte-aligned contiguous allocations with a
  free list, coalescing, geometrical growth and explicit GPU limit errors. Its
  generational `SgParameterHandle` rejects stale references.
- `SgParameterBlockCache` retains allocations under stable
  `SgMaterialParameterKey` values and delays freeing retired blocks until
  **actual GPU submission completion** as reported by the caller. The isolated test advances retirement serials explicitly; the production renderer has not yet wired its fence into this module.
- `SgGpuMaterialTable` stores 16-byte records
  `{param_base, param_count, layout_id, flags}` and keeps `MaterialId`
  stable when values change. Retired entries are not reused until GPU
  completion; the generation counter invalidates stale CPU handles.
- `SgParameterGpuArena` and `SgGpuMaterialBuffer` upload merged dirty
  intervals via `wgpu::Queue::write_buffer`. A buffer recreation performs a
  full upload of all live allocations and requires the caller to rebuild bind
  groups that referenced the previous buffer.
- `SgParameterRuntime` connects these structures. On a camera-only frame,
  where `sync_graph` is not called, `flush` issues zero upload bytes.

## WGSL interface

`sg_storage_parameter_decls(group, arena_binding, material_binding)`
emits read-only storage declarations and a `sg_dynamic_param(material_id, row)`
accessor. Material `0` is invalid, returning zero. The generated accessor
checks the material table index, row bounds, and the arena range (including overflow-safe offset arithmetic). This interface uses *static*
storage bindings, not the legacy dynamic uniform-page offset.

For a future renderer integration that reuses `Object.params5.w` to transmit
`MaterialId` without changing the existing 336-byte Object stride, use
`SgGpuMaterialHandle::to_object_flag`. Values are restricted to exact f32
integers in `1..=16_777_216`; zero is the non-SG sentinel. Every positive
encoded ID still satisfies the shadow-culling predicate `params5.w > 0.5`.
Do not encode IDs outside this range or raw u32 bits as f32.

## Frame snapshot bridge (2026-12-18)

- `SgFrameGraph.params_storage_rows: Option<Arc<[[f32; 4]]>>` carries a
  variable-length, immutable block alongside the unchanged legacy page.
  `World::sg_frame_entries` caches full packed blocks for Surface/Glass
  graphs whose dynamic declarations exceed 16 legacy rows. This preserves
  129/256 named parameters without truncation in the internal storage snapshot and avoids copying their
  array when the camera or an unchanged material is extracted again.
- The old SG8 page remains populated for existing consumers, including RT. The CPU cache is keyed by existing (graph UID, overrides hash); a changed
  value creates a new packed block, while the renderer's future stable
  material-instance UID must remain independent of that hash.
- `SgParameterRuntime::sync_frame_entry` accepts this pre-packed snapshot
  directly and updates the stable GPU MaterialId without packing it again.
  For raw shaders and remaining legacy-page graphs it returns `None`.
- **The production renderer does not yet invoke `sync_frame_entry`.**
  The `Codegen` 128-row restriction, fixed uniform pages and draw batching
  still apply to normal rendering; this bridge alone does NOT enable rendering
  beyond 128 dynamic rows. All shader classes and GPU consumers need migration
  before enabling the new storage path in production.

## Opt-in WGSL Storage codegen (2026-12-18)

- `fragment_source_storage_with` generates Surface/Glass WGSL from the
  existing Shader Graph using explicit `SgStorageParameterBindings`.
  The legacy `fragment_source` and all production pipeline constructors keep
  the fixed SG8 uniform-page contract until their bind groups migrate.
- The new code path bypasses the ordinary fixed 128-row **codegen** rejection only when storage
  is explicitly selected. It reads `sg_dynamic_param(u32(object.params5.w), row)`
  and resolves scalar, vector, color, boolean, array and texture descriptor
  indices from `SgParameterLayout`. The adjacent texture UV transform and
  buffered constants use the compiled storage-layout offsets, rather than
  the legacy fixed `SG_TEX_TRANSFORM_BASE`/`SG_CONST_BASE` positions.
- Tests validate the generated WGSL with 17, 64 and 256 named parameters,
  plus a mixed array/texture layout. Ordinary SG8 now supports 128 dynamic rows
  across the existing hosts; 256 rows still demonstrate the opt-in storage path. The opt-in entry point intentionally does **not**
  create or connect GPU resources and must not be used by production passes
  before their layout and MaterialId transport are implemented.

## Production integration boundary

The following pieces remain outside this infrastructure and must be converted
**together** before enabling variable-length storage-backed rendering beyond the ordinary 128-row limit:

1. Complete variable-length extraction beyond Surface/Glass and wire the
   existing snapshot bridge into render-frame uploads. Carry stable `MaterialId`
   into every instance/material/pass; retire the fixed `params_page` only
   after all consumers migrate.
2. Update `Codegen` parameter, texture-transform, array and buffered-constant
   reads to use the compiled layout and storage accessor.
3. Update all relevant bind group layouts, groups and pipelines for Surface,
   Glass/Forward, Shadow, Depth, Decal, MaterialPass, Particle, Post, Sky,
   Compute and Volume. Preserve Shader Graph alpha/shadow parity.
4. Remove `params_key` from draw-bucket grouping and eliminate the fixed
   per-draw page allocation and upload. Bind the arena and table persistently.
5. Handle graph layout hot reload, stream/asset unload, GPU buffer growth,
   real GPU submission completion and scene teardown without leaks or stale
   references; update ray tracing/displacement readers.
6. Only after equivalent material rendering has passed regression tests,
   remove the legacy constants, page cache, dynamic offsets, and editor/parser
   limit checks.

The new modules do **not** silently replace or bypass the legacy rendering
path, avoiding a partially converted bind layout or incorrect materials.

## Verified checks

Debug only, from the existing repository/workspace and Rust toolchain:

```text
cargo test -p graphon_render shader_graph::parameter_ --lib
cargo test -p graphon_render gpu_runtime_material_lifecycle_and_dirty_uploads --lib -- --ignored
cargo test -p graphon_render material_table_reads_1000_parameter_blocks_with_one_gpu_pipeline --lib -- --ignored
cargo check -p graphon_app --all-targets
cargo test -p graphon_app sg_frame_entries_keep_all_oversized_gpu_parameter_rows --lib
```

The tests cover 17/64/256-row parameter layouts, a 64-element CPU-packed array (the WGSL graph node retains its 2–8 element constraint), UV
transforms, dirty-range coalescing, generational handles, deferred retirement,
1,000 distinct GPU material records through one pipeline, Naga WGSL validation,
and GPU lifecycle with hot-reload growth. A steady material-value edit uploads
only its changed 16-byte row, without rebuilding a parameter block or changing
the stable `MaterialId`.

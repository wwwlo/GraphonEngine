# Shader Graph — persistent GPU parameters

Status: infrastructure implemented and hardware-tested on 2026-12-18 in
`feature/shaders-20261218`. **This is not yet a production-renderer migration.**
The existing Shader Graph passes continue to use their fixed uniform pages and
`MAX_SG_PARAMS = 16`; increasing that constant does not complete this design.

## Storage contract

- `SgParameterLayout::compile` creates a deterministic, name-ordered layout
  independent of parameter values. Each scalar/vector/color parameter occupies
  one 16-byte `vec4<f32>` row; scalar arrays occupy consecutive rows.
  A texture descriptor is immediately followed by its UV transform row.
  Buffered constants follow dynamic parameters.
- `SgParameterArena` manages 16-byte-aligned contiguous allocations with a
  free list, coalescing, geometrical growth and explicit GPU limit errors. Its
  generational `SgParameterHandle` rejects stale references.
- `SgParameterBlockCache` retains allocations under stable
  `SgMaterialParameterKey` values and delays freeing retired blocks until
  **actual GPU submission completion**.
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
checks row bounds against `param_count`. This interface uses *static*
storage bindings, not the legacy dynamic uniform-page offset.

For a future renderer integration that reuses `Object.params5.w` to transmit
`MaterialId` without changing the existing 336-byte Object stride, use
`SgGpuMaterialHandle::to_object_flag`. Values are restricted to exact f32
integers in `1..=16_777_216`; zero is the non-SG sentinel. Every positive
encoded ID still satisfies the shadow-culling predicate `params5.w > 0.5`.
Do not encode IDs outside this range or raw u32 bits as f32.

## Production integration boundary

The following pieces remain outside this infrastructure and must be converted
**together** before declaring the 16-parameter limit removed:

1. Replace `SgFrameGraph.params_page` extraction with dynamic packed blocks;
   carry `MaterialId` consistently into every instance/material/pass.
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
```

The tests cover 17/64/256-row parameter layouts, a 64-element array, UV
transforms, dirty-range coalescing, generational handles, deferred retirement,
1,000 distinct GPU material records through one pipeline, Naga WGSL validation,
and GPU lifecycle with hot-reload growth. A steady material-value edit uploads
only its changed 16-byte row, without rebuilding a parameter block or changing
the stable `MaterialId`.
